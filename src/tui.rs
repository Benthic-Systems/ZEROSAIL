//! Interactive launcher (`zero-sail play`): a ratatui/crossterm TUI over
//! the existing launch and checkpoint code paths.
//!
//! The UI is a small state machine (`App`): key handling is a pure
//! `handle_key` that returns `Effect` values instead of performing side
//! effects, and asynchronous work reports back through `VmEvent` /
//! `JobEvent` channels. The runtime half (`execute_effect`) turns those
//! effects into real work: QEMU is started through
//! `supervisor::AndroidSession::spawn` (the same launch path as
//! `boot-android`/`fgo-test`, including disk creation/formatting and the
//! serial link) on a worker thread, stopped through
//! `AndroidSession::shutdown` (the existing graceful ladder), and
//! checkpoints go through the `launcher` disk-file functions. Unit tests
//! drive `handle_key`/`draw` only (ratatui `TestBackend`); no test
//! starts QEMU.
//!
//! Screens: Home (profiles + actions + VM status), Settings (per-profile
//! `QemuConfig` fields persisted to JSON), Checkpoints (the
//! `images/checkpoints/` convention), and Logs (serial-log tail).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::{Duration, Instant};

use crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use crossterm::execute;
use crossterm::terminal::{
    disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen,
};
use ratatui::backend::CrosstermBackend;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Borders, Clear, List, ListItem, ListState, Paragraph, Wrap};
use ratatui::{Frame, Terminal};
use serde::{Deserialize, Serialize};

use crate::launcher::{
    self, checkpoint_dir, delete_checkpoint, human_size, list_checkpoints, restore_checkpoint,
    save_checkpoint, valid_checkpoint_name, valid_profile, CheckpointInfo,
};
use crate::supervisor::{self, AndroidSession, QemuConfig};
use crate::{guest_profile, profile_base_config, SW_RENDER_APPEND_EXTRA, VIRGL_APPEND_EXTRA};

/// Default JSON settings file (cwd-relative like every `images/...`
/// path; `--config PATH` overrides it). Shared with the GUI launcher,
/// which edits the same settings file.
pub(crate) const DEFAULT_CONFIG_PATH: &str = "images/launcher-settings.json";

/// Serial log written by the Android launch shape (`profile_base_config`).
/// Shared with the GUI launcher's log pane.
pub(crate) const SERIAL_LOG_PATH: &str = "images/android-boot.log";

/// adb host-forward port of the Android launch shape.
const ADB_PORT: u16 = 5555;

/// QEMU's own stdout/stderr capture while the TUI owns the terminal
/// (`QemuConfig::stdio_log`); its tail is surfaced in VM failure messages.
const QEMU_STDIO_LOG: &str = "target/qemu-play.log";

/// How much of the serial log the Logs pane follows. The file grows for
/// the whole run; re-reading it whole every 200 ms would make the TUI's
/// memory grow with it, and the pane only ever displays the tail.
const SERIAL_LOG_TAIL_BYTES: u64 = 256 * 1024;

/// How much of QEMU's stdio log is kept for the 6-line failure tail.
const QEMU_STDIO_TAIL_BYTES: u64 = 64 * 1024;

const ACTION_NAMES: [&str; 7] = [
    "Start VM",
    "Stop VM",
    "Launch FGO",
    "Settings",
    "Checkpoints",
    "Logs",
    "Quit",
];

const SETTINGS_FIELDS: [&str; 12] = [
    "Memory (MB)",
    "SMP",
    "CPU",
    "Renderer",
    "Video",
    "Append override",
    "Audio backend",
    "Machine",
    "VGA device",
    "Audio device",
    "USB tablet",
    "RAM guard (GiB)",
];

const PLAY_USAGE: &str = "\
zero-sail play — interactive launcher (TUI)

USAGE:
  zero-sail play [--guest NAME] [--config PATH]

Opens a full-screen launcher: pick a guest profile (android-x86,
bliss, bliss16), start/stop the VM, launch FGO, edit per-profile QEMU
settings, manage disk checkpoints, and tail the serial log.

  --guest NAME   initial profile selection (default android-x86)
  --config PATH  settings JSON (default images/launcher-settings.json)

Keys: arrows/j/k move, Tab switches pane, Enter activates, Esc backs
out, Ctrl-C quits. See docs/launcher.md for the full key map.
";

// ---------------------------------------------------------------------
// Settings model (persisted JSON)
// ---------------------------------------------------------------------

/// Renderer choice: QEMU's default software VGA vs the verified VirGL
/// shape (`virtio-vga-gl` + the minigbm/arcvm append fragment).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Renderer {
    #[default]
    Software,
    Virgl,
}

impl Renderer {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Software => "software",
            Self::Virgl => "virgl",
        }
    }

    fn toggled(self) -> Self {
        match self {
            Self::Software => Self::Virgl,
            Self::Virgl => Self::Software,
        }
    }
}

/// Display shape: an SDL window (`--window`) or headless
/// (`-display none` / egl-headless for GL devices).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum VideoMode {
    #[default]
    Window,
    Headless,
}

impl VideoMode {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Headless => "headless",
        }
    }

    fn toggled(self) -> Self {
        match self {
            Self::Window => Self::Headless,
            Self::Headless => Self::Window,
        }
    }
}

/// Machine type seeded by `profile_base_config` (see `main.rs`); the
/// launcher sentinel (`None`) keeps it. Duplicated here because the
/// TUI cycle/draw logic needs the default without building a config.
pub(crate) const PROFILE_DEFAULT_MACHINE: &str = "q35";

/// Sound device seeded by `profile_base_config`; the launcher sentinel
/// (`None`) keeps it, `Some("none")` clears it (CLI `--audio-device
/// none` parity).
pub(crate) const PROFILE_DEFAULT_AUDIO_DEVICE: &str = "intel-hda";

/// Per-profile launcher settings layered onto `profile_base_config`.
/// `None` fields keep the launch-shape default (profile CPU, default
/// append, host-platform audio backend).
///
/// Deferred `QemuConfig` knobs (supervisor-side only; deliberately NOT
/// fields here): `loadvm` / `snapshot_after_boot` /
/// `snapshot_before_shutdown` are per-launch actions, not persisted
/// settings — they need a snapshot-tag picker (enumerate the data
/// disk's internal snapshots), the accel/cpu/smp/memory/machine
/// capture-tuple match warning, and one-shot capture/restore wiring at
/// spawn time in the runtime (`execute_effect` / GUI `start_vm`),
/// never `apply_settings` (a persisted tag would restore/capture on
/// every launch). Ports (`qmp_port`, `adb_hostfwd_port`,
/// `serial_socket_port`, `vnc_port`) are fixed launch-shape
/// allocations (4444/5555/7777) the status UIs hardcode; exposing them
/// needs per-profile allocation/conflict handling, not a field.
/// `bridge` (`Option<bool>`: auto/on/off) is already honoured by the
/// supervisor spawn (`bridge_wanted`); exposing it needs a tri-state
/// editor in both launchers keyed to the Video mode, which neither
/// existing toggle/cycle pattern provides.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ProfileSettings {
    pub(crate) memory_mb: u32,
    pub(crate) smp: u32,
    /// QEMU accelerator override; `None` keeps the probe recommendation
    /// from the profile launch shape. Edited by the GUI launcher (the
    /// TUI keeps its fixed field list and simply round-trips it).
    pub(crate) accel: Option<String>,
    pub(crate) cpu: Option<String>,
    pub(crate) renderer: Renderer,
    pub(crate) video: VideoMode,
    pub(crate) append_override: Option<String>,
    pub(crate) audio_backend: Option<String>,
    /// QEMU machine type (`-M`); `None` keeps the profile base (`q35`).
    pub(crate) machine: Option<String>,
    /// Direct VGA device override; `None` keeps the renderer-derived
    /// device (VirGL -> `virtio-vga-gl`, software -> QEMU default). An
    /// explicit value wins over the renderer for the device only; the
    /// renderer still controls the append fragment.
    pub(crate) vga_device: Option<String>,
    /// Sound device model; `None` keeps the profile base
    /// (`intel-hda`), `Some("none")` emits no sound device.
    pub(crate) audio_device: Option<String>,
    /// Experimental USB tablet (windowed only; ignored headless by the
    /// supervisor). Default off.
    pub(crate) usb_tablet: bool,
    /// Strict host-RAM guard margin in GiB; `None` stays warn-only
    /// (supervisor default 4 GiB margin), `Some(n)` refuses spawn below
    /// guest RAM + n GiB. `Some(0)` is meaningful (guest alone must fit).
    pub(crate) ram_guard_gb: Option<u64>,
}

impl Default for ProfileSettings {
    fn default() -> Self {
        Self {
            memory_mb: 6144,
            smp: 4,
            accel: None,
            cpu: None,
            renderer: Renderer::default(),
            video: VideoMode::default(),
            append_override: None,
            audio_backend: None,
            machine: None,
            vga_device: None,
            audio_device: None,
            usb_tablet: false,
            ram_guard_gb: None,
        }
    }
}

/// The whole launcher settings file: a version tag plus one entry per
/// profile name. Unknown profile keys are preserved (BTreeMap), and
/// missing entries fall back to `ProfileSettings::default()`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct LauncherSettings {
    #[serde(default)]
    pub(crate) version: u32,
    #[serde(default)]
    pub(crate) profiles: BTreeMap<String, ProfileSettings>,
}

impl LauncherSettings {
    /// Settings for one profile, normalized for hand-edited JSON:
    /// memory/SMP are clamped to the values the QEMU command line can
    /// accept, and VirGL is dropped for `android-x86` (verified only on
    /// the Bliss profiles; its append fragment does not apply there).
    pub(crate) fn for_profile(&self, name: &str) -> ProfileSettings {
        let mut s = self.profiles.get(name).cloned().unwrap_or_default();
        s.memory_mb = s.memory_mb.clamp(1024, 65536);
        s.smp = s.smp.clamp(1, 32);
        if let Some(guard) = s.ram_guard_gb {
            s.ram_guard_gb = Some(guard.min(64));
        }
        if name == "android-x86" && s.renderer == Renderer::Virgl {
            s.renderer = Renderer::Software;
        }
        s
    }

    pub(crate) fn entry_mut(&mut self, name: &str) -> &mut ProfileSettings {
        self.profiles.entry(name.to_string()).or_default()
    }

    /// Read the JSON file; a missing file is an empty settings set, a
    /// malformed one is an error (the caller decides whether to fall
    /// back to defaults).
    pub(crate) fn load(path: &Path) -> Result<Self, String> {
        match std::fs::read_to_string(path) {
            Ok(text) => serde_json::from_str(&text).map_err(|e| {
                format!(
                    "{} is not valid launcher settings JSON: {e}",
                    path.display()
                )
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(format!("cannot read {}: {e}", path.display())),
        }
    }

    pub(crate) fn save(&self, path: &Path) -> Result<(), String> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)
                    .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
            }
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|e| format!("cannot serialize launcher settings: {e}"))?;
        std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
    }
}

/// Cycle a sentinel-backed option setting (machine / VGA / audio
/// device): `options[0]` is the sentinel's display value, which maps
/// back to `None`; a stored value outside `options` (a custom text
/// edit) restarts from the sentinel on the next step, like the CPU
/// cycle. Pure so the wrap is unit-testable.
fn cycle_setting_option(
    current: Option<&str>,
    options: &[&str],
    sentinel: &str,
    delta: i32,
) -> Option<String> {
    let shown = current.filter(|v| !v.trim().is_empty()).unwrap_or(sentinel);
    let len = options.len() as i32;
    let idx = options.iter().position(|o| *o == shown).unwrap_or(0) as i32;
    let next = options[((idx + delta).rem_euclid(len)) as usize];
    if next == sentinel {
        None
    } else {
        Some(next.to_string())
    }
}

/// One Left/Right step on the RAM-guard setting: right from `None`
/// enters the strict margin at the warn-only default (4 GiB), left
/// from `Some(0)` returns to warn-only, and the strict margin is
/// capped at 64 GiB (mirroring the GUI slider and the `for_profile`
/// clamp). Pure so the boundary crossings are unit-testable.
fn adjust_ram_guard(current: Option<u64>, delta: i32) -> Option<u64> {
    match (current, delta) {
        (None, d) if d > 0 => Some(4),
        (None, _) => None,
        (Some(0), d) if d < 0 => None,
        (Some(g), d) if d > 0 => Some((g + 1).min(64)),
        (Some(g), _) => Some(g.saturating_sub(1)),
    }
}

/// Layer persisted settings onto a base `QemuConfig` (the profile
/// launch shape). Renderer virgl swaps the software-rendering append
/// fragment for the verified VirGL one and selects `virtio-vga-gl`;
/// an explicit append override wins over either.
pub(crate) fn apply_settings(cfg: &mut QemuConfig, s: &ProfileSettings) {
    cfg.memory_mb = s.memory_mb;
    cfg.smp = s.smp;
    if let Some(accel) = &s.accel {
        if !accel.trim().is_empty() {
            cfg.accel = accel.clone();
        }
    }
    if let Some(cpu) = &s.cpu {
        if !cpu.trim().is_empty() {
            cfg.cpu = Some(cpu.clone());
        }
    }
    match s.renderer {
        Renderer::Virgl => {
            cfg.vga_device = Some("virtio-vga-gl".to_string());
            if let Some(a) = &cfg.append {
                cfg.append = Some(a.replace(SW_RENDER_APPEND_EXTRA, VIRGL_APPEND_EXTRA));
            }
        }
        Renderer::Software => cfg.vga_device = None,
    }
    cfg.headless = matches!(s.video, VideoMode::Headless);
    if let Some(a) = &s.append_override {
        if !a.trim().is_empty() {
            cfg.append = Some(a.clone());
        }
    }
    cfg.audio_backend = s.audio_backend.clone();
    // Deferred knobs, now plumbed: blank explicit values are ignored
    // (base/renderer default survives), mirroring accel/cpu above.
    if let Some(machine) = &s.machine {
        let machine = machine.trim();
        if !machine.is_empty() {
            cfg.machine = Some(machine.to_string());
        }
    }
    // An explicit VGA device wins over the renderer-derived device
    // above (the renderer still owns the append fragment).
    if let Some(dev) = &s.vga_device {
        let dev = dev.trim();
        if !dev.is_empty() {
            cfg.vga_device = Some(dev.to_string());
        }
    }
    // `none` clears the profile-base sound device (CLI parity);
    // blank/`None` keeps it.
    if let Some(dev) = &s.audio_device {
        let dev = dev.trim();
        if dev == "none" {
            cfg.audio_device = None;
        } else if !dev.is_empty() {
            cfg.audio_device = Some(dev.to_string());
        }
    }
    cfg.usb_tablet = s.usb_tablet;
    cfg.ram_guard_gb = s.ram_guard_gb;
}

// ---------------------------------------------------------------------
// Home data
// ---------------------------------------------------------------------

/// One profile row on the Home screen (filesystem readiness is
/// resolved by the runtime, so tests can inject it).
#[derive(Debug, Clone)]
pub(crate) struct ProfileView {
    pub(crate) name: String,
    pub(crate) files: Vec<(String, bool)>,
    pub(crate) boot_ready: bool,
    pub(crate) fgo_ready: bool,
    pub(crate) fgo_detail: String,
    pub(crate) cpu_default: String,
}

// ---------------------------------------------------------------------
// Effects / async events
// ---------------------------------------------------------------------

/// Side effects requested by the state machine; the runtime executes
/// them, tests assert on them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Effect {
    StartVm { profile: String, launch_fgo: bool },
    StopVm,
    LaunchFgo,
    SaveSettings,
    RefreshCheckpoints { verify: bool },
    SaveCheckpoint { profile: String, name: String },
    RestoreCheckpoint { profile: String, name: String },
    DeleteCheckpoint { name: String },
    Quit,
}

/// Background VM work (spawn/shutdown/adb) reporting back to the UI.
pub(crate) enum VmEvent {
    Started {
        profile: String,
        session: Box<AndroidSession>,
    },
    StartFailed(String),
    Stopped {
        profile: String,
        status: Option<std::process::ExitStatus>,
    },
}

/// Background checkpoint/adb work reporting back to the UI.
pub(crate) enum JobEvent {
    Done {
        label: String,
        result: Result<String, String>,
        refresh_checkpoints: bool,
    },
    Checkpoints(Result<Vec<CheckpointInfo>, String>),
}

// ---------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Home,
    Settings,
    Checkpoints,
    Logs,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Focus {
    Profiles,
    Actions,
}

/// The VM lifecycle as the UI sees it. `Running` owns the live session
/// so polling (`try_wait`) and shutdown reuse the supervisor's child.
enum VmState {
    Stopped,
    Starting {
        profile: String,
        started: Instant,
    },
    Running {
        profile: String,
        session: Box<AndroidSession>,
        started: Instant,
    },
    Stopping {
        profile: String,
    },
}

impl VmState {
    fn label(&self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting { .. } => "starting",
            Self::Running { .. } => "running",
            Self::Stopping { .. } => "stopping",
        }
    }

    fn profile(&self) -> Option<&str> {
        match self {
            Self::Stopped => None,
            Self::Starting { profile, .. }
            | Self::Running { profile, .. }
            | Self::Stopping { profile } => Some(profile),
        }
    }

    fn started(&self) -> Option<Instant> {
        match self {
            Self::Starting { started, .. } | Self::Running { started, .. } => Some(*started),
            _ => None,
        }
    }
}

/// The deferred-FGO rule: launch only once the VM is running, no other
/// job is in flight, and the settle deadline has passed. A busy app keeps
/// the deadline pending (retried on a later tick) instead of dropping it.
/// Pure so the rule is unit-testable without a live session.
fn due_fgo_launch(running: bool, busy: bool, due: Option<Instant>, now: Instant) -> Option<Effect> {
    if running && !busy && due.map(|d| now >= d).unwrap_or(false) {
        Some(Effect::LaunchFgo)
    } else {
        None
    }
}

/// A pending text edit on a Settings field (CPU / append override /
/// machine / VGA device / audio device).
struct EditBuf {
    field: usize,
    value: String,
}

/// What a text prompt overlay is collecting.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PromptPurpose {
    CheckpointName,
}

struct Prompt {
    title: String,
    value: String,
    purpose: PromptPurpose,
}

/// What a yes/no confirmation will do when accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
enum PendingAction {
    RestoreCheckpoint { profile: String, name: String },
    DeleteCheckpoint { name: String },
}

struct Confirm {
    prompt: String,
    action: PendingAction,
}

/// The whole UI state machine. Construction takes the already-resolved
/// environment (profiles, settings, checkpoints, log text) so tests can
/// run it without a filesystem or QEMU.
pub(crate) struct App {
    screen: Screen,
    focus: Focus,
    profile_idx: usize,
    action_idx: usize,
    profiles: Vec<ProfileView>,
    settings: LauncherSettings,
    settings_path: PathBuf,
    settings_profile: String,
    settings_field: usize,
    edit: Option<EditBuf>,
    checkpoints: Vec<CheckpointInfo>,
    checkpoint_idx: usize,
    verify_checkpoints: bool,
    confirm: Option<Confirm>,
    prompt: Option<Prompt>,
    log: Vec<String>,
    log_path: PathBuf,
    log_scroll: usize,
    log_follow: bool,
    vm: VmState,
    vm_rx: Option<Receiver<VmEvent>>,
    job_rx: Option<Receiver<JobEvent>>,
    busy: Option<String>,
    message: String,
    fgo_pending: bool,
    fgo_due: Option<Instant>,
    should_quit: bool,
}

impl App {
    pub(crate) fn new(
        profiles: Vec<ProfileView>,
        settings: LauncherSettings,
        settings_path: PathBuf,
        checkpoints: Vec<CheckpointInfo>,
        log: Vec<String>,
        log_path: PathBuf,
    ) -> Self {
        Self {
            screen: Screen::Home,
            focus: Focus::Profiles,
            profile_idx: 0,
            action_idx: 0,
            profiles,
            settings,
            settings_path,
            settings_profile: String::new(),
            settings_field: 0,
            edit: None,
            checkpoints,
            checkpoint_idx: 0,
            verify_checkpoints: false,
            confirm: None,
            prompt: None,
            log,
            log_path,
            log_scroll: 0,
            log_follow: true,
            vm: VmState::Stopped,
            vm_rx: None,
            job_rx: None,
            busy: None,
            message: String::new(),
            fgo_pending: false,
            fgo_due: None,
            should_quit: false,
        }
    }

    fn current_profile(&self) -> &ProfileView {
        if let Some(p) = self.profiles.get(self.profile_idx) {
            return p;
        }
        if let Some(p) = self.profiles.first() {
            return p;
        }
        empty_profile()
    }

    fn select_profile(&mut self, name: &str) {
        if let Some(i) = self.profiles.iter().position(|p| p.name == name) {
            self.profile_idx = i;
        }
    }

    /// Replace the visible serial-log text (used by the runtime tick and
    /// tests).
    pub(crate) fn set_log_text(&mut self, text: &str) {
        self.log = text.lines().map(str::to_string).collect();
        if self.log_follow {
            self.log_scroll = 0;
        }
    }

    pub(crate) fn set_checkpoints(&mut self, items: Vec<CheckpointInfo>) {
        self.checkpoints = items;
        if self.checkpoint_idx >= self.checkpoints.len() {
            self.checkpoint_idx = self.checkpoints.len().saturating_sub(1);
        }
    }

    fn selected_checkpoint(&self) -> Option<&CheckpointInfo> {
        self.checkpoints.get(self.checkpoint_idx)
    }

    fn checkpoint_profile(&self, item: &CheckpointInfo) -> String {
        item.profile
            .clone()
            .filter(|p| valid_profile(p))
            .unwrap_or_else(|| self.current_profile().name.clone())
    }

    /// True when quitting needs cleanup (a VM is live or a background job
    /// is writing a disk); the runtime keeps the terminal in raw mode and
    /// shows a "cleaning up" frame until `shutdown_on_exit` returns.
    pub(crate) fn needs_exit_cleanup(&self) -> bool {
        !matches!(self.vm, VmState::Stopped) || self.busy.is_some()
    }

    /// Blocking cleanup when the TUI exits. A running guest is shut down
    /// through the same graceful ladder; a start in flight is waited for
    /// (its verdict is then shut down or discarded); a stop in flight is
    /// waited for to completion; and an in-flight checkpoint/adb job is
    /// waited for so an in-place disk restore is never torn by process
    /// exit. Deliberately unbounded: the process must not exit while a
    /// worker still owns QEMU or a half-copied data disk.
    pub(crate) fn shutdown_on_exit(&mut self) {
        match std::mem::replace(&mut self.vm, VmState::Stopped) {
            VmState::Running { mut session, .. } => {
                let _ = session.shutdown();
            }
            VmState::Starting { .. } => {
                // The spawn worker is detached: wait for its verdict, then
                // shut a successful session down (a failed one has no
                // child left). Never exit while it could still produce one.
                if let Some(VmEvent::Started { mut session, .. }) = self.recv_vm_event() {
                    let _ = session.shutdown();
                }
            }
            VmState::Stopping { .. } => {
                // The stop thread owns the session; wait for its verdict
                // (the ladder's worst case is ~46 s, so no short deadline).
                while let Some(ev) = self.recv_vm_event() {
                    if matches!(ev, VmEvent::Stopped { .. }) {
                        break;
                    }
                }
            }
            VmState::Stopped => {}
        }
        // An in-flight job may be copying the data disk in place.
        while self.busy.is_some() {
            let got = match &self.job_rx {
                Some(rx) => rx.recv_timeout(Duration::from_millis(250)),
                None => break,
            };
            match got {
                Ok(ev) => {
                    let _ = self.apply_job_event(ev);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => self.busy = None,
            }
        }
    }

    /// Blocking receive from the VM channel (keeps the receiver in place
    /// for later polls).
    fn recv_vm_event(&mut self) -> Option<VmEvent> {
        let rx = self.vm_rx.take()?;
        let ev = rx.recv().ok();
        self.vm_rx = Some(rx);
        ev
    }

    // -- key handling --------------------------------------------------

    /// Pure key handling: mutates UI state and returns the side effects
    /// the runtime should perform. No process, filesystem or terminal
    /// access happens here.
    pub(crate) fn handle_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if key.modifiers.contains(KeyModifiers::CONTROL) && matches!(key.code, KeyCode::Char('c')) {
            self.should_quit = true;
            return vec![Effect::Quit];
        }
        if self.prompt.is_some() {
            return self.handle_prompt_key(key);
        }
        if self.confirm.is_some() {
            return self.handle_confirm_key(key);
        }
        if self.edit.is_some() {
            return self.handle_edit_key(key);
        }
        match self.screen {
            Screen::Home => self.handle_home_key(key),
            Screen::Settings => self.handle_settings_key(key),
            Screen::Checkpoints => self.handle_checkpoints_key(key),
            Screen::Logs => self.handle_logs_key(key),
        }
    }

    fn handle_home_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => {
                self.focus = match self.focus {
                    Focus::Profiles => Focus::Actions,
                    Focus::Actions => Focus::Profiles,
                };
                Vec::new()
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.move_focus(-1);
                Vec::new()
            }
            KeyCode::Down | KeyCode::Char('j') => {
                self.move_focus(1);
                Vec::new()
            }
            KeyCode::Enter => self.activate_home(),
            KeyCode::Char('q') => {
                self.should_quit = true;
                vec![Effect::Quit]
            }
            KeyCode::Char('s') => self.request_start(false),
            KeyCode::Char('x') => vec![Effect::StopVm],
            KeyCode::Char('f') => vec![Effect::LaunchFgo],
            KeyCode::Char('g') => {
                self.open_settings();
                Vec::new()
            }
            KeyCode::Char('c') => {
                self.screen = Screen::Checkpoints;
                vec![Effect::RefreshCheckpoints {
                    verify: self.verify_checkpoints,
                }]
            }
            KeyCode::Char('l') => {
                self.screen = Screen::Logs;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn move_focus(&mut self, delta: i32) {
        match self.focus {
            Focus::Profiles => {
                let n = self.profiles.len() as i32;
                if n == 0 {
                    return;
                }
                self.profile_idx = ((self.profile_idx as i32 + delta).rem_euclid(n)) as usize;
            }
            Focus::Actions => {
                let n = ACTION_NAMES.len() as i32;
                self.action_idx = ((self.action_idx as i32 + delta).rem_euclid(n)) as usize;
            }
        }
    }

    fn activate_home(&mut self) -> Vec<Effect> {
        match self.focus {
            Focus::Profiles => {
                self.focus = Focus::Actions;
                Vec::new()
            }
            Focus::Actions => match self.action_idx {
                0 => self.request_start(false),
                1 => vec![Effect::StopVm],
                2 => vec![Effect::LaunchFgo],
                3 => {
                    self.open_settings();
                    Vec::new()
                }
                4 => {
                    self.screen = Screen::Checkpoints;
                    vec![Effect::RefreshCheckpoints {
                        verify: self.verify_checkpoints,
                    }]
                }
                5 => {
                    self.screen = Screen::Logs;
                    Vec::new()
                }
                _ => {
                    self.should_quit = true;
                    vec![Effect::Quit]
                }
            },
        }
    }

    fn open_settings(&mut self) {
        self.settings_profile = self.current_profile().name.clone();
        self.settings_field = 0;
        self.edit = None;
        self.screen = Screen::Settings;
    }

    /// Start request from the UI: refuse while a checkpoint/adb job runs
    /// (a restore rewrites the data disk in place, so QEMU must not open
    /// it mid-copy). The runtime checks the same condition again.
    fn request_start(&mut self, launch_fgo: bool) -> Vec<Effect> {
        if let Some(busy) = &self.busy {
            self.message = format!("busy ({busy}) - wait for the job before starting the VM");
            return Vec::new();
        }
        vec![Effect::StartVm {
            profile: self.current_profile().name.clone(),
            launch_fgo,
        }]
    }

    fn handle_settings_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::Home;
                vec![Effect::SaveSettings]
            }
            KeyCode::Up | KeyCode::Char('k') => {
                let n = SETTINGS_FIELDS.len() as i32;
                self.settings_field = ((self.settings_field as i32 - 1).rem_euclid(n)) as usize;
                Vec::new()
            }
            KeyCode::Down | KeyCode::Char('j') => {
                let n = SETTINGS_FIELDS.len() as i32;
                self.settings_field = ((self.settings_field as i32 + 1).rem_euclid(n)) as usize;
                Vec::new()
            }
            KeyCode::Left => {
                self.adjust_setting(-1);
                Vec::new()
            }
            KeyCode::Right => {
                self.adjust_setting(1);
                Vec::new()
            }
            KeyCode::Enter => {
                match self.settings_field {
                    2 | 5 | 7 | 8 | 9 => self.start_edit(),
                    _ => self.adjust_setting(1),
                }
                Vec::new()
            }
            KeyCode::Char('s') => vec![Effect::SaveSettings],
            _ => Vec::new(),
        }
    }

    fn adjust_setting(&mut self, delta: i32) {
        let cpu_default = self.current_profile().cpu_default.clone();
        let virgl_restricted = self.current_profile().name == "android-x86";
        let profile = self.settings_profile.clone();
        let s = self.settings.entry_mut(&profile);
        match self.settings_field {
            0 => {
                let step = 1024i64 * delta as i64;
                s.memory_mb = (s.memory_mb as i64 + step).clamp(1024, 65536) as u32;
            }
            1 => {
                s.smp = (s.smp as i64 + delta as i64).clamp(1, 32) as u32;
            }
            2 => {
                // Cycle the profile default -> bare qemu64 -> max
                // (duplicates collapsed when the profile default is
                // already bare qemu64).
                let current = s.cpu.clone().unwrap_or_else(|| cpu_default.clone());
                let mut options =
                    vec![cpu_default.clone(), "qemu64".to_string(), "max".to_string()];
                options.dedup();
                let len = options.len() as i32;
                let idx = options.iter().position(|o| *o == current).unwrap_or(0) as i32;
                let next = options[((idx + delta).rem_euclid(len)) as usize].clone();
                s.cpu = if next == cpu_default {
                    None
                } else {
                    Some(next)
                };
            }
            3 => {
                if virgl_restricted {
                    self.message = "VirGL is only verified on the Bliss profiles".to_string();
                } else {
                    s.renderer = s.renderer.toggled();
                }
            }
            4 => s.video = s.video.toggled(),
            5 => self.start_edit(),
            6 => {
                let default = crate::platform::default_audio_backend();
                s.audio_backend = match s.audio_backend.as_deref() {
                    None => Some(default.to_string()),
                    Some(b) if b == default => Some("none".to_string()),
                    _ => None,
                };
            }
            7 => {
                // Cycle profile default (q35) -> pc; Enter text-edits.
                s.machine = cycle_setting_option(
                    s.machine.as_deref(),
                    &[PROFILE_DEFAULT_MACHINE, "pc"],
                    PROFILE_DEFAULT_MACHINE,
                    delta,
                );
            }
            8 => {
                // Cycle renderer default -> virtio-vga-gl -> virtio-vga;
                // Enter text-edits a custom device.
                s.vga_device = cycle_setting_option(
                    s.vga_device.as_deref(),
                    &["", "virtio-vga-gl", "virtio-vga"],
                    "",
                    delta,
                );
            }
            9 => {
                // Cycle profile default (intel-hda) -> ac97 -> none;
                // Enter text-edits a custom device.
                s.audio_device = cycle_setting_option(
                    s.audio_device.as_deref(),
                    &["", "ac97", "none"],
                    "",
                    delta,
                );
            }
            10 => s.usb_tablet = !s.usb_tablet,
            11 => s.ram_guard_gb = adjust_ram_guard(s.ram_guard_gb, delta),
            _ => {}
        }
    }

    fn start_edit(&mut self) {
        let s = self.settings.for_profile(&self.settings_profile);
        let value = match self.settings_field {
            2 => s.cpu.clone().unwrap_or_default(),
            5 => s.append_override.clone().unwrap_or_default(),
            7 => s.machine.clone().unwrap_or_default(),
            8 => s.vga_device.clone().unwrap_or_default(),
            9 => s.audio_device.clone().unwrap_or_default(),
            _ => return,
        };
        self.edit = Some(EditBuf {
            field: self.settings_field,
            value,
        });
    }

    fn handle_edit_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(edit) = &mut self.edit else {
            return Vec::new();
        };
        match key.code {
            KeyCode::Esc => self.edit = None,
            KeyCode::Enter => {
                let edit = self.edit.take().unwrap();
                let value = edit.value.trim().to_string();
                let s = self.settings.entry_mut(&self.settings_profile);
                match edit.field {
                    2 => s.cpu = if value.is_empty() { None } else { Some(value) },
                    5 => s.append_override = if value.is_empty() { None } else { Some(value) },
                    7 => s.machine = if value.is_empty() { None } else { Some(value) },
                    8 => s.vga_device = if value.is_empty() { None } else { Some(value) },
                    9 => s.audio_device = if value.is_empty() { None } else { Some(value) },
                    _ => {}
                }
            }
            KeyCode::Backspace => {
                edit.value.pop();
            }
            KeyCode::Char(c) => edit.value.push(c),
            _ => {}
        }
        Vec::new()
    }

    fn handle_checkpoints_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::Home;
                Vec::new()
            }
            KeyCode::Up | KeyCode::Char('k') => {
                if self.checkpoint_idx > 0 {
                    self.checkpoint_idx -= 1;
                }
                Vec::new()
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.checkpoint_idx + 1 < self.checkpoints.len() {
                    self.checkpoint_idx += 1;
                }
                Vec::new()
            }
            KeyCode::Char('v') => {
                self.verify_checkpoints = !self.verify_checkpoints;
                vec![Effect::RefreshCheckpoints {
                    verify: self.verify_checkpoints,
                }]
            }
            KeyCode::Char('R') => vec![Effect::RefreshCheckpoints {
                verify: self.verify_checkpoints,
            }],
            KeyCode::Char('s') => {
                self.prompt = Some(Prompt {
                    title: format!(
                        "save checkpoint of {} (name, Enter to save)",
                        self.current_profile().name
                    ),
                    value: String::new(),
                    purpose: PromptPurpose::CheckpointName,
                });
                Vec::new()
            }
            KeyCode::Char('r') => {
                if let Some(cp) = self.selected_checkpoint() {
                    let profile = self.checkpoint_profile(cp);
                    let name = cp.name.clone();
                    self.confirm = Some(Confirm {
                        prompt: format!(
                            "restore checkpoint {name:?} over {profile}'s data disk? \
                             (current disk is kept as .bak, cold boot) [y/N]"
                        ),
                        action: PendingAction::RestoreCheckpoint { profile, name },
                    });
                }
                Vec::new()
            }
            KeyCode::Char('d') => {
                if let Some(cp) = self.selected_checkpoint() {
                    let name = cp.name.clone();
                    self.confirm = Some(Confirm {
                        prompt: format!("delete checkpoint {name:?} (qcow2 + records)? [y/N]"),
                        action: PendingAction::DeleteCheckpoint { name },
                    });
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_logs_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        match key.code {
            KeyCode::Esc => {
                self.screen = Screen::Home;
                Vec::new()
            }
            KeyCode::Up | KeyCode::Char('k') => {
                self.log_scroll = self.log_scroll.saturating_add(1);
                self.log_follow = false;
                Vec::new()
            }
            KeyCode::Down | KeyCode::Char('j') => {
                if self.log_scroll > 0 {
                    self.log_scroll -= 1;
                } else {
                    self.log_follow = true;
                }
                Vec::new()
            }
            KeyCode::PageUp => {
                self.log_scroll = self.log_scroll.saturating_add(10);
                self.log_follow = false;
                Vec::new()
            }
            KeyCode::PageDown => {
                self.log_scroll = self.log_scroll.saturating_sub(10);
                Vec::new()
            }
            KeyCode::Char('g') => {
                self.log_scroll = self.log.len();
                self.log_follow = false;
                Vec::new()
            }
            KeyCode::Char('G') => {
                self.log_scroll = 0;
                self.log_follow = true;
                Vec::new()
            }
            KeyCode::Char('f') => {
                self.log_follow = !self.log_follow;
                if self.log_follow {
                    self.log_scroll = 0;
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    fn handle_prompt_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        let Some(prompt) = &mut self.prompt else {
            return Vec::new();
        };
        match key.code {
            KeyCode::Esc => self.prompt = None,
            KeyCode::Backspace => {
                prompt.value.pop();
            }
            KeyCode::Char(c) => prompt.value.push(c),
            KeyCode::Enter => {
                let name = self
                    .prompt
                    .as_ref()
                    .map(|p| p.value.trim().to_string())
                    .unwrap_or_default();
                if !valid_checkpoint_name(&name) {
                    // Keep the prompt open so the name can be corrected.
                    self.message = format!(
                        "invalid checkpoint name {name:?} (letters, digits, '.', '_', '-')"
                    );
                    return Vec::new();
                }
                let prompt = self.prompt.take().unwrap();
                match prompt.purpose {
                    PromptPurpose::CheckpointName => {
                        return vec![Effect::SaveCheckpoint {
                            profile: self.current_profile().name.clone(),
                            name,
                        }];
                    }
                }
            }
            _ => {}
        }
        Vec::new()
    }

    fn handle_confirm_key(&mut self, key: KeyEvent) -> Vec<Effect> {
        if self.confirm.is_none() {
            return Vec::new();
        }
        match key.code {
            KeyCode::Char('y') | KeyCode::Char('Y') => {
                let confirm = self.confirm.take().unwrap();
                match confirm.action {
                    PendingAction::RestoreCheckpoint { profile, name } => {
                        vec![Effect::RestoreCheckpoint { profile, name }]
                    }
                    PendingAction::DeleteCheckpoint { name } => {
                        vec![Effect::DeleteCheckpoint { name }]
                    }
                }
            }
            KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {
                self.confirm = None;
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    // -- async polling -------------------------------------------------

    /// Poll background work and the running child; returns follow-up
    /// effects (e.g. refreshing checkpoints after a job, or a deferred
    /// FGO launch once the VM is up). Called from the runtime tick and
    /// directly by tests.
    pub(crate) fn poll_async(&mut self, now: Instant) -> Vec<Effect> {
        let mut vm_events = Vec::new();
        if let Some(rx) = &self.vm_rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => vm_events.push(ev),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.vm_rx = None;
                        break;
                    }
                }
            }
        }
        for ev in vm_events {
            self.apply_vm_event(ev);
        }

        let mut job_events = Vec::new();
        if let Some(rx) = &self.job_rx {
            loop {
                match rx.try_recv() {
                    Ok(ev) => job_events.push(ev),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        self.job_rx = None;
                        break;
                    }
                }
            }
        }
        let mut effects = Vec::new();
        for ev in job_events {
            if let Some(effect) = self.apply_job_event(ev) {
                effects.push(effect);
            }
        }

        // Poll the live child so a guest that exits on its own returns
        // the UI to "stopped" without a Stop press, and pump the serial
        // socket every tick (drains it into the log, keeps the guest
        // console flowing, and runs the prompt/diag housekeeping).
        let mut exited = None;
        if let VmState::Running { session, .. } = &mut self.vm {
            session.pump();
            if let Some(status) = session.try_wait() {
                exited = Some(status);
            }
        }
        if let Some(status) = exited {
            let profile = self.vm.profile().unwrap_or("?").to_string();
            self.vm = VmState::Stopped;
            self.message = format!("VM {profile} exited ({status}){}", qemu_stdio_tail());
        }

        if let Some(effect) = due_fgo_launch(
            matches!(self.vm, VmState::Running { .. }),
            self.busy.is_some(),
            self.fgo_due,
            now,
        ) {
            self.fgo_due = None;
            effects.push(effect);
        }
        effects
    }

    fn apply_vm_event(&mut self, ev: VmEvent) {
        match ev {
            VmEvent::Started { profile, session } => {
                self.vm = VmState::Running {
                    profile: profile.clone(),
                    session,
                    started: Instant::now(),
                };
                self.message = format!("VM {profile} running (adb 127.0.0.1:{ADB_PORT})");
                if self.fgo_pending {
                    self.fgo_pending = false;
                    self.fgo_due = Some(Instant::now() + Duration::from_secs(20));
                    self.message
                        .push_str("; FGO launch queued after boot settles");
                }
            }
            VmEvent::StartFailed(e) => {
                self.vm = VmState::Stopped;
                self.fgo_pending = false;
                self.message = format!("VM start failed: {e}{}", qemu_stdio_tail());
            }
            VmEvent::Stopped { profile, status } => {
                self.vm = VmState::Stopped;
                self.fgo_pending = false;
                self.fgo_due = None;
                self.message = match status {
                    Some(st) => format!("VM {profile} stopped ({st}){}", qemu_stdio_tail()),
                    None => format!("VM {profile} stopped (killed after grace)"),
                };
            }
        }
    }

    fn apply_job_event(&mut self, ev: JobEvent) -> Option<Effect> {
        match ev {
            JobEvent::Done {
                label,
                result,
                refresh_checkpoints,
            } => {
                self.busy = None;
                self.message = match result {
                    Ok(m) => format!("{label}: {m}"),
                    Err(e) => format!("{label} failed: {e}"),
                };
                if refresh_checkpoints {
                    Some(Effect::RefreshCheckpoints {
                        verify: self.verify_checkpoints,
                    })
                } else {
                    None
                }
            }
            JobEvent::Checkpoints(result) => {
                self.busy = None;
                match result {
                    Ok(items) => {
                        self.message = format!("{} checkpoint(s)", items.len());
                        self.set_checkpoints(items);
                    }
                    Err(e) => self.message = format!("checkpoint list failed: {e}"),
                }
                None
            }
        }
    }

    // -- drawing -------------------------------------------------------

    pub(crate) fn draw(&self, frame: &mut Frame) {
        let area = frame.area();
        if area.width < 24 || area.height < 8 {
            frame.render_widget(Paragraph::new("terminal too small"), area);
            return;
        }
        let chunks = Layout::vertical([
            Constraint::Length(3),
            Constraint::Min(3),
            Constraint::Length(2),
        ])
        .split(area);
        self.draw_header(frame, chunks[0]);
        match self.screen {
            Screen::Home => self.draw_home(frame, chunks[1]),
            Screen::Settings => self.draw_settings(frame, chunks[1]),
            Screen::Checkpoints => self.draw_checkpoints(frame, chunks[1]),
            Screen::Logs => self.draw_logs(frame, chunks[1]),
        }
        self.draw_footer(frame, chunks[2]);
        if let Some(prompt) = &self.prompt {
            self.draw_prompt(frame, prompt);
        }
        if let Some(confirm) = &self.confirm {
            draw_popup(
                frame,
                "confirm",
                &confirm.prompt,
                "y = yes   n / Esc = cancel",
            );
        }
    }

    fn draw_header(&self, frame: &mut Frame, area: Rect) {
        let mut status = format!("VM: {}", self.vm.label());
        if let Some(p) = self.vm.profile() {
            status.push_str(&format!(" {p}"));
        }
        if matches!(self.vm, VmState::Running { .. } | VmState::Starting { .. }) {
            status.push_str(&format!("  adb 127.0.0.1:{ADB_PORT}"));
        }
        if let Some(started) = self.vm.started() {
            status.push_str(&format!("  {}s", started.elapsed().as_secs()));
        }
        let line = Line::from(vec![
            Span::styled(
                "zero-sail play",
                Style::default().add_modifier(Modifier::BOLD),
            ),
            Span::raw("  |  "),
            Span::styled(
                status,
                Style::default().fg(if matches!(self.vm, VmState::Running { .. }) {
                    Color::Green
                } else {
                    Color::Yellow
                }),
            ),
        ]);
        let block = Block::default().borders(Borders::ALL);
        frame.render_widget(Paragraph::new(line).block(block), area);
    }

    fn draw_home(&self, frame: &mut Frame, area: Rect) {
        let chunks = Layout::horizontal([Constraint::Percentage(55), Constraint::Percentage(45)])
            .split(area);
        let profile_items: Vec<ListItem> = self
            .profiles
            .iter()
            .map(|p| {
                let ready = if p.boot_ready {
                    Span::styled("ready", Style::default().fg(Color::Green))
                } else {
                    Span::styled("missing files", Style::default().fg(Color::Red))
                };
                let files = p
                    .files
                    .iter()
                    .map(|(name, ok)| format!("{} {}", if *ok { "[x]" } else { "[ ]" }, name))
                    .collect::<Vec<_>>()
                    .join("  ");
                let fgo = if p.fgo_ready {
                    Span::styled("FGO splits ready", Style::default().fg(Color::Green))
                } else {
                    Span::styled("FGO splits missing", Style::default().fg(Color::Red))
                };
                ListItem::new(vec![
                    Line::from(vec![
                        Span::styled(
                            format!("{} ", p.name),
                            Style::default().add_modifier(Modifier::BOLD),
                        ),
                        ready,
                    ]),
                    Line::from(format!("  {files}")),
                    Line::from(vec![Span::raw("  "), fgo]),
                    Line::from(format!("  {}", p.fgo_detail)),
                ])
            })
            .collect();
        let mut profile_state = ListState::default().with_selected(Some(self.profile_idx));
        let profiles = List::new(profile_items)
            .block(
                Block::default()
                    .borders(Borders::ALL)
                    .title(" guest profiles "),
            )
            .highlight_style(highlight(self.focus == Focus::Profiles))
            .highlight_symbol("> ");
        frame.render_stateful_widget(profiles, chunks[0], &mut profile_state);

        let action_items: Vec<ListItem> = ACTION_NAMES
            .iter()
            .map(|a| ListItem::new(Line::from(*a)))
            .collect();
        let mut action_state = ListState::default().with_selected(Some(self.action_idx));
        let actions = List::new(action_items)
            .block(Block::default().borders(Borders::ALL).title(" actions "))
            .highlight_style(highlight(self.focus == Focus::Actions))
            .highlight_symbol("> ");
        frame.render_stateful_widget(actions, chunks[1], &mut action_state);
    }

    fn draw_settings(&self, frame: &mut Frame, area: Rect) {
        let s = self.settings.for_profile(&self.settings_profile);
        let cpu_default = self.current_profile().cpu_default.clone();
        let values = [
            s.memory_mb.to_string(),
            s.smp.to_string(),
            s.cpu
                .clone()
                .unwrap_or_else(|| format!("{cpu_default} (profile default)")),
            s.renderer.label().to_string(),
            s.video.label().to_string(),
            s.append_override
                .clone()
                .filter(|a| !a.trim().is_empty())
                .unwrap_or_else(|| "(launch default)".to_string()),
            s.audio_backend.clone().unwrap_or_else(|| {
                format!("default ({})", crate::platform::default_audio_backend())
            }),
            s.machine
                .clone()
                .filter(|m| !m.trim().is_empty())
                .unwrap_or_else(|| format!("{PROFILE_DEFAULT_MACHINE} (profile default)")),
            s.vga_device
                .clone()
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| match s.renderer {
                    Renderer::Virgl => "virtio-vga-gl (renderer default)".to_string(),
                    Renderer::Software => "(QEMU default)".to_string(),
                }),
            s.audio_device
                .clone()
                .filter(|d| !d.trim().is_empty())
                .unwrap_or_else(|| format!("{PROFILE_DEFAULT_AUDIO_DEVICE} (profile default)")),
            if s.usb_tablet { "on" } else { "off" }.to_string(),
            match s.ram_guard_gb {
                Some(guard) => format!("strict (+{guard} GiB)"),
                None => "warn-only".to_string(),
            },
        ];
        let items: Vec<ListItem> = SETTINGS_FIELDS
            .iter()
            .zip(values.iter())
            .enumerate()
            .map(|(i, (field, value))| {
                let editing = self
                    .edit
                    .as_ref()
                    .filter(|e| e.field == i)
                    .map(|e| format!("{}_", e.value));
                let shown = editing.unwrap_or_else(|| value.clone());
                ListItem::new(Line::from(vec![
                    Span::styled(
                        format!("{field:<16}"),
                        Style::default().add_modifier(Modifier::BOLD),
                    ),
                    Span::raw(shown),
                ]))
            })
            .collect();
        let mut state = ListState::default().with_selected(Some(self.settings_field));
        let title = format!(" settings: {} (s save, Esc back) ", self.settings_profile);
        let list = List::new(items)
            .block(Block::default().borders(Borders::ALL).title(title))
            .highlight_style(highlight(true))
            .highlight_symbol("> ");
        frame.render_stateful_widget(list, area, &mut state);
    }

    fn draw_checkpoints(&self, frame: &mut Frame, area: Rect) {
        let items: Vec<ListItem> = if self.checkpoints.is_empty() {
            vec![ListItem::new("no checkpoints in images/checkpoints/")]
        } else {
            self.checkpoints
                .iter()
                .map(|c| {
                    let sha = match c.verified {
                        Some(true) => "sha ok".to_string(),
                        Some(false) => "sha MISMATCH".to_string(),
                        None => c
                            .recorded_sha
                            .as_ref()
                            .map(|_| "sha unverified".to_string())
                            .unwrap_or_else(|| "no sha record".to_string()),
                    };
                    let created = c.created.clone().unwrap_or_else(|| "?".to_string());
                    ListItem::new(Line::from(format!(
                        "{:<24} {:<11} {:>9}  {:<20} {}",
                        c.name,
                        c.profile.clone().unwrap_or_else(|| "?".to_string()),
                        human_size(c.size_bytes),
                        created,
                        sha
                    )))
                })
                .collect()
        };
        let mut state = ListState::default().with_selected(Some(self.checkpoint_idx));
        let title = format!(
            " checkpoints{}{} ",
            if self.verify_checkpoints {
                " (verify on)"
            } else {
                ""
            },
            self.busy
                .as_ref()
                .map(|b| format!(" — {b}"))
                .unwrap_or_default()
        );
        let list = List::new(items)
            .block(Block::default().borders(Borders::ALL).title(title))
            .highlight_style(highlight(true))
            .highlight_symbol("> ");
        frame.render_stateful_widget(list, area, &mut state);
    }

    fn draw_logs(&self, frame: &mut Frame, area: Rect) {
        let height = area.height.saturating_sub(2) as usize;
        // `log_scroll` counts lines up from the tail; a value at/over the
        // line count means "show from the top" (the `g` key).
        let (start, end) = if self.log_scroll >= self.log.len() {
            (0, height.min(self.log.len()))
        } else {
            let end = self.log.len() - self.log_scroll;
            (end.saturating_sub(height), end)
        };
        let lines: Vec<Line> = self.log[start..end]
            .iter()
            .map(|l| Line::from(l.clone()))
            .collect();
        let title = format!(
            " logs: {} ({}, {} lines) ",
            self.log_path.display(),
            if self.log_follow { "follow" } else { "paused" },
            self.log.len()
        );
        let paragraph = Paragraph::new(lines)
            .block(Block::default().borders(Borders::ALL).title(title))
            .wrap(Wrap { trim: false });
        frame.render_widget(paragraph, area);
    }

    fn draw_footer(&self, frame: &mut Frame, area: Rect) {
        let hints = match self.screen {
            Screen::Home => {
                "Tab pane  Up/Down move  Enter select  s start  x stop  f FGO  g settings  c checkpoints  l logs  q quit"
            }
            Screen::Settings => {
                "Up/Down field  Left/Right adjust  Enter edit/cycle  s save  Esc back (saves)"
            }
            Screen::Checkpoints => {
                "Up/Down select  s save  r restore  d delete  v verify  R refresh  Esc back"
            }
            Screen::Logs => "Up/Down scroll  PgUp/PgDn  g top  G tail  f follow  Esc back",
        };
        let lines = vec![
            Line::from(Span::styled(hints, Style::default().fg(Color::DarkGray))),
            Line::from(vec![
                Span::styled(
                    self.message.clone(),
                    Style::default().fg(if self.busy.is_some() {
                        Color::Yellow
                    } else {
                        Color::Cyan
                    }),
                ),
                Span::styled(
                    if self.busy.is_some() { "  ..." } else { "" },
                    Style::default().fg(Color::Yellow),
                ),
            ]),
        ];
        frame.render_widget(Paragraph::new(lines), area);
    }

    fn draw_prompt(&self, frame: &mut Frame, prompt: &Prompt) {
        draw_popup(
            frame,
            "checkpoint name",
            &format!("{}: {}", prompt.title, prompt.value),
            "Enter = confirm   Esc = cancel",
        );
    }
}

fn highlight(focused: bool) -> Style {
    if focused {
        Style::default()
            .fg(Color::Cyan)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(Color::DarkGray)
    }
}

/// Placeholder profile when none were resolved (the runtime always resolves
/// the three built-ins; drawing and key handling must not panic anyway).
fn empty_profile() -> &'static ProfileView {
    static EMPTY: std::sync::OnceLock<ProfileView> = std::sync::OnceLock::new();
    EMPTY.get_or_init(|| ProfileView {
        name: "-".to_string(),
        files: Vec::new(),
        boot_ready: false,
        fgo_ready: false,
        fgo_detail: String::new(),
        cpu_default: "qemu64".to_string(),
    })
}

/// Clear a centered popup area and render a bordered message.
fn draw_popup(frame: &mut Frame, title: &str, body: &str, hint: &str) {
    let area = frame.area();
    let width = area.width.saturating_sub(8).clamp(20, 90);
    let height = 7.min(area.height);
    let popup = Rect {
        x: area.x + (area.width.saturating_sub(width)) / 2,
        y: area.y + (area.height.saturating_sub(height)) / 2,
        width,
        height,
    };
    frame.render_widget(Clear, popup);
    let text = vec![
        Line::from(body.to_string()),
        Line::from(""),
        Line::from(Span::styled(hint, Style::default().fg(Color::DarkGray))),
    ];
    let paragraph = Paragraph::new(text)
        .block(
            Block::default()
                .borders(Borders::ALL)
                .title(format!(" {title} ")),
        )
        .wrap(Wrap { trim: true });
    frame.render_widget(paragraph, popup);
}

// ---------------------------------------------------------------------
// Runtime (terminal + real side effects)
// ---------------------------------------------------------------------

/// The `play` subcommand: parse flags, resolve the environment, run the
/// TUI, and restore the terminal on exit.
pub fn run_play(args: &[String]) -> ExitCode {
    if args.iter().skip(1).any(|a| a == "--help" || a == "-h") {
        print!("{PLAY_USAGE}");
        return ExitCode::SUCCESS;
    }
    let mut config_path = PathBuf::from(DEFAULT_CONFIG_PATH);
    let mut initial_guest: Option<String> = None;
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--guest" => {
                if let Some(v) = args.get(i + 1) {
                    initial_guest = Some(v.clone());
                    i += 1;
                }
            }
            "--config" => {
                if let Some(v) = args.get(i + 1) {
                    config_path = PathBuf::from(v);
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }

    let (settings, mut note) = match LauncherSettings::load(&config_path) {
        Ok(s) => (s, None),
        Err(e) => (
            LauncherSettings::default(),
            Some(format!("{e}; using defaults")),
        ),
    };
    let checkpoints = list_checkpoints(&checkpoint_dir(), false).unwrap_or_default();
    let log_path = PathBuf::from(SERIAL_LOG_PATH);
    let log_text = supervisor::read_text_tail(&log_path, SERIAL_LOG_TAIL_BYTES);
    let mut app = App::new(
        profile_views(),
        settings,
        config_path,
        checkpoints,
        log_text.lines().map(str::to_string).collect(),
        log_path,
    );
    if let Some(guest) = initial_guest {
        let known = guest_profile(&["play".to_string(), "--guest".to_string(), guest.clone()]).name;
        app.select_profile(known);
        if known != guest {
            let msg = format!("unknown guest {guest:?}; using {known}");
            note = Some(match note.take() {
                Some(n) => format!("{n}; {msg}"),
                None => msg,
            });
        }
    }
    if let Some(n) = note {
        app.message = n;
    }

    if !std::io::IsTerminal::is_terminal(&std::io::stdout())
        || !std::io::IsTerminal::is_terminal(&std::io::stdin())
    {
        eprintln!("play: needs an interactive terminal (stdin and stdout must be a TTY)");
        return ExitCode::FAILURE;
    }
    match run_terminal(&mut app) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("play: terminal error: {e}");
            ExitCode::FAILURE
        }
    }
}

pub(crate) fn profile_views() -> Vec<ProfileView> {
    let (fgo_ready, fgo_detail) = fgo_readiness();
    launcher::PROFILE_NAMES
        .iter()
        .map(|name| {
            let prof =
                guest_profile(&["play".to_string(), "--guest".to_string(), name.to_string()]);
            let files = vec![
                ("kernel".to_string(), prof.kernel.exists()),
                ("initrd".to_string(), prof.initrd.exists()),
                ("ISO".to_string(), prof.cdrom.exists()),
                ("disk".to_string(), prof.disk.exists()),
            ];
            let boot_ready = prof.kernel.exists() && prof.initrd.exists() && prof.cdrom.exists();
            ProfileView {
                name: name.to_string(),
                files,
                boot_ready,
                fgo_ready,
                fgo_detail: fgo_detail.clone(),
                cpu_default: prof.cpu_default.to_string(),
            }
        })
        .collect()
}

fn qemu_stdio_tail() -> String {
    let text = supervisor::read_text_tail(Path::new(QEMU_STDIO_LOG), QEMU_STDIO_TAIL_BYTES);
    let lines: Vec<&str> = text.lines().filter(|l| !l.trim().is_empty()).collect();
    if lines.is_empty() {
        return String::new();
    }
    let tail = &lines[lines.len().saturating_sub(6)..];
    format!(" | qemu: {}", tail.join(" / "))
}

fn fgo_readiness() -> (bool, String) {
    if let Ok(entries) = std::fs::read_dir("images/fgo") {
        for entry in entries.flatten() {
            let dir = entry.path();
            if !dir.is_dir() {
                continue;
            }
            let apks = std::fs::read_dir(&dir)
                .map(|rd| {
                    rd.flatten()
                        .filter(|e| e.path().extension().map(|x| x == "apk").unwrap_or(false))
                        .count()
                })
                .unwrap_or(0);
            if apks > 0 {
                return (true, format!("{} ({} apk)", dir.display(), apks));
            }
        }
    }
    (false, "no splits under images/fgo/".to_string())
}

fn run_terminal(app: &mut App) -> std::io::Result<()> {
    enable_raw_mode()?;
    let mut stdout = std::io::stdout();
    if let Err(e) = execute!(stdout, EnterAlternateScreen) {
        let _ = disable_raw_mode();
        return Err(e);
    }
    // Terminal restore on panic is only safe from the main thread: a
    // worker panic must not yank the UI out of raw/alternate screen
    // while it keeps drawing.
    let main_thread = std::thread::current().id();
    let panic_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == main_thread {
            restore_terminal();
        }
        panic_hook(info);
    }));
    let backend = CrosstermBackend::new(stdout);
    let mut terminal = match Terminal::new(backend) {
        Ok(t) => t,
        Err(e) => {
            restore_terminal();
            return Err(e);
        }
    };
    let result = event_loop(&mut terminal, app);
    // Clean up while still in raw mode / the alternate screen: a VM start
    // or a disk-copying checkpoint job must finish before we exit, and
    // raw mode keeps a second Ctrl-C from killing the process mid-cleanup.
    if app.needs_exit_cleanup() {
        app.message =
            "cleaning up (waiting for the VM/checkpoint) - do not close this window...".to_string();
        let _ = terminal.draw(|frame| app.draw(frame));
    }
    app.shutdown_on_exit();
    restore_terminal();
    let _ = terminal.show_cursor();
    result
}

fn restore_terminal() {
    let _ = disable_raw_mode();
    let _ = execute!(
        std::io::stdout(),
        LeaveAlternateScreen,
        crossterm::cursor::Show
    );
}

fn event_loop<B: ratatui::backend::Backend>(
    terminal: &mut Terminal<B>,
    app: &mut App,
) -> std::io::Result<()> {
    let mut last_tick = Instant::now();
    loop {
        terminal.draw(|frame| app.draw(frame))?;
        if event::poll(Duration::from_millis(100))? {
            match event::read()? {
                Event::Key(key) if key.kind == KeyEventKind::Press => {
                    for effect in app.handle_key(key) {
                        execute_effect(app, effect);
                    }
                }
                // Ratatui re-reads the terminal size on every draw, so a
                // resize needs no state of its own.
                Event::Resize(_, _) => {}
                _ => {}
            }
        }
        if last_tick.elapsed() >= Duration::from_millis(200) {
            last_tick = Instant::now();
            for effect in app.poll_async(Instant::now()) {
                execute_effect(app, effect);
            }
            if app.log_follow {
                // Bounded tail, not the whole growing log: this runs every
                // 200 ms for as long as the launcher is open.
                let text = supervisor::read_text_tail(&app.log_path, SERIAL_LOG_TAIL_BYTES);
                if !text.is_empty() {
                    app.set_log_text(&text);
                }
            }
        }
        if app.should_quit {
            break;
        }
    }
    Ok(())
}

fn execute_effect(app: &mut App, effect: Effect) {
    match effect {
        Effect::Quit => app.should_quit = true,
        Effect::StartVm {
            profile,
            launch_fgo,
        } => start_vm(app, &profile, launch_fgo),
        Effect::StopVm => stop_vm(app),
        Effect::LaunchFgo => launch_fgo(app),
        Effect::SaveSettings => match app.settings.save(&app.settings_path) {
            Ok(()) => app.message = format!("settings saved to {}", app.settings_path.display()),
            Err(e) => app.message = format!("settings save failed: {e}"),
        },
        Effect::RefreshCheckpoints { verify } => refresh_checkpoints(app, verify),
        Effect::SaveCheckpoint { profile, name } => {
            spawn_checkpoint_job(app, CpJob::Save { profile, name })
        }
        Effect::RestoreCheckpoint { profile, name } => {
            spawn_checkpoint_job(app, CpJob::Restore { profile, name })
        }
        Effect::DeleteCheckpoint { name } => spawn_checkpoint_job(app, CpJob::Delete { name }),
    }
}

fn start_vm(app: &mut App, profile: &str, launch_fgo: bool) {
    if !matches!(app.vm, VmState::Stopped) {
        app.message = format!("VM is already {} ({})", app.vm.label(), profile);
        return;
    }
    // A checkpoint job may be copying the data disk in place (restore):
    // QEMU must not open it mid-copy.
    if let Some(busy) = &app.busy {
        app.message = format!("busy ({busy}) - wait for the job before starting the VM");
        return;
    }
    let prof = guest_profile(&[
        "play".to_string(),
        "--guest".to_string(),
        profile.to_string(),
    ]);
    for (label, path) in [
        ("kernel", &prof.kernel),
        ("initrd", &prof.initrd),
        ("ISO", &prof.cdrom),
    ] {
        if !path.exists() {
            app.message = format!(
                "{profile}: {label} missing at {} - run `zero-sail setup` first",
                path.display()
            );
            return;
        }
    }
    let settings = app.settings.for_profile(profile);
    let mut cfg = profile_base_config(&prof, settings.memory_mb);
    apply_settings(&mut cfg, &settings);
    // The TUI owns the terminal: QEMU's own stdio goes to a log file
    // (its tail is shown on failures) instead of the screen.
    cfg.quiet_stdio = true;
    cfg.stdio_log = Some(PathBuf::from(QEMU_STDIO_LOG));
    let _ = std::fs::remove_file(QEMU_STDIO_LOG);

    let (tx, rx) = mpsc::channel();
    app.vm_rx = Some(rx);
    app.vm = VmState::Starting {
        profile: profile.to_string(),
        started: Instant::now(),
    };
    app.fgo_pending = launch_fgo;
    app.message = format!(
        "starting {profile} ({} MiB, {} vCPU, {})...",
        cfg.memory_mb,
        cfg.smp,
        if cfg.headless { "headless" } else { "window" }
    );
    let profile = profile.to_string();
    std::thread::spawn(move || match AndroidSession::spawn(&cfg) {
        Ok(session) => {
            let _ = tx.send(VmEvent::Started {
                profile,
                session: Box::new(session),
            });
        }
        Err(e) => {
            let _ = tx.send(VmEvent::StartFailed(e.to_string()));
        }
    });
}

fn stop_vm(app: &mut App) {
    let old = std::mem::replace(&mut app.vm, VmState::Stopped);
    match old {
        VmState::Running {
            profile,
            mut session,
            ..
        } => {
            let (tx, rx) = mpsc::channel();
            app.vm_rx = Some(rx);
            app.message = format!("stopping {profile} (graceful shutdown, then kill)...");
            app.vm = VmState::Stopping {
                profile: profile.clone(),
            };
            std::thread::spawn(move || {
                let status = session.shutdown();
                let _ = tx.send(VmEvent::Stopped { profile, status });
            });
        }
        other => {
            app.vm = other;
            app.message = "no running VM to stop".to_string();
        }
    }
}

fn launch_fgo(app: &mut App) {
    match &app.vm {
        VmState::Running { profile, .. } => {
            let profile = profile.clone();
            spawn_fgo_launch(app, &profile);
        }
        VmState::Stopped => {
            let profile = app.current_profile().name.clone();
            start_vm(app, &profile, true);
        }
        _ => {
            app.fgo_pending = true;
            app.message = "FGO will launch when the VM is running".to_string();
        }
    }
}

fn spawn_fgo_launch(app: &mut App, profile: &str) {
    if app.busy.is_some() {
        app.message = "busy — wait for the current job".to_string();
        return;
    }
    let Some(adb) = supervisor::locate_adb() else {
        app.message = "adb not found (install Android platform-tools)".to_string();
        return;
    };
    let (tx, rx) = mpsc::channel();
    app.job_rx = Some(rx);
    app.busy = Some("launching FGO".to_string());
    let profile = profile.to_string();
    std::thread::spawn(move || {
        // Same hostfwd address the supervisor's adb calls use: connect
        // first, then launch the package's launcher activity.
        let serial = format!("127.0.0.1:{ADB_PORT}");
        let mut connect = std::process::Command::new(&adb);
        connect.args(["connect", &serial]);
        let connected = supervisor::run_with_timeout(&mut connect, Duration::from_secs(15))
            .map(|(status, _)| status.success())
            .unwrap_or(false);
        let result = if !connected {
            Err(format!("adb connect {serial} failed (guest not booted?)"))
        } else {
            let mut cmd = std::process::Command::new(adb);
            cmd.arg("-s").arg(&serial).args([
                "shell",
                "monkey",
                "-p",
                "com.aniplex.fategrandorder",
                "-c",
                "android.intent.category.LAUNCHER",
                "1",
            ]);
            match supervisor::run_with_timeout(&mut cmd, Duration::from_secs(30)) {
                Some((status, _out)) if status.success() => {
                    Ok(format!("FGO launch sent on {profile}"))
                }
                Some((status, out)) => Err(format!("adb exited with {status}: {out}")),
                None => Err("adb could not be run".to_string()),
            }
        };
        let _ = tx.send(JobEvent::Done {
            label: "launch FGO".to_string(),
            result,
            refresh_checkpoints: false,
        });
    });
}

fn refresh_checkpoints(app: &mut App, verify: bool) {
    if app.busy.is_some() {
        app.message = "busy — wait for the current job".to_string();
        return;
    }
    let (tx, rx) = mpsc::channel();
    app.job_rx = Some(rx);
    app.busy = Some(if verify {
        "verifying checkpoints".to_string()
    } else {
        "loading checkpoints".to_string()
    });
    std::thread::spawn(move || {
        let result = list_checkpoints(&checkpoint_dir(), verify);
        let _ = tx.send(JobEvent::Checkpoints(result));
    });
}

enum CpJob {
    Save { profile: String, name: String },
    Restore { profile: String, name: String },
    Delete { name: String },
}

fn spawn_checkpoint_job(app: &mut App, job: CpJob) {
    if app.busy.is_some() {
        app.message = "busy — wait for the current job".to_string();
        return;
    }
    // Never checkpoint/restore under a live guest: the disk is locked
    // and a restore would race QEMU's writer.
    if matches!(
        app.vm,
        VmState::Running { .. } | VmState::Starting { .. } | VmState::Stopping { .. }
    ) {
        app.message = "stop the VM before checkpoint operations".to_string();
        return;
    }
    let label = match &job {
        CpJob::Save { name, .. } => format!("save checkpoint {name}"),
        CpJob::Restore { name, .. } => format!("restore checkpoint {name}"),
        CpJob::Delete { name } => format!("delete checkpoint {name}"),
    };
    let (tx, rx) = mpsc::channel();
    app.job_rx = Some(rx);
    app.busy = Some(label.clone());
    std::thread::spawn(move || {
        let result = match job {
            CpJob::Save { profile, name } => {
                let prof =
                    guest_profile(&["play".to_string(), "--guest".to_string(), profile.clone()]);
                save_checkpoint(&prof.disk, &profile, &name, &checkpoint_dir()).map(|info| {
                    format!(
                        "{} ({}, {})",
                        info.checkpoint.display(),
                        human_size(info.size_bytes),
                        info.sha256
                    )
                })
            }
            CpJob::Restore { profile, name } => {
                let prof =
                    guest_profile(&["play".to_string(), "--guest".to_string(), profile.clone()]);
                let cp = launcher::checkpoint_qcow2_path(&checkpoint_dir(), &name);
                restore_checkpoint(&cp, &prof.disk).map(|info| {
                    format!(
                        "{} -> {} (backup {}, qemu-img {})",
                        info.checkpoint.display(),
                        info.disk.display(),
                        info.backup
                            .as_ref()
                            .map(|b| b.display().to_string())
                            .unwrap_or_else(|| "none".to_string()),
                        info.check
                    )
                })
            }
            CpJob::Delete { name } => delete_checkpoint(&name, &checkpoint_dir())
                .map(|removed| format!("{} file(s) removed", removed.len())),
        };
        let _ = tx.send(JobEvent::Done {
            label,
            result,
            refresh_checkpoints: true,
        });
    });
}

// ---------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::backend::TestBackend;

    fn profile(name: &str, ready: bool) -> ProfileView {
        ProfileView {
            name: name.to_string(),
            files: vec![
                ("kernel".to_string(), ready),
                ("initrd".to_string(), ready),
                ("ISO".to_string(), ready),
                ("disk".to_string(), false),
            ],
            boot_ready: ready,
            fgo_ready: ready,
            fgo_detail: "images/fgo/arm64_v8a (2 apk)".to_string(),
            cpu_default: "qemu64".to_string(),
        }
    }

    fn checkpoint(name: &str, profile: &str) -> CheckpointInfo {
        CheckpointInfo {
            name: name.to_string(),
            profile: Some(profile.to_string()),
            size_bytes: 1024 * 1024,
            created: Some("2026-12-12 00:00:00 UTC".to_string()),
            recorded_sha: Some("DEADBEEF".to_string()),
            verified: None,
        }
    }

    fn test_app() -> App {
        App::new(
            vec![
                profile("android-x86", true),
                profile("bliss", true),
                profile("bliss16", false),
            ],
            LauncherSettings::default(),
            PathBuf::from("target/test-launcher-settings.json"),
            vec![checkpoint("r4", "bliss")],
            vec!["line one".to_string(), "line two".to_string()],
            PathBuf::from("target/test-android-boot.log"),
        )
    }

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }

    fn press(app: &mut App, code: KeyCode) -> Vec<Effect> {
        app.handle_key(key(code))
    }

    fn buffer_text(buf: &ratatui::buffer::Buffer) -> String {
        let width = buf.area.width as usize;
        buf.content()
            .chunks(width.max(1))
            .map(|row| row.iter().map(|c| c.symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn render(app: &App, width: u16, height: u16) -> String {
        let backend = TestBackend::new(width, height);
        let mut terminal = Terminal::new(backend).unwrap();
        terminal.draw(|frame| app.draw(frame)).unwrap();
        buffer_text(terminal.backend().buffer())
    }

    #[test]
    fn home_lists_profiles_actions_and_status() {
        let app = test_app();
        let text = render(&app, 110, 30);
        for want in [
            "zero-sail play",
            "android-x86",
            "bliss",
            "bliss16",
            "Start VM",
            "Stop VM",
            "Launch FGO",
            "Settings",
            "Checkpoints",
            "Logs",
            "Quit",
            "VM: stopped",
        ] {
            assert!(text.contains(want), "missing {want:?} in:\n{text}");
        }
    }

    #[test]
    fn home_enter_emits_start_vm_effect_for_selected_profile() {
        let mut app = test_app();
        press(&mut app, KeyCode::Down); // select bliss
        press(&mut app, KeyCode::Enter); // profiles -> actions
        let effects = press(&mut app, KeyCode::Enter); // Start VM
        assert_eq!(
            effects,
            vec![Effect::StartVm {
                profile: "bliss".to_string(),
                launch_fgo: false
            }]
        );
    }

    #[test]
    fn home_actions_stop_fgo_and_quit() {
        let mut app = test_app();
        press(&mut app, KeyCode::Tab); // focus actions
        press(&mut app, KeyCode::Down); // Stop VM
        assert_eq!(press(&mut app, KeyCode::Enter), vec![Effect::StopVm]);
        press(&mut app, KeyCode::Down); // Launch FGO
        assert_eq!(press(&mut app, KeyCode::Enter), vec![Effect::LaunchFgo]);
        // Quit (last action, wraps up from FGO index 2 -> 6 is Down x4)
        for _ in 0..4 {
            press(&mut app, KeyCode::Down);
        }
        press(&mut app, KeyCode::Enter);
        assert!(app.should_quit);
    }

    #[test]
    fn quit_hotkey_and_ctrl_c_set_should_quit() {
        let mut app = test_app();
        assert_eq!(press(&mut app, KeyCode::Char('q')), vec![Effect::Quit]);
        assert!(app.should_quit);

        let mut app = test_app();
        let effects = app.handle_key(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL));
        assert_eq!(effects, vec![Effect::Quit]);
        assert!(app.should_quit);
    }

    #[test]
    fn settings_screen_adjusts_and_persists_fields() {
        let mut app = test_app();
        press(&mut app, KeyCode::Down); // bliss
        press(&mut app, KeyCode::Char('g')); // settings
        assert_eq!(app.screen, Screen::Settings);
        assert_eq!(app.settings_profile, "bliss");
        let before = app.settings.for_profile("bliss").memory_mb;
        press(&mut app, KeyCode::Right);
        assert_eq!(app.settings.for_profile("bliss").memory_mb, before + 1024);
        press(&mut app, KeyCode::Down); // SMP
        press(&mut app, KeyCode::Right);
        assert_eq!(app.settings.for_profile("bliss").smp, 5);
        press(&mut app, KeyCode::Down); // memory clamp at min
        for _ in 0..3 {
            press(&mut app, KeyCode::Down);
            press(&mut app, KeyCode::Up);
        }
        assert_eq!(app.settings.for_profile("bliss").smp, 5);
        // Esc saves and returns home.
        assert_eq!(press(&mut app, KeyCode::Esc), vec![Effect::SaveSettings]);
        assert_eq!(app.screen, Screen::Home);
    }

    #[test]
    fn settings_renderer_video_audio_cycle() {
        let mut app = test_app();
        press(&mut app, KeyCode::Down); // bliss (VirGL is Bliss-only)
        press(&mut app, KeyCode::Char('g'));
        // field 3 renderer
        for _ in 0..3 {
            press(&mut app, KeyCode::Down);
        }
        press(&mut app, KeyCode::Right);
        assert_eq!(app.settings.for_profile("bliss").renderer, Renderer::Virgl);
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Right);
        assert_eq!(app.settings.for_profile("bliss").video, VideoMode::Headless);
        for _ in 0..2 {
            press(&mut app, KeyCode::Down);
        }
        press(&mut app, KeyCode::Right);
        assert_eq!(
            app.settings.for_profile("bliss").audio_backend.as_deref(),
            Some(crate::platform::default_audio_backend())
        );
        let text = render(&app, 100, 30);
        assert!(text.contains("virgl"), "{text}");
        assert!(text.contains("headless"), "{text}");
    }

    #[test]
    fn virgl_is_restricted_to_bliss_profiles() {
        let mut app = test_app();
        press(&mut app, KeyCode::Char('g')); // android-x86 (index 0)
        for _ in 0..3 {
            press(&mut app, KeyCode::Down);
        }
        assert!(press(&mut app, KeyCode::Right).is_empty());
        assert_eq!(
            app.settings.for_profile("android-x86").renderer,
            Renderer::Software
        );
        assert!(app.message.contains("Bliss"), "{}", app.message);
        // Hand-edited JSON claiming virgl on android-x86 is normalized.
        app.settings.entry_mut("android-x86").renderer = Renderer::Virgl;
        assert_eq!(
            app.settings.for_profile("android-x86").renderer,
            Renderer::Software
        );
        assert_eq!(
            app.settings.for_profile("bliss").renderer,
            Renderer::Software
        );
    }

    #[test]
    fn settings_cpu_text_edit_commits() {
        let mut app = test_app();
        press(&mut app, KeyCode::Char('g'));
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Down); // CPU field
        press(&mut app, KeyCode::Enter); // start edit
        assert!(app.edit.is_some());
        for c in "max".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.settings.for_profile("android-x86").cpu.as_deref(),
            Some("max")
        );
        // Empty edit clears back to the profile default.
        press(&mut app, KeyCode::Enter);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Backspace);
        press(&mut app, KeyCode::Enter);
        assert_eq!(app.settings.for_profile("android-x86").cpu, None);
    }

    #[test]
    fn profile_settings_default_memory_is_6144() {
        // Pinned: lowered from 8192 on memsample battle evidence (see
        // docs/guests.md). A missing profile entry falls back to this
        // default; the GUI shares this type (build_vm_config), so it
        // inherits the same value.
        assert_eq!(ProfileSettings::default().memory_mb, 6144);
        let settings = LauncherSettings::default();
        assert_eq!(settings.for_profile("bliss").memory_mb, 6144);
        assert_eq!(settings.for_profile("android-x86").memory_mb, 6144);
        assert_eq!(settings.for_profile("bliss16").memory_mb, 6144);
    }

    #[test]
    fn settings_json_round_trips() {
        let dir = PathBuf::from("target").join(format!("tui-scratch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("launcher-settings.json");
        let mut settings = LauncherSettings::default();
        let entry = settings.entry_mut("bliss");
        entry.memory_mb = 12288;
        entry.smp = 6;
        entry.renderer = Renderer::Virgl;
        entry.append_override = Some("console=ttyS0".to_string());
        settings.save(&path).unwrap();
        let loaded = LauncherSettings::load(&path).unwrap();
        assert_eq!(loaded.for_profile("bliss"), settings.for_profile("bliss"));
        // Missing file is an empty set, malformed is an error.
        assert_eq!(
            LauncherSettings::load(&dir.join("absent.json")).unwrap(),
            LauncherSettings::default()
        );
        std::fs::write(&path, "not json").unwrap();
        assert!(LauncherSettings::load(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_settings_virgl_shape_and_override() {
        let prof = guest_profile(&[
            "play".to_string(),
            "--guest".to_string(),
            "bliss".to_string(),
        ]);
        let mut cfg = profile_base_config(&prof, 8192);
        let settings = ProfileSettings {
            renderer: Renderer::Virgl,
            video: VideoMode::Headless,
            memory_mb: 4096,
            smp: 2,
            audio_backend: Some("none".to_string()),
            ..ProfileSettings::default()
        };
        apply_settings(&mut cfg, &settings);
        assert_eq!(cfg.memory_mb, 4096);
        assert_eq!(cfg.smp, 2);
        assert!(cfg.headless);
        assert_eq!(cfg.vga_device.as_deref(), Some("virtio-vga-gl"));
        let append = cfg.append.clone().unwrap();
        assert!(append.contains("HWC=drm_minigbm"), "{append}");
        assert!(!append.contains("nomodeset"), "{append}");
        assert_eq!(cfg.audio_backend.as_deref(), Some("none"));
        // An explicit append override wins over the renderer fragment.
        let settings = ProfileSettings {
            append_override: Some("root=/dev/ram0 custom".to_string()),
            ..settings
        };
        apply_settings(&mut cfg, &settings);
        assert_eq!(cfg.append.as_deref(), Some("root=/dev/ram0 custom"));
    }

    #[test]
    fn apply_settings_maps_machine_vga_audio_tablet_and_ram_guard() {
        let prof = guest_profile(&[
            "play".to_string(),
            "--guest".to_string(),
            "bliss".to_string(),
        ]);
        let mut cfg = profile_base_config(&prof, 8192);
        // Profile base seeds machine/audio_device that `None` keeps.
        assert_eq!(cfg.machine.as_deref(), Some("q35"));
        assert_eq!(cfg.audio_device.as_deref(), Some("intel-hda"));
        assert!(!cfg.usb_tablet);
        assert_eq!(cfg.ram_guard_gb, None);
        let settings = ProfileSettings {
            renderer: Renderer::Virgl,
            machine: Some("pc".to_string()),
            vga_device: Some("virtio-vga".to_string()),
            audio_device: Some("ac97".to_string()),
            usb_tablet: true,
            ram_guard_gb: Some(0),
            ..ProfileSettings::default()
        };
        apply_settings(&mut cfg, &settings);
        assert_eq!(cfg.machine.as_deref(), Some("pc"));
        // Explicit VGA wins over the VirGL-derived device, but the
        // renderer still owns the append fragment.
        assert_eq!(cfg.vga_device.as_deref(), Some("virtio-vga"));
        assert!(cfg.append.clone().unwrap().contains("HWC=drm_minigbm"));
        assert_eq!(cfg.audio_device.as_deref(), Some("ac97"));
        assert!(cfg.usb_tablet);
        // `Some(0)` is meaningful and distinct from warn-only `None`.
        assert_eq!(cfg.ram_guard_gb, Some(0));
        // `none` clears the sound device (CLI parity); blanks and
        // `None` keep the profile base / renderer-derived defaults.
        let settings = ProfileSettings {
            renderer: Renderer::Virgl,
            machine: Some("  ".to_string()),
            vga_device: Some("".to_string()),
            audio_device: Some("none".to_string()),
            ..ProfileSettings::default()
        };
        apply_settings(&mut cfg, &settings);
        assert_eq!(cfg.machine.as_deref(), Some("pc")); // blank ignored
        assert_eq!(cfg.vga_device.as_deref(), Some("virtio-vga-gl")); // VirGL default
        assert_eq!(cfg.audio_device, None);
        assert!(!cfg.usb_tablet);
        assert_eq!(cfg.ram_guard_gb, None);
    }

    #[test]
    fn old_json_without_new_fields_loads_with_defaults() {
        // Pre-plumbing launcher-settings.json shape (no machine /
        // vga_device / audio_device / usb_tablet / ram_guard_gb).
        let json = r#"{"version":1,"profiles":{"bliss":{
            "memory_mb":12288,"smp":6,"accel":null,"cpu":"max",
            "renderer":"virgl","video":"window",
            "append_override":null,"audio_backend":"none"}}}"#;
        let loaded: LauncherSettings = serde_json::from_str(json).unwrap();
        let s = loaded.for_profile("bliss");
        assert_eq!(s.memory_mb, 12288);
        assert_eq!(s.cpu.as_deref(), Some("max"));
        assert_eq!(s.machine, None);
        assert_eq!(s.vga_device, None);
        assert_eq!(s.audio_device, None);
        assert!(!s.usb_tablet);
        assert_eq!(s.ram_guard_gb, None);
        // And applying those defaults leaves the profile base intact.
        let prof = guest_profile(&[
            "play".to_string(),
            "--guest".to_string(),
            "bliss".to_string(),
        ]);
        let mut cfg = profile_base_config(&prof, s.memory_mb);
        apply_settings(&mut cfg, &s);
        assert_eq!(cfg.machine.as_deref(), Some("q35"));
        assert_eq!(cfg.audio_device.as_deref(), Some("intel-hda"));
        assert_eq!(cfg.ram_guard_gb, None);
    }

    #[test]
    fn ram_guard_adjust_crosses_warn_only_boundary() {
        assert_eq!(adjust_ram_guard(None, 1), Some(4));
        assert_eq!(adjust_ram_guard(None, -1), None);
        assert_eq!(adjust_ram_guard(Some(4), 1), Some(5));
        assert_eq!(adjust_ram_guard(Some(1), -1), Some(0));
        assert_eq!(adjust_ram_guard(Some(0), -1), None);
        assert_eq!(adjust_ram_guard(Some(64), 1), Some(64));
        assert_eq!(
            cycle_setting_option(None, &["q35", "pc"], "q35", 1),
            Some("pc".to_string())
        );
        assert_eq!(
            cycle_setting_option(Some("pc"), &["q35", "pc"], "q35", 1),
            None
        );
        assert_eq!(
            cycle_setting_option(Some("custom"), &["", "ac97", "none"], "", 1),
            Some("ac97".to_string())
        );
    }

    #[test]
    fn settings_new_fields_cycle_edit_and_toggle() {
        let mut app = test_app();
        press(&mut app, KeyCode::Down); // bliss
        press(&mut app, KeyCode::Char('g'));
        for _ in 0..7 {
            press(&mut app, KeyCode::Down); // Machine (field 7)
        }
        assert_eq!(app.settings_field, 7);
        press(&mut app, KeyCode::Right);
        assert_eq!(
            app.settings.for_profile("bliss").machine.as_deref(),
            Some("pc")
        );
        press(&mut app, KeyCode::Right); // wraps to the q35 sentinel
        assert_eq!(app.settings.for_profile("bliss").machine, None);
        press(&mut app, KeyCode::Enter); // text edit
        for c in "microvm".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        press(&mut app, KeyCode::Enter);
        assert_eq!(
            app.settings.for_profile("bliss").machine.as_deref(),
            Some("microvm")
        );
        press(&mut app, KeyCode::Down); // VGA device
        press(&mut app, KeyCode::Right);
        assert_eq!(
            app.settings.for_profile("bliss").vga_device.as_deref(),
            Some("virtio-vga-gl")
        );
        press(&mut app, KeyCode::Down); // Audio device
        press(&mut app, KeyCode::Right);
        assert_eq!(
            app.settings.for_profile("bliss").audio_device.as_deref(),
            Some("ac97")
        );
        press(&mut app, KeyCode::Right);
        assert_eq!(
            app.settings.for_profile("bliss").audio_device.as_deref(),
            Some("none")
        );
        press(&mut app, KeyCode::Down); // USB tablet
        press(&mut app, KeyCode::Right);
        assert!(app.settings.for_profile("bliss").usb_tablet);
        press(&mut app, KeyCode::Enter); // Enter toggles non-text fields
        assert!(!app.settings.for_profile("bliss").usb_tablet);
        press(&mut app, KeyCode::Down); // RAM guard
        press(&mut app, KeyCode::Right);
        assert_eq!(app.settings.for_profile("bliss").ram_guard_gb, Some(4));
        press(&mut app, KeyCode::Right);
        assert_eq!(app.settings.for_profile("bliss").ram_guard_gb, Some(5));
        for _ in 0..5 {
            press(&mut app, KeyCode::Left);
        }
        assert_eq!(app.settings.for_profile("bliss").ram_guard_gb, Some(0));
        press(&mut app, KeyCode::Left); // back to warn-only
        assert_eq!(app.settings.for_profile("bliss").ram_guard_gb, None);
        press(&mut app, KeyCode::Down); // wraps to Memory
        assert_eq!(app.settings_field, 0);
        let text = render(&app, 100, 30);
        assert!(text.contains("RAM guard"), "{text}");
        assert!(text.contains("warn-only"), "{text}");
    }

    #[test]
    fn checkpoints_screen_restore_and_delete_confirm_flow() {
        let mut app = test_app();
        press(&mut app, KeyCode::Char('c'));
        assert_eq!(app.screen, Screen::Checkpoints);
        let text = render(&app, 110, 30);
        assert!(text.contains("r4"), "{text}");
        assert!(text.contains("bliss"), "{text}");
        // Restore prompts, y emits the effect.
        press(&mut app, KeyCode::Char('r'));
        assert!(app.confirm.is_some());
        let effects = press(&mut app, KeyCode::Char('y'));
        assert_eq!(
            effects,
            vec![Effect::RestoreCheckpoint {
                profile: "bliss".to_string(),
                name: "r4".to_string()
            }]
        );
        // Delete prompts, n cancels.
        press(&mut app, KeyCode::Char('d'));
        press(&mut app, KeyCode::Char('n'));
        assert!(app.confirm.is_none());
        // Save prompt validates the name but stays open for correction.
        press(&mut app, KeyCode::Char('s'));
        assert!(app.prompt.is_some());
        press(&mut app, KeyCode::Enter); // empty name -> invalid
        assert!(app.prompt.is_some());
        assert!(app.message.contains("invalid checkpoint name"));
        // Corrected name emits SaveCheckpoint.
        for c in "post-download".chars() {
            press(&mut app, KeyCode::Char(c));
        }
        let effects = press(&mut app, KeyCode::Enter);
        assert_eq!(
            effects,
            vec![Effect::SaveCheckpoint {
                profile: "android-x86".to_string(),
                name: "post-download".to_string()
            }]
        );
    }

    #[test]
    fn checkpoints_verify_toggle_requests_verified_refresh() {
        let mut app = test_app();
        press(&mut app, KeyCode::Char('c'));
        assert_eq!(
            press(&mut app, KeyCode::Char('v')),
            vec![Effect::RefreshCheckpoints { verify: true }]
        );
        assert_eq!(
            press(&mut app, KeyCode::Char('v')),
            vec![Effect::RefreshCheckpoints { verify: false }]
        );
    }

    #[test]
    fn logs_screen_scrolls_and_toggles_follow() {
        let mut app = test_app();
        app.set_log_text("l1\nl2\nl3\nl4\nl5");
        press(&mut app, KeyCode::Char('l'));
        assert_eq!(app.screen, Screen::Logs);
        let text = render(&app, 100, 20);
        assert!(text.contains("l5"), "{text}");
        assert!(text.contains("follow"), "{text}");
        press(&mut app, KeyCode::Up);
        assert_eq!(app.log_scroll, 1);
        assert!(!app.log_follow);
        let text = render(&app, 100, 20);
        assert!(text.contains("paused"), "{text}");
        press(&mut app, KeyCode::Char('G'));
        assert_eq!(app.log_scroll, 0);
        assert!(app.log_follow);
        press(&mut app, KeyCode::Char('g'));
        assert!(!app.log_follow);
        let text = render(&app, 100, 20);
        assert!(text.contains("l1"), "{text}");
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::Home);
    }

    #[test]
    fn vm_start_failure_returns_to_stopped() {
        let mut app = test_app();
        let (tx, rx) = mpsc::channel();
        app.vm_rx = Some(rx);
        app.vm = VmState::Starting {
            profile: "bliss".to_string(),
            started: Instant::now(),
        };
        tx.send(VmEvent::StartFailed("qemu missing".to_string()))
            .unwrap();
        let effects = app.poll_async(Instant::now());
        assert!(effects.is_empty());
        assert!(matches!(app.vm, VmState::Stopped));
        assert!(app.message.contains("qemu missing"), "{}", app.message);
    }

    #[test]
    fn deferred_fgo_launch_fires_once_running() {
        let now = Instant::now();
        let due = Some(now - Duration::from_secs(1));
        // Not running yet: no launch, the deadline stays pending.
        assert_eq!(due_fgo_launch(false, false, due, now), None);
        // Running and due: launch exactly once.
        assert_eq!(
            due_fgo_launch(true, false, due, now),
            Some(Effect::LaunchFgo)
        );
        // A busy job keeps the deadline pending instead of dropping it.
        assert_eq!(due_fgo_launch(true, true, due, now), None);
        // Running but not settled yet, or nothing queued: no launch.
        assert_eq!(
            due_fgo_launch(true, false, Some(now + Duration::from_secs(5)), now),
            None
        );
        assert_eq!(due_fgo_launch(true, false, None, now), None);
        // The app-level tick keeps the pending deadline while stopped.
        let mut app = test_app();
        app.fgo_due = due;
        assert!(app.poll_async(now).is_empty());
        assert!(app.fgo_due.is_some());
    }

    #[test]
    fn start_is_blocked_while_checkpoint_job_runs() {
        let mut app = test_app();
        app.busy = Some("restore checkpoint r4".to_string());
        assert!(press(&mut app, KeyCode::Char('s')).is_empty());
        assert!(matches!(app.vm, VmState::Stopped));
        assert!(app.message.contains("busy"), "{}", app.message);
    }

    #[test]
    fn exit_during_start_waits_for_worker_verdict() {
        let mut app = test_app();
        let (tx, rx) = mpsc::channel();
        app.vm_rx = Some(rx);
        app.vm = VmState::Starting {
            profile: "bliss".to_string(),
            started: Instant::now(),
        };
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let _ = tx.send(VmEvent::StartFailed("boom".to_string()));
        });
        // Blocks until the worker's verdict arrives, then leaves stopped.
        app.shutdown_on_exit();
        assert!(matches!(app.vm, VmState::Stopped));
    }

    #[test]
    fn exit_during_checkpoint_job_waits_for_completion() {
        let mut app = test_app();
        let (tx, rx) = mpsc::channel();
        app.job_rx = Some(rx);
        app.busy = Some("restore checkpoint r4".to_string());
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            let _ = tx.send(JobEvent::Done {
                label: "restore checkpoint r4".to_string(),
                result: Ok("done".to_string()),
                refresh_checkpoints: false,
            });
        });
        app.shutdown_on_exit();
        assert!(app.busy.is_none());
        assert!(app.message.contains("done"), "{}", app.message);
    }

    #[test]
    fn job_completion_refresh_keeps_verify_toggle() {
        let mut app = test_app();
        app.verify_checkpoints = true;
        let (tx, rx) = mpsc::channel();
        app.job_rx = Some(rx);
        app.busy = Some("save checkpoint x".to_string());
        tx.send(JobEvent::Done {
            label: "save checkpoint x".to_string(),
            result: Ok("saved".to_string()),
            refresh_checkpoints: true,
        })
        .unwrap();
        assert_eq!(
            app.poll_async(Instant::now()),
            vec![Effect::RefreshCheckpoints { verify: true }]
        );
    }

    #[test]
    fn hand_edited_settings_are_clamped() {
        let mut settings = LauncherSettings::default();
        {
            let entry = settings.entry_mut("bliss");
            entry.memory_mb = 0;
            entry.smp = 0;
        }
        let s = settings.for_profile("bliss");
        assert_eq!(s.memory_mb, 1024);
        assert_eq!(s.smp, 1);
        {
            let entry = settings.entry_mut("bliss");
            entry.memory_mb = u32::MAX;
            entry.smp = 999;
        }
        let s = settings.for_profile("bliss");
        assert_eq!(s.memory_mb, 65536);
        assert_eq!(s.smp, 32);
        settings.entry_mut("bliss").ram_guard_gb = Some(999);
        assert_eq!(settings.for_profile("bliss").ram_guard_gb, Some(64));
        settings.entry_mut("bliss").ram_guard_gb = Some(0);
        assert_eq!(settings.for_profile("bliss").ram_guard_gb, Some(0));
    }

    #[test]
    fn empty_profiles_do_not_panic() {
        let mut app = App::new(
            Vec::new(),
            LauncherSettings::default(),
            PathBuf::from("target/test-empty.json"),
            Vec::new(),
            Vec::new(),
            PathBuf::from("target/test-empty.log"),
        );
        press(&mut app, KeyCode::Down);
        press(&mut app, KeyCode::Char('g'));
        let _ = render(&app, 100, 30);
        app.shutdown_on_exit();
    }

    #[test]
    fn resize_and_tiny_terminals_do_not_panic() {
        let mut app = test_app();
        for (w, h) in [(120, 40), (60, 18), (40, 10), (24, 8), (10, 4)] {
            let _ = render(&app, w, h);
        }
        press(&mut app, KeyCode::Char('g'));
        for (w, h) in [(90, 30), (30, 8)] {
            let _ = render(&app, w, h);
        }
    }

    #[test]
    fn escape_from_settings_and_checkpoints_returns_home() {
        let mut app = test_app();
        press(&mut app, KeyCode::Char('g'));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::Home);
        press(&mut app, KeyCode::Char('c'));
        press(&mut app, KeyCode::Esc);
        assert_eq!(app.screen, Screen::Home);
    }
}
