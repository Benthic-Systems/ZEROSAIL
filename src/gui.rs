//! Graphical launcher (`zero-sail gui`): an additive egui/eframe front
//! end over the same settings model and launch path as the `play` TUI.
//!
//! Nothing here builds a QEMU command line of its own: Start runs
//! `supervisor::AndroidSession::spawn` on a worker thread, Stop runs
//! `AndroidSession::shutdown` (the existing graceful ladder), and the
//! per-profile settings are the TUI's `LauncherSettings` JSON layered
//! onto `profile_base_config` by `tui::apply_settings`. The GUI and the
//! TUI share `images/launcher-settings.json`; the TUI is untouched.
//!
//! The UI state is deliberately test-friendly: the VM lifecycle is a
//! small state enum, the Start/Stop enablement is the pure
//! `vm_controls` mapping, and `build_vm_config` is the pure settings ->
//! `QemuConfig` step. Unit tests cover those without starting QEMU or
//! opening a window.

use std::io::{Read, Seek, SeekFrom};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::supervisor::{self, AndroidSession, QemuConfig};
use crate::tui::{
    apply_settings, profile_views, LauncherSettings, ProfileSettings, ProfileView, Renderer,
    VideoMode, DEFAULT_CONFIG_PATH, PROFILE_DEFAULT_AUDIO_DEVICE, PROFILE_DEFAULT_MACHINE,
    SERIAL_LOG_PATH,
};
use crate::update::{self, CheckReport, GitHubReleases, UpdateResult, DEFAULT_REPO};
use crate::{guest_profile, platform, profile_base_config};

/// QEMU's own stdout/stderr while the GUI owns no terminal: captured to
/// a log file instead of the console (the TUI's `target/qemu-play.log`
/// equivalent for the GUI).
const QEMU_STDIO_LOG: &str = "target/qemu-gui.log";

/// How much of the serial log is read each poll; the pane only shows the
/// tail and the file grows for the whole run.
const SERIAL_LOG_TAIL_BYTES: u64 = 256 * 1024;

/// Maximum log lines kept in the pane.
const MAX_LOG_LINES: usize = 500;

/// Log/VM-event poll interval.
const POLL_INTERVAL: Duration = Duration::from_millis(500);

const GUI_USAGE: &str = "\
zero-sail gui — graphical launcher (egui)

USAGE:
  zero-sail gui [--guest NAME] [--config PATH]

Opens a window: pick a guest profile (android-x86, bliss, bliss16),
edit its QEMU settings (accelerator, audio backend/device, vCPUs,
RAM and RAM guard, CPU model, machine, kernel append override,
VGA device, USB tablet, window/headless, VirGL), start/stop
the VM, and watch the serial log.
Shares images/launcher-settings.json with `zero-sail play`.

  --guest NAME   initial profile selection (default android-x86)
  --config PATH  settings JSON (default images/launcher-settings.json)
";

// ---------------------------------------------------------------------
// Pure state / action mapping (unit-tested without a window or QEMU)
// ---------------------------------------------------------------------

/// The VM lifecycle as the GUI sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VmStatus {
    Stopped,
    Starting,
    Running,
    Stopping,
}

impl VmStatus {
    fn label(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::Starting => "starting",
            Self::Running => "running",
            Self::Stopping => "stopping",
        }
    }
}

/// Which buttons are enabled for a lifecycle state and profile readiness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VmControls {
    pub(crate) start: bool,
    pub(crate) stop: bool,
}

/// Start only from `Stopped` with the guest images present; Stop only
/// while the session is actually running (a start/stop in flight has its
/// own worker and is not cancellable from the UI).
pub(crate) fn vm_controls(status: VmStatus, files_ready: bool) -> VmControls {
    VmControls {
        start: status == VmStatus::Stopped && files_ready,
        stop: status == VmStatus::Running,
    }
}

/// The profile's direct-boot media that must exist before a start.
pub(crate) fn missing_profile_files(profile: &str) -> Vec<String> {
    let prof = guest_profile(&[
        "gui".to_string(),
        "--guest".to_string(),
        profile.to_string(),
    ]);
    [
        ("kernel", prof.kernel),
        ("initrd", prof.initrd),
        ("ISO", prof.cdrom),
    ]
    .into_iter()
    .filter(|(_, path)| !path.exists())
    .map(|(label, path)| format!("{label} ({})", path.display()))
    .collect()
}

/// Pure settings -> launch config step shared by the real Start and the
/// tests: the profile launch shape, the persisted per-profile overrides,
/// and the GUI's stdio capture.
pub(crate) fn build_vm_config(profile: &str, settings: &ProfileSettings) -> QemuConfig {
    let prof = guest_profile(&[
        "gui".to_string(),
        "--guest".to_string(),
        profile.to_string(),
    ]);
    let mut cfg = profile_base_config(&prof, settings.memory_mb);
    apply_settings(&mut cfg, settings);
    cfg.quiet_stdio = true;
    cfg.stdio_log = Some(PathBuf::from(QEMU_STDIO_LOG));
    cfg
}

/// The combo selection for a sentinel-backed stored option: `""`
/// (the default sentinel, like the accel/audio combos) when unset
/// or already equal to `sentinel_default`, else the stored value.
/// An empty `sentinel_default` (VGA device) means "the
/// renderer-derived default".
pub(crate) fn sentinel_combo_value(value: Option<&str>, sentinel_default: &str) -> String {
    match value {
        Some(v) if !v.trim().is_empty() && v != sentinel_default => v.to_string(),
        _ => String::new(),
    }
}

/// Preset values offered by a sentinel combo, in the TUI cycle's
/// terms: the `""` sentinel first, then the presets that differ
/// from `sentinel_default` (so a default-valued preset is not
/// listed twice), then any custom stored value (set via a free-text
/// edit) so it round-trips.
pub(crate) fn sentinel_preset_values(
    presets: &[&str],
    sentinel_default: &str,
    value: Option<&str>,
) -> Vec<String> {
    let mut values = vec![String::new()];
    for preset in presets {
        if *preset != sentinel_default {
            values.push(preset.to_string());
        }
    }
    let current = sentinel_combo_value(value, sentinel_default);
    if !current.is_empty() && !values.contains(&current) {
        values.push(current);
    }
    values
}

/// Stored value for a combo pick: the sentinel (or an explicit pick
/// of `sentinel_default` itself) canonicalizes to `None`, exactly
/// like the TUI's cycle step back to the default.
pub(crate) fn sentinel_from_combo(value: &str, sentinel_default: &str) -> Option<String> {
    if value.is_empty() || value == sentinel_default {
        None
    } else {
        Some(value.to_string())
    }
}

/// The CPU combo's selection for a stored `cpu`: `""` (the
/// profile-default sentinel, like the accel/audio combos) when unset
/// or already equal to the profile default, else the stored model.
pub(crate) fn cpu_combo_value(cpu: Option<&str>, cpu_default: &str) -> String {
    sentinel_combo_value(cpu, cpu_default)
}

/// Preset values offered by the CPU combo, in the TUI cycle's terms:
/// the `""` sentinel (profile default) first, then the `qemu64`/`max`
/// presets that differ from the profile default (so a bare-`qemu64`
/// profile does not list `qemu64` twice), then any custom stored
/// model (set via the TUI's free-text edit) so it round-trips.
pub(crate) fn cpu_preset_values(cpu_default: &str, cpu: Option<&str>) -> Vec<String> {
    sentinel_preset_values(&["qemu64", "max"], cpu_default, cpu)
}

/// Stored `cpu` for a combo pick: the sentinel (or an explicit pick of
/// the profile default itself) canonicalizes to `None`, exactly like
/// the TUI's cycle step back to the profile default.
pub(crate) fn cpu_from_combo(value: &str, cpu_default: &str) -> Option<String> {
    sentinel_from_combo(value, cpu_default)
}

/// Muted status label for the RAM-guard row: `None` is the
/// supervisor's warn-only default (4 GiB margin, warn but proceed).
pub(crate) fn ram_guard_label(guard: Option<u64>) -> String {
    match guard {
        Some(guard) => format!("strict (+{guard} GiB)"),
        None => "warn-only (4 GiB margin)".to_string(),
    }
}

/// While a text field is being edited, keep its draft verbatim (an
/// empty draft means unset): the settings are re-read from the stored
/// value every frame, so trimming here would swallow the trailing
/// space typed just before the next kernel-append word.
pub(crate) fn draft_to_option(draft: &str) -> Option<String> {
    if draft.is_empty() {
        None
    } else {
        Some(draft.to_string())
    }
}

/// On commit (focus loss; Enter loses focus in a single-line edit,
/// mirroring the TUI's Enter-to-commit text edits) trim the draft:
/// whitespace-only means unset, internal spacing is preserved.
pub(crate) fn committed_option(draft: &str) -> Option<String> {
    let trimmed = draft.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

/// Last `max_lines` lines of a text (empty input -> empty vector).
pub(crate) fn tail_lines(text: &str, max_lines: usize) -> Vec<String> {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].iter().map(|line| line.to_string()).collect()
}

/// `HH:MM:SS` uptime label.
pub(crate) fn fmt_uptime(elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    format!(
        "{:02}:{:02}:{:02}",
        secs / 3600,
        (secs % 3600) / 60,
        secs % 60
    )
}

// ---------------------------------------------------------------------
// Live VM state / async events
// ---------------------------------------------------------------------

/// One live VM lifecycle slot. `Running` owns the supervisor session so
/// stop and exit cleanup reuse the same child/ladder.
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
    fn status(&self) -> VmStatus {
        match self {
            Self::Stopped => VmStatus::Stopped,
            Self::Starting { .. } => VmStatus::Starting,
            Self::Running { .. } => VmStatus::Running,
            Self::Stopping { .. } => VmStatus::Stopping,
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

/// Worker-thread verdicts reported back to the UI.
enum VmEvent {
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

// ---------------------------------------------------------------------
// Update notice (background check, non-blocking)
// ---------------------------------------------------------------------

/// What the status-bar update banner knows right now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum UpdateUi {
    Idle,
    Checking,
    Available {
        current: update::Version,
        latest: update::Version,
    },
    Updating,
    Updated(String),
    Failed(String),
}

enum UpdateEvent {
    Checked(Result<CheckReport, String>),
    Updated(Result<UpdateResult, String>),
}

/// Banner text for an update state (`None` = show nothing).
pub(crate) fn update_banner_text(state: &UpdateUi) -> Option<String> {
    match state {
        UpdateUi::Idle => None,
        UpdateUi::Checking => Some("Checking for updates...".to_string()),
        UpdateUi::Available { current, latest } => {
            Some(format!("Update available: v{current} -> v{latest}"))
        }
        UpdateUi::Updating => Some("Updating zero-sail...".to_string()),
        UpdateUi::Updated(v) => Some(format!("Updated to v{v} - restart zero-sail")),
        UpdateUi::Failed(e) => Some(format!("Update failed: {e}")),
    }
}

// ---------------------------------------------------------------------
// App state
// ---------------------------------------------------------------------

pub(crate) struct GuiApp {
    profiles: Vec<ProfileView>,
    selected: usize,
    settings: LauncherSettings,
    settings_path: PathBuf,
    dirty: bool,
    vm: VmState,
    vm_rx: Option<Receiver<VmEvent>>,
    update: UpdateUi,
    update_rx: Option<Receiver<UpdateEvent>>,
    log_path: PathBuf,
    log: Vec<String>,
    /// Auto-scroll the log console to the newest line.
    follow: bool,
    /// Serial-file length at the last Clear: older lines stay hidden
    /// even though the file itself keeps growing.
    cleared_at: Option<u64>,
    last_log_poll: Instant,
    message: String,
}

impl GuiApp {
    pub(crate) fn new(
        profiles: Vec<ProfileView>,
        settings: LauncherSettings,
        settings_path: PathBuf,
        log_path: PathBuf,
    ) -> Self {
        let log = tail_lines(
            &supervisor::read_text_tail(&log_path, SERIAL_LOG_TAIL_BYTES),
            MAX_LOG_LINES,
        );
        Self {
            profiles,
            selected: 0,
            settings,
            settings_path,
            dirty: false,
            vm: VmState::Stopped,
            vm_rx: None,
            update: UpdateUi::Idle,
            update_rx: None,
            log_path,
            log,
            follow: true,
            cleared_at: None,
            last_log_poll: Instant::now(),
            message: String::new(),
        }
    }

    fn selected_profile(&self) -> &ProfileView {
        self.profiles
            .get(self.selected)
            .or_else(|| self.profiles.first())
            .expect("the launcher always has the three guest profiles")
    }

    fn select_profile(&mut self, name: &str) {
        if let Some(i) = self.profiles.iter().position(|p| p.name == name) {
            self.selected = i;
        }
    }

    fn save_settings(&mut self) {
        match self.settings.save(&self.settings_path) {
            Ok(()) => {
                self.dirty = false;
                self.message = format!("settings saved to {}", self.settings_path.display());
            }
            Err(e) => self.message = format!("settings save failed: {e}"),
        }
    }

    fn start_vm(&mut self) {
        if self.vm.status() != VmStatus::Stopped {
            self.message = format!("VM is already {}", self.vm.status().label());
            return;
        }
        let profile = self.selected_profile().name.clone();
        let missing = missing_profile_files(&profile);
        if !missing.is_empty() {
            self.message = format!(
                "{profile}: missing {} - run `zero-sail setup` first",
                missing.join(", ")
            );
            return;
        }
        // Persist the edited settings before they take effect, so the
        // next start (GUI or TUI) sees the same values.
        if self.dirty {
            self.save_settings();
        }
        let settings = self.settings.for_profile(&profile);
        let cfg = build_vm_config(&profile, &settings);
        let _ = std::fs::remove_file(QEMU_STDIO_LOG);
        let (tx, rx) = mpsc::channel();
        self.vm_rx = Some(rx);
        self.vm = VmState::Starting {
            profile: profile.clone(),
            started: Instant::now(),
        };
        self.message = format!(
            "starting {profile} ({} MiB, {} vCPU, {}, accel {})...",
            cfg.memory_mb,
            cfg.smp,
            if cfg.headless { "headless" } else { "window" },
            cfg.accel
        );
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

    fn stop_vm(&mut self) {
        let old = std::mem::replace(&mut self.vm, VmState::Stopped);
        match old {
            VmState::Running {
                profile,
                mut session,
                ..
            } => {
                let (tx, rx) = mpsc::channel();
                self.vm_rx = Some(rx);
                self.message = format!("stopping {profile} (graceful shutdown, then kill)...");
                self.vm = VmState::Stopping {
                    profile: profile.clone(),
                };
                std::thread::spawn(move || {
                    let status = session.shutdown();
                    let _ = tx.send(VmEvent::Stopped { profile, status });
                });
            }
            other => {
                self.vm = other;
                self.message = "no running VM to stop".to_string();
            }
        }
    }

    /// Kick off a release check on a worker thread (never blocks the UI).
    fn start_update_check(&mut self) {
        if matches!(self.update, UpdateUi::Checking | UpdateUi::Updating) {
            return;
        }
        self.update = UpdateUi::Checking;
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        std::thread::spawn(move || {
            let result = GitHubReleases::new(DEFAULT_REPO).and_then(|source| {
                update::check_for_update(&source, &update::current_version(), true)
            });
            let _ = tx.send(UpdateEvent::Checked(result));
        });
    }

    /// Run the download/verify/swap flow on a worker thread. The banner
    /// then asks for a restart (the running image is the old exe).
    fn start_update(&mut self) {
        if !matches!(self.update, UpdateUi::Available { .. }) {
            return;
        }
        self.update = UpdateUi::Updating;
        let (tx, rx) = mpsc::channel();
        self.update_rx = Some(rx);
        std::thread::spawn(move || {
            let result = (|| {
                let source = GitHubReleases::new(DEFAULT_REPO)?;
                update::perform_update(
                    &source,
                    &update::current_version(),
                    true,
                    &update::current_exe()?,
                )
            })();
            let _ = tx.send(UpdateEvent::Updated(result));
        });
    }

    /// Drain worker verdicts and refresh the log tail (called every
    /// frame; the log read is throttled to `POLL_INTERVAL`).
    fn poll(&mut self, now: Instant) {
        let mut events = Vec::new();
        let mut disconnected = false;
        if let Some(rx) = &self.vm_rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        disconnected = true;
                        break;
                    }
                }
            }
        }
        if disconnected {
            self.vm_rx = None;
        }
        for event in events {
            match event {
                VmEvent::Started { profile, session } => {
                    self.vm = VmState::Running {
                        profile: profile.clone(),
                        session,
                        started: Instant::now(),
                    };
                    self.message = format!("{profile} running (adb 127.0.0.1:5555)");
                }
                VmEvent::StartFailed(e) => {
                    self.vm = VmState::Stopped;
                    self.message = format!("start failed: {e}");
                }
                VmEvent::Stopped { profile, status } => {
                    self.vm = VmState::Stopped;
                    self.message = match status {
                        Some(status) => format!("{profile} stopped ({status})"),
                        None => format!("{profile} stopped (exit status unknown)"),
                    };
                }
            }
        }
        let mut update_events = Vec::new();
        let mut update_disconnected = false;
        if let Some(rx) = &self.update_rx {
            loop {
                match rx.try_recv() {
                    Ok(event) => update_events.push(event),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        update_disconnected = true;
                        break;
                    }
                }
            }
        }
        if update_disconnected || !update_events.is_empty() {
            self.update_rx = None;
        }
        for event in update_events {
            match event {
                UpdateEvent::Checked(Ok(report)) => {
                    self.update = if report.update_available {
                        UpdateUi::Available {
                            current: report.current,
                            latest: report.latest,
                        }
                    } else {
                        UpdateUi::Idle
                    };
                }
                UpdateEvent::Checked(Err(e)) => self.update = UpdateUi::Failed(e),
                UpdateEvent::Updated(Ok(UpdateResult::Updated { to, .. })) => {
                    self.update = UpdateUi::Updated(to.to_string());
                }
                UpdateEvent::Updated(Ok(UpdateResult::UpToDate { latest, .. })) => {
                    self.update = UpdateUi::Failed(format!("already up to date (v{latest})"));
                }
                UpdateEvent::Updated(Err(e)) => self.update = UpdateUi::Failed(e),
            }
        }
        if now.duration_since(self.last_log_poll) >= POLL_INTERVAL {
            self.last_log_poll = now;
            let text = self.read_log_text();
            if !text.is_empty() {
                self.log = tail_lines(&text, MAX_LOG_LINES);
            }
        }
    }

    /// Serial-log tail to display: normally the last
    /// `SERIAL_LOG_TAIL_BYTES`, but after Clear only what has been
    /// appended since (the file is not truncated - QEMU keeps it open).
    fn read_log_text(&mut self) -> String {
        let Some(cleared) = self.cleared_at else {
            return supervisor::read_text_tail(&self.log_path, SERIAL_LOG_TAIL_BYTES);
        };
        let Ok(mut file) = std::fs::File::open(&self.log_path) else {
            return String::new();
        };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if len < cleared {
            // The file was truncated/rotated (a new run): show it whole.
            self.cleared_at = None;
            return supervisor::read_text_tail(&self.log_path, SERIAL_LOG_TAIL_BYTES);
        }
        if len == cleared {
            return String::new();
        }
        let start = cleared.max(len.saturating_sub(SERIAL_LOG_TAIL_BYTES));
        if file.seek(SeekFrom::Start(start)).is_err() {
            return String::new();
        }
        let mut bytes = Vec::new();
        if file.read_to_end(&mut bytes).is_err() {
            return String::new();
        }
        let mut text = String::from_utf8_lossy(&bytes).into_owned();
        if start > cleared {
            // The tail window starts mid-line: drop the partial first line.
            if let Some(nl) = text.find('\n') {
                text.drain(..=nl);
            } else {
                text.clear();
            }
        }
        text
    }

    /// Hide everything written so far; new serial output still appears.
    fn clear_log(&mut self) {
        self.log.clear();
        self.cleared_at = std::fs::metadata(&self.log_path).ok().map(|m| m.len());
    }
}

impl Drop for GuiApp {
    /// Never leave QEMU running when the window closes: the same
    /// blocking cleanup the TUI performs on exit (a start/stop worker is
    /// waited for first, then a successful session is shut down).
    fn drop(&mut self) {
        match std::mem::replace(&mut self.vm, VmState::Stopped) {
            VmState::Running { mut session, .. } => {
                let _ = session.shutdown();
            }
            VmState::Starting { .. } => {
                if let Some(rx) = self.vm_rx.take() {
                    if let Ok(VmEvent::Started { mut session, .. }) = rx.recv() {
                        let _ = session.shutdown();
                    }
                }
            }
            VmState::Stopping { .. } => {
                if let Some(rx) = self.vm_rx.take() {
                    let _ = rx.recv();
                }
            }
            VmState::Stopped => {}
        }
    }
}

// ---------------------------------------------------------------------
// Theme
// ---------------------------------------------------------------------

/// One dark palette for the whole window: neutral slate surfaces, a
/// single cool accent, and the VM state colors.
mod palette {
    use eframe::egui::Color32;

    pub const BG: Color32 = Color32::from_rgb(16, 18, 22);
    pub const PANEL: Color32 = Color32::from_rgb(21, 24, 29);
    pub const CARD: Color32 = Color32::from_rgb(28, 32, 39);
    pub const CARD_HOVER: Color32 = Color32::from_rgb(35, 40, 49);
    pub const CONSOLE: Color32 = Color32::from_rgb(11, 13, 16);
    pub const STROKE: Color32 = Color32::from_rgb(45, 51, 61);
    pub const TEXT: Color32 = Color32::from_rgb(226, 232, 240);
    pub const MUTED: Color32 = Color32::from_rgb(139, 150, 165);
    pub const LOG_TEXT: Color32 = Color32::from_rgb(170, 181, 194);
    pub const ACCENT: Color32 = Color32::from_rgb(94, 197, 214);
    pub const ON_ACCENT: Color32 = Color32::from_rgb(9, 28, 32);
    pub const GREEN: Color32 = Color32::from_rgb(74, 222, 128);
    pub const AMBER: Color32 = Color32::from_rgb(250, 204, 21);
    pub const RED: Color32 = Color32::from_rgb(248, 113, 113);
}

const DISPLAY_FONT: &str = "chakra";

fn display_family() -> egui::FontFamily {
    egui::FontFamily::Name(DISPLAY_FONT.into())
}

/// Brand fonts: Chakra Petch SemiBold for titles, IBM Plex Sans for body
/// text and IBM Plex Mono for telemetry and the serial log. egui's bundled
/// fonts stay behind each family as glyph fallbacks. All three are SIL OFL
/// 1.1; the license texts live next to the files in `assets/fonts/`.
fn brand_font_definitions() -> egui::FontDefinitions {
    use egui::{FontData, FontDefinitions, FontFamily};

    let mut fonts = FontDefinitions::default();
    fonts.font_data.insert(
        "chakra".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/ChakraPetch-SemiBold.ttf")),
    );
    fonts.font_data.insert(
        "plex_sans".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/IBMPlexSans-Regular.ttf")),
    );
    fonts.font_data.insert(
        "plex_mono".to_owned(),
        FontData::from_static(include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf")),
    );

    let defaults = fonts.families.clone();
    let proportional = defaults
        .get(&FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    let mut heading = Vec::with_capacity(proportional.len() + 2);
    heading.push("chakra".to_owned());
    heading.push("plex_sans".to_owned());
    heading.extend(proportional.iter().cloned());
    fonts.families.insert(display_family(), heading);

    fonts
        .families
        .entry(FontFamily::Proportional)
        .or_default()
        .insert(0, "plex_sans".to_owned());
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "plex_mono".to_owned());
    fonts
}

/// Install the launcher theme once at window creation: dark visuals,
/// the palette above, tighter spacing and a five-step type scale.
fn install_style(ctx: &egui::Context) {
    use egui::{FontFamily, FontId, TextStyle};

    ctx.set_fonts(brand_font_definitions());
    let mut style = (*ctx.style()).clone();
    style.visuals = visuals();
    style.spacing.item_spacing = egui::vec2(8.0, 8.0);
    style.spacing.button_padding = egui::vec2(12.0, 5.0);
    style.spacing.menu_margin = egui::Margin::same(8.0);
    style.spacing.window_margin = egui::Margin::same(12.0);
    style.spacing.indent = 16.0;
    style.spacing.interact_size.y = 24.0;
    style.spacing.slider_width = 180.0;
    style.spacing.combo_width = 170.0;
    style.text_styles = [
        (TextStyle::Heading, FontId::new(20.0, display_family())),
        (TextStyle::Body, FontId::new(14.0, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.5, FontFamily::Proportional),
        ),
        (
            TextStyle::Small,
            FontId::new(11.0, FontFamily::Proportional),
        ),
        (
            TextStyle::Monospace,
            FontId::new(12.5, FontFamily::Monospace),
        ),
    ]
    .into();
    style.animation_time = 0.12;
    ctx.set_style(style);
}

fn visuals() -> egui::Visuals {
    use egui::{Color32, Rounding, Shadow, Stroke, Vec2};

    let mut v = egui::Visuals::dark();
    v.panel_fill = palette::BG;
    v.window_fill = palette::PANEL;
    v.extreme_bg_color = palette::CONSOLE;
    v.faint_bg_color = palette::CARD;
    v.window_stroke = Stroke::new(1.0_f32, palette::STROKE);
    v.window_rounding = Rounding::same(12.0);
    v.menu_rounding = Rounding::same(8.0);
    v.window_shadow = Shadow {
        offset: Vec2::new(0.0, 8.0),
        blur: 24.0,
        spread: 0.0,
        color: Color32::from_black_alpha(120),
    };
    v.popup_shadow = Shadow {
        offset: Vec2::new(0.0, 4.0),
        blur: 14.0,
        spread: 0.0,
        color: Color32::from_black_alpha(110),
    };
    v.selection.bg_fill = palette::ACCENT.gamma_multiply(0.35);
    v.selection.stroke = Stroke::new(1.0_f32, palette::ACCENT);
    v.hyperlink_color = palette::ACCENT;
    v.warn_fg_color = palette::AMBER;
    v.error_fg_color = palette::RED;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = palette::PANEL;
    w.noninteractive.weak_bg_fill = palette::PANEL;
    w.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette::STROKE);
    w.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette::MUTED);
    w.inactive.bg_fill = palette::CARD;
    w.inactive.weak_bg_fill = palette::CARD;
    w.inactive.bg_stroke = Stroke::new(1.0_f32, palette::STROKE);
    w.inactive.fg_stroke = Stroke::new(1.0_f32, palette::TEXT);
    w.inactive.rounding = Rounding::same(7.0);
    w.hovered.bg_fill = palette::CARD_HOVER;
    w.hovered.weak_bg_fill = palette::CARD_HOVER;
    w.hovered.bg_stroke = Stroke::new(1.0_f32, palette::ACCENT.gamma_multiply(0.7));
    w.hovered.fg_stroke = Stroke::new(1.0_f32, palette::TEXT);
    w.hovered.rounding = Rounding::same(7.0);
    w.active.bg_fill = palette::ACCENT.gamma_multiply(0.30);
    w.active.weak_bg_fill = palette::ACCENT.gamma_multiply(0.30);
    w.active.bg_stroke = Stroke::new(1.0_f32, palette::ACCENT);
    w.active.fg_stroke = Stroke::new(1.0_f32, palette::TEXT);
    w.active.rounding = Rounding::same(7.0);
    w.open.bg_fill = palette::CARD;
    w.open.weak_bg_fill = palette::CARD;
    w.open.bg_stroke = Stroke::new(1.0_f32, palette::ACCENT);
    w.open.fg_stroke = Stroke::new(1.0_f32, palette::TEXT);
    w.open.rounding = Rounding::same(7.0);
    v
}

// ---------------------------------------------------------------------
// Small text/style helpers
// ---------------------------------------------------------------------

fn title_text(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text)
        .family(display_family())
        .size(21.0)
        .strong()
        .color(palette::TEXT)
}

fn section_text(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text)
        .size(11.0)
        .strong()
        .color(palette::MUTED)
}

fn muted_text(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text).size(11.5).color(palette::MUTED)
}

fn mono_muted(text: impl Into<String>) -> egui::RichText {
    egui::RichText::new(text)
        .monospace()
        .size(11.0)
        .color(palette::MUTED)
}

fn status_color(status: VmStatus) -> egui::Color32 {
    match status {
        VmStatus::Stopped => palette::MUTED,
        VmStatus::Starting | VmStatus::Stopping => palette::AMBER,
        VmStatus::Running => palette::GREEN,
    }
}

/// A small filled dot (with a soft halo) used for VM/profile state.
fn status_dot(ui: &mut egui::Ui, color: egui::Color32, radius: f32) {
    let size = egui::vec2(radius * 2.0 + 4.0, radius * 2.0 + 4.0);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let center = rect.center();
    ui.painter()
        .circle_filled(center, radius + 2.5, color.gamma_multiply(0.20));
    ui.painter().circle_filled(center, radius, color);
}

/// Rounded, tinted label for state/uptime/adb/readiness values.
fn chip(ui: &mut egui::Ui, text: impl Into<String>, color: egui::Color32) {
    egui::Frame::none()
        .fill(color.gamma_multiply(0.12))
        .stroke(egui::Stroke::new(1.0_f32, color.gamma_multiply(0.40)))
        .rounding(egui::Rounding::same(6.0))
        .inner_margin(egui::Margin::symmetric(7.0, 2.0))
        .show(ui, |ui| {
            ui.label(
                egui::RichText::new(text)
                    .size(10.5)
                    .monospace()
                    .color(color),
            );
        });
}

fn status_pill(ui: &mut egui::Ui, status: VmStatus) {
    let color = status_color(status);
    egui::Frame::none()
        .fill(color.gamma_multiply(0.12))
        .stroke(egui::Stroke::new(1.0_f32, color.gamma_multiply(0.45)))
        .rounding(egui::Rounding::same(20.0))
        .inner_margin(egui::Margin::symmetric(10.0, 4.0))
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                status_dot(ui, color, 3.5);
                ui.label(
                    egui::RichText::new(status.label())
                        .size(12.5)
                        .strong()
                        .color(color),
                );
            });
        });
}

fn primary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let fill = if enabled {
        palette::ACCENT
    } else {
        palette::CARD
    };
    let color = if enabled {
        palette::ON_ACCENT
    } else {
        palette::MUTED
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).strong().color(color))
            .fill(fill)
            .rounding(egui::Rounding::same(8.0))
            .min_size(egui::vec2(104.0, 30.0)),
    )
}

fn secondary_button(ui: &mut egui::Ui, text: &str, enabled: bool) -> egui::Response {
    let color = if enabled {
        palette::TEXT
    } else {
        palette::MUTED
    };
    ui.add_enabled(
        enabled,
        egui::Button::new(egui::RichText::new(text).color(color))
            .fill(palette::CARD)
            .stroke(egui::Stroke::new(1.0_f32, palette::STROKE))
            .rounding(egui::Rounding::same(8.0))
            .min_size(egui::vec2(0.0, 30.0)),
    )
}

/// A labeled card: section label plus content on a rounded surface.
fn card<R>(ui: &mut egui::Ui, title: &str, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::none()
        .fill(palette::CARD)
        .stroke(egui::Stroke::new(1.0_f32, palette::STROKE))
        .rounding(egui::Rounding::same(10.0))
        .inner_margin(egui::Margin::same(14.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(section_text(title));
            ui.add_space(8.0);
            add(ui)
        })
        .inner
}

/// One settings row: fixed-width label (with an optional tooltip) and
/// the widget that edits the value.
fn setting_row(ui: &mut egui::Ui, label: &str, tooltip: &str, add: impl FnOnce(&mut egui::Ui)) {
    ui.horizontal(|ui| {
        let response = ui
            .allocate_ui_with_layout(
                egui::vec2(120.0, 24.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.label(egui::RichText::new(label).size(13.5).color(palette::TEXT));
                },
            )
            .response;
        if !tooltip.is_empty() {
            response.on_hover_text(tooltip);
        }
        add(ui);
    });
    ui.add_space(2.0);
}

/// Parameters for [`sentinel_option_widget`]. Named fields keep the
/// call sites readable: the salts, the sentinel default, the preset
/// list, and the label/hint pair are otherwise a run of positional
/// string literals that are easy to transpose.
struct SentinelOptionWidgetParams<'a> {
    combo_salt: &'a str,
    text_salt: &'a str,
    stored: &'a mut Option<String>,
    sentinel_default: &'a str,
    presets: &'a [&'a str],
    sentinel_label: &'a str,
    hint: &'a str,
}

/// Combo + custom-text editor for a sentinel-backed `Option<String>`
/// setting (CPU / machine / VGA device / audio device): the `""`
/// sentinel stands for `sentinel_default` (stored as `None`),
/// `presets` are the combo choices, and any custom stored value
/// round-trips via the text field. Returns whether it changed.
fn sentinel_option_widget(ui: &mut egui::Ui, params: SentinelOptionWidgetParams<'_>) -> bool {
    let SentinelOptionWidgetParams {
        combo_salt,
        text_salt,
        stored,
        sentinel_default,
        presets,
        sentinel_label,
        hint,
    } = params;
    let mut changed = false;
    let mut value = sentinel_combo_value(stored.as_deref(), sentinel_default);
    let picked_from = value.clone();
    egui::ComboBox::from_id_salt(combo_salt)
        .width(170.0)
        .selected_text(if value.is_empty() {
            sentinel_label.to_string()
        } else {
            value.clone()
        })
        .show_ui(ui, |ui| {
            for preset in sentinel_preset_values(presets, sentinel_default, stored.as_deref()) {
                let label = if preset.is_empty() {
                    sentinel_label.to_string()
                } else {
                    preset.clone()
                };
                ui.selectable_value(&mut value, preset, label);
            }
        });
    if value != picked_from {
        let next = sentinel_from_combo(&value, sentinel_default);
        if next != *stored {
            *stored = next;
            changed = true;
        }
    }
    ui.label(muted_text("custom:"));
    let mut draft = stored.clone().unwrap_or_default();
    let response = ui.add(
        egui::TextEdit::singleline(&mut draft)
            .id_salt(text_salt)
            .hint_text(hint.to_string())
            .desired_width(150.0),
    );
    if response.changed() || response.lost_focus() {
        let next = if response.lost_focus() {
            committed_option(&draft)
        } else {
            draft_to_option(&draft)
        };
        if next != *stored {
            *stored = next;
            changed = true;
        }
    }
    changed
}

/// Middle-ellipsis for paths that would overflow a narrow column.
fn elide_middle(text: &str, max_chars: usize) -> String {
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    let head = keep / 2;
    let tail = keep - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(count - tail).collect();
    format!("{start}...{end}")
}

fn log_line_color(line: &str) -> egui::Color32 {
    let lower = line.to_ascii_lowercase();
    if lower.contains("error") || lower.contains("failed") || lower.contains("panic") {
        palette::RED
    } else if lower.contains("warning") || lower.contains("warn:") {
        palette::AMBER
    } else {
        palette::LOG_TEXT
    }
}

/// Tinted, wrapping message strip for VM verdicts and readiness notes.
fn banner(ui: &mut egui::Ui, marker: &str, color: egui::Color32, text: &str) {
    egui::Frame::none()
        .fill(color.gamma_multiply(0.10))
        .stroke(egui::Stroke::new(1.0_f32, color.gamma_multiply(0.40)))
        .rounding(egui::Rounding::same(8.0))
        .inner_margin(egui::Margin::symmetric(10.0, 7.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(marker).strong().color(color));
                ui.label(egui::RichText::new(text).size(12.5).color(palette::TEXT));
            });
        });
}

// ---------------------------------------------------------------------
// egui UI
// ---------------------------------------------------------------------

impl GuiApp {
    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(title_text("Zero Sail"));
                ui.label(muted_text("graphical launcher"));
            });
            ui.add_space(18.0);
            let status = self.vm.status();
            status_pill(ui, status);
            if let Some(profile) = self.vm.profile() {
                chip(ui, profile, status_color(status));
            }
            if let Some(started) = self.vm.started() {
                chip(
                    ui,
                    format!("up {}", fmt_uptime(started.elapsed())),
                    palette::MUTED,
                );
            }
            if status == VmStatus::Running {
                chip(ui, "adb 127.0.0.1:5555", palette::ACCENT);
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if secondary_button(ui, "Quit", true).clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
                ui.label(muted_text("Ctrl+Q"));
            });
        });
        if let Some(text) = update_banner_text(&self.update) {
            let color = match self.update {
                UpdateUi::Available { .. } => egui::Color32::YELLOW,
                UpdateUi::Failed(_) => egui::Color32::LIGHT_RED,
                UpdateUi::Updated(_) => egui::Color32::GREEN,
                _ => egui::Color32::GRAY,
            };
            let can_update = matches!(self.update, UpdateUi::Available { .. });
            let can_retry = matches!(self.update, UpdateUi::Failed(_));
            ui.horizontal(|ui| {
                ui.colored_label(color, text);
                if can_update && ui.button("Update now").clicked() {
                    self.start_update();
                }
                if can_retry && ui.button("Retry").clicked() {
                    self.start_update_check();
                }
            });
        }
    }

    fn profile_list(&mut self, ui: &mut egui::Ui) {
        ui.add_space(4.0);
        ui.label(section_text("GUEST PROFILES"));
        ui.add_space(6.0);
        for i in 0..self.profiles.len() {
            self.profile_card(ui, i);
            ui.add_space(6.0);
        }
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
        ui.label(section_text("SETTINGS FILE"));
        let path = self.settings_path.display().to_string();
        let path_chars = (ui.available_width() / 6.6) as usize;
        ui.add(egui::Label::new(mono_muted(elide_middle(&path, path_chars))).wrap())
            .on_hover_text(&path);
        ui.label(muted_text("shared with `zero-sail play`"));
    }

    fn profile_card(&mut self, ui: &mut egui::Ui, i: usize) {
        let selected = self.selected == i;
        let status = self.vm.status();
        let vm_here = self.vm.profile() == Some(self.profiles[i].name.as_str());
        let dot = if vm_here {
            status_color(status)
        } else {
            palette::STROKE
        };
        let profile = &self.profiles[i];
        let fill = if selected {
            palette::CARD_HOVER
        } else {
            palette::CARD
        };
        let stroke = if selected {
            egui::Stroke::new(1.0_f32, palette::ACCENT)
        } else {
            egui::Stroke::new(1.0_f32, palette::STROKE)
        };
        let response = egui::Frame::none()
            .fill(fill)
            .stroke(stroke)
            .rounding(egui::Rounding::same(8.0))
            .inner_margin(egui::Margin::same(10.0))
            .show(ui, |ui| {
                ui.set_min_width(ui.available_width());
                ui.horizontal(|ui| {
                    status_dot(ui, dot, 3.5);
                    ui.label(
                        egui::RichText::new(&profile.name)
                            .size(14.0)
                            .strong()
                            .color(if selected {
                                palette::ACCENT
                            } else {
                                palette::TEXT
                            }),
                    );
                    if vm_here {
                        ui.label(
                            egui::RichText::new(status.label())
                                .size(10.5)
                                .color(status_color(status)),
                        );
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let (text, color) = if profile.boot_ready {
                            ("ready", palette::GREEN)
                        } else {
                            ("missing", palette::RED)
                        };
                        ui.label(egui::RichText::new(text).size(10.5).color(color));
                    });
                });
                if selected {
                    ui.add_space(6.0);
                    egui::Grid::new(("profile-files", i))
                        .num_columns(2)
                        .spacing([10.0, 2.0])
                        .show(ui, |ui| {
                            for (n, (label, present)) in profile.files.iter().enumerate() {
                                ui.horizontal(|ui| {
                                    ui.label(mono_muted(format!("{label:>6}")));
                                    let (mark, color) = if *present {
                                        ("ok", palette::GREEN)
                                    } else {
                                        ("missing", palette::RED)
                                    };
                                    ui.label(
                                        egui::RichText::new(mark)
                                            .monospace()
                                            .size(10.5)
                                            .color(color),
                                    );
                                });
                                if n % 2 == 1 {
                                    ui.end_row();
                                }
                            }
                        });
                    ui.add_space(4.0);
                    ui.label(muted_text(&profile.fgo_detail));
                }
            })
            .response;
        let response = response.interact(egui::Sense::click());
        if response.clicked() {
            self.selected = i;
        }
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let name = self.selected_profile().name.clone();
        let cpu_default = self.selected_profile().cpu_default.clone();
        let before = self.settings.for_profile(&name);
        let mut s = before.clone();
        let mut changed = false;

        ui.horizontal(|ui| {
            ui.label(title_text(&name));
            ui.label(muted_text("guest profile"));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if self.dirty {
                    chip(ui, "unsaved changes", palette::AMBER);
                }
            });
        });
        ui.add_space(10.0);

        card(ui, "PERFORMANCE", |ui| {
            setting_row(
                ui,
                "Accelerator",
                "QEMU CPU accelerator. auto probes this host (WHPX/KVM/HVF) and falls back to TCG.",
                |ui| {
                    let mut accel = s.accel.clone().unwrap_or_default();
                    egui::ComboBox::from_id_salt("accel")
                        .width(170.0)
                        .selected_text(if accel.is_empty() {
                            format!("auto ({})", platform::default_accel())
                        } else {
                            accel.clone()
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut accel, String::new(), "auto (probe)");
                            for value in ["whpx", "kvm", "hvf", "tcg"] {
                                ui.selectable_value(&mut accel, value.to_string(), value);
                            }
                        });
                    let accel = if accel.is_empty() { None } else { Some(accel) };
                    if accel != s.accel {
                        s.accel = accel;
                        changed = true;
                    }
                },
            );
            setting_row(
                ui,
                "vCPUs",
                "Virtual CPU cores passed to QEMU (-smp).",
                |ui| {
                    changed |= ui.add(egui::Slider::new(&mut s.smp, 1..=32)).changed();
                },
            );
            setting_row(
                ui,
                "RAM",
                "Guest memory in MiB (-m). The profile launch shape picks a sensible default.",
                |ui| {
                    changed |= ui
                        .add(
                            egui::DragValue::new(&mut s.memory_mb)
                                .range(1024..=65536)
                                .speed(256)
                                .suffix(" MiB"),
                        )
                        .changed();
                },
            );
            setting_row(
                ui,
                "CPU",
                "Guest CPU model (-cpu). Presets match `zero-sail play` (profile default, qemu64, max); type a custom model, or clear for the profile default.",
                |ui| {
                    let mut value = cpu_combo_value(s.cpu.as_deref(), &cpu_default);
                    let picked_from = value.clone();
                    egui::ComboBox::from_id_salt("cpu")
                        .width(170.0)
                        .selected_text(if value.is_empty() {
                            format!("profile default ({cpu_default})")
                        } else {
                            value.clone()
                        })
                        .show_ui(ui, |ui| {
                            for preset in cpu_preset_values(&cpu_default, s.cpu.as_deref()) {
                                let label = if preset.is_empty() {
                                    "profile default".to_string()
                                } else {
                                    preset.clone()
                                };
                                ui.selectable_value(&mut value, preset, label);
                            }
                        });
                    if value != picked_from {
                        let next = cpu_from_combo(&value, &cpu_default);
                        if next != s.cpu {
                            s.cpu = next;
                            changed = true;
                        }
                    }
                    ui.label(muted_text("custom:"));
                    let mut draft = s.cpu.clone().unwrap_or_default();
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut draft)
                            .id_salt("cpu-custom")
                            .hint_text(cpu_default.clone())
                            .desired_width(150.0),
                    );
                    if response.changed() || response.lost_focus() {
                        let next = if response.lost_focus() {
                            committed_option(&draft)
                        } else {
                            draft_to_option(&draft)
                        };
                        if next != s.cpu {
                            s.cpu = next;
                            changed = true;
                        }
                    }
                },
            );
            setting_row(
                ui,
                "Machine",
                "Guest machine type (-M). Clear keeps the profile default q35; the accel/cpu/smp/memory/machine tuple must match any snapshot capture.",
                |ui| {
                    changed |= sentinel_option_widget(
                        ui,
                        SentinelOptionWidgetParams {
                            combo_salt: "machine",
                            text_salt: "machine-custom",
                            stored: &mut s.machine,
                            sentinel_default: PROFILE_DEFAULT_MACHINE,
                            presets: &[PROFILE_DEFAULT_MACHINE, "pc"],
                            sentinel_label: "profile default (q35)",
                            hint: PROFILE_DEFAULT_MACHINE,
                        },
                    );
                },
            );
            setting_row(
                ui,
                "RAM guard",
                "Strict host-RAM guard: refuse spawn below guest RAM plus this margin. Unchecked stays warn-only with a 4 GiB supervisor margin; 0 refuses only when the guest alone does not fit.",
                |ui| {
                    let mut enabled = s.ram_guard_gb.is_some();
                    let mut guard = s.ram_guard_gb.unwrap_or(4).min(64);
                    if ui.checkbox(&mut enabled, "strict").changed() {
                        s.ram_guard_gb = if enabled { Some(guard) } else { None };
                        changed = true;
                    }
                    let drag = ui
                        .add_enabled_ui(enabled, |ui| {
                            ui.add(
                                egui::DragValue::new(&mut guard)
                                    .range(0..=64)
                                    .suffix(" GiB"),
                            )
                        })
                        .inner;
                    if enabled && drag.changed() {
                        s.ram_guard_gb = Some(guard);
                        changed = true;
                    }
                    ui.label(muted_text(ram_guard_label(s.ram_guard_gb)));
                },
            );
        });

        ui.add_space(8.0);

        card(ui, "DISPLAY", |ui| {
            setting_row(
                ui,
                "Video",
                "windowed shows the guest on an SDL window; headless is for adb-only runs.",
                |ui| {
                    let mut windowed = matches!(s.video, VideoMode::Window);
                    if ui.checkbox(&mut windowed, "windowed (SDL)").changed() {
                        s.video = if windowed {
                            VideoMode::Window
                        } else {
                            VideoMode::Headless
                        };
                        changed = true;
                    }
                    ui.label(muted_text(s.video.label()));
                },
            );
            setting_row(
                ui,
                "USB tablet",
                "Experimental absolute-pointer touch device (windowed only; ignored headless). Bliss maps it to a touch screen, which FGO's battle UI requires.",
                |ui| {
                    let mut tablet = s.usb_tablet;
                    if ui.checkbox(&mut tablet, "usb-tablet").changed() {
                        s.usb_tablet = tablet;
                        changed = true;
                    }
                    ui.label(muted_text(if s.usb_tablet { "on" } else { "off" }));
                },
            );
            setting_row(
                ui,
                "Renderer",
                "VirGL uses virtio-vga-gl plus the verified minigbm append fragment (Bliss profiles only).",
                |ui| {
                    let mut virgl = s.renderer == Renderer::Virgl;
                    let enabled = name != "android-x86";
                    let response = ui
                        .add_enabled_ui(enabled, |ui| {
                            ui.checkbox(&mut virgl, "VirGL (virtio-vga-gl)")
                        })
                        .inner;
                    if enabled && response.changed() {
                        s.renderer = if virgl {
                            Renderer::Virgl
                        } else {
                            Renderer::Software
                        };
                        changed = true;
                    }
                    if !enabled {
                        response.on_disabled_hover_text(
                            "VirGL is verified on the Bliss profiles only; android-x86 stays software",
                        );
                    }
                    ui.label(muted_text(s.renderer.label()));
                },
            );
            setting_row(
                ui,
                "VGA device",
                "Direct display device (-device, replacing QEMU's default VGA). An explicit device wins over the Renderer row's device choice; Renderer still controls the append fragment. Clear uses the renderer default.",
                |ui| {
                    let sentinel_label = if s.renderer == Renderer::Virgl {
                        "renderer default (virtio-vga-gl)"
                    } else {
                        "renderer default (QEMU default)"
                    };
                    changed |= sentinel_option_widget(
                        ui,
                        SentinelOptionWidgetParams {
                            combo_salt: "vga-device",
                            text_salt: "vga-device-custom",
                            stored: &mut s.vga_device,
                            sentinel_default: "",
                            presets: &["virtio-vga-gl", "virtio-vga"],
                            sentinel_label,
                            hint: "(renderer default)",
                        },
                    );
                },
            );
            setting_row(
                ui,
                "Append override",
                "Kernel command line (-append). Empty uses the launch-shape append; a non-empty override wins over the render fragment, exactly as in `zero-sail play`.",
                |ui| {
                    let mut draft = s.append_override.clone().unwrap_or_default();
                    let response = ui.add(
                        egui::TextEdit::singleline(&mut draft)
                            .id_salt("append-override")
                            .hint_text("(launch default)")
                            .desired_width(420.0),
                    );
                    if response.changed() || response.lost_focus() {
                        let next = if response.lost_focus() {
                            committed_option(&draft)
                        } else {
                            draft_to_option(&draft)
                        };
                        if next != s.append_override {
                            s.append_override = next;
                            changed = true;
                        }
                    }
                },
            );
        });

        ui.add_space(8.0);

        card(ui, "AUDIO", |ui| {
            setting_row(
                ui,
                "Backend",
                "Host audio backend; none mutes the guest.",
                |ui| {
                    let mut audio = s.audio_backend.clone().unwrap_or_default();
                    egui::ComboBox::from_id_salt("audio")
                        .width(170.0)
                        .selected_text(if audio.is_empty() {
                            format!("default ({})", platform::default_audio_backend())
                        } else {
                            audio.clone()
                        })
                        .show_ui(ui, |ui| {
                            ui.selectable_value(&mut audio, String::new(), "default (host)");
                            for value in ["none", "dsound", "pa", "coreaudio"] {
                                ui.selectable_value(&mut audio, value.to_string(), value);
                            }
                        });
                    let audio = if audio.is_empty() { None } else { Some(audio) };
                    if audio != s.audio_backend {
                        s.audio_backend = audio;
                        changed = true;
                    }
                },
            );
            setting_row(
                ui,
                "Device",
                "Guest sound device. Clear keeps the profile default intel-hda; none emits no sound device (apps needing an audio HAL output may crash).",
                |ui| {
                    changed |= sentinel_option_widget(
                        ui,
                        SentinelOptionWidgetParams {
                            combo_salt: "audio-device",
                            text_salt: "audio-device-custom",
                            stored: &mut s.audio_device,
                            sentinel_default: PROFILE_DEFAULT_AUDIO_DEVICE,
                            presets: &[PROFILE_DEFAULT_AUDIO_DEVICE, "ac97", "none"],
                            sentinel_label: "profile default (intel-hda)",
                            hint: PROFILE_DEFAULT_AUDIO_DEVICE,
                        },
                    );
                },
            );
        });

        if changed {
            *self.settings.entry_mut(&name) = s;
            self.dirty = true;
        }

        ui.add_space(12.0);
        self.action_bar(ui);
        ui.add_space(8.0);

        if !self.selected_profile().boot_ready {
            let prepare = guest_profile(&["gui".to_string(), "--guest".to_string(), name.clone()])
                .prepare_command;
            banner(
                ui,
                "!",
                palette::AMBER,
                &format!("guest images missing - prepare with `{prepare}`"),
            );
        }
        if !self.message.is_empty() {
            self.message_banner(ui);
        }
    }

    fn action_bar(&mut self, ui: &mut egui::Ui) {
        let status = self.vm.status();
        let ready = self.selected_profile().boot_ready;
        let controls = vm_controls(status, ready);
        ui.horizontal(|ui| {
            let start = primary_button(ui, "Start VM", controls.start);
            if start.clicked() {
                self.start_vm();
            }
            if !controls.start {
                let reason = if !ready {
                    "Guest images are missing - run `zero-sail setup` first"
                } else {
                    match status {
                        VmStatus::Running => "The VM is already running",
                        VmStatus::Starting => "The VM is starting",
                        VmStatus::Stopping => "The VM is stopping",
                        VmStatus::Stopped => "",
                    }
                };
                start.on_disabled_hover_text(reason);
            }
            let stop = secondary_button(ui, "Stop VM", controls.stop);
            if stop.clicked() {
                self.stop_vm();
            }
            if !controls.stop {
                stop.on_disabled_hover_text("No running VM to stop");
            }
            let save = secondary_button(ui, "Save settings", self.dirty);
            if save.clicked() {
                self.save_settings();
            }
            if !self.dirty {
                save.on_disabled_hover_text("No unsaved changes");
            }
            if matches!(status, VmStatus::Starting | VmStatus::Stopping) {
                ui.add(egui::Spinner::new().size(16.0).color(palette::ACCENT));
            }
        });
        ui.add_space(4.0);
        ui.label(muted_text(
            "Ctrl+Enter start/stop   Ctrl+S save   Ctrl+Q quit",
        ));
    }

    fn message_banner(&self, ui: &mut egui::Ui) {
        let lower = self.message.to_ascii_lowercase();
        let error = ["failed", "error", "cannot", "missing"]
            .iter()
            .any(|needle| lower.contains(needle));
        let color = if error { palette::RED } else { palette::ACCENT };
        banner(ui, if error { "!" } else { "i" }, color, &self.message);
    }

    fn log_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(section_text("SERIAL LOG"));
            let path = self.log_path.display().to_string();
            let path_chars = (((ui.available_width() - 200.0).max(120.0)) / 6.6) as usize;
            ui.add(egui::Label::new(mono_muted(elide_middle(&path, path_chars))).wrap())
                .on_hover_text(path);
            ui.label(muted_text(format!("{} lines", self.log.len())));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if secondary_button(ui, "Clear", true).clicked() {
                    self.clear_log();
                }
                ui.checkbox(&mut self.follow, "Follow")
                    .on_hover_text("Auto-scroll the console to the newest line");
            });
        });
        ui.add_space(4.0);
        let console_height = (ui.available_height() - 18.0).max(60.0);
        egui::Frame::none()
            .fill(palette::CONSOLE)
            .stroke(egui::Stroke::new(1.0_f32, palette::STROKE))
            .rounding(egui::Rounding::same(8.0))
            .inner_margin(egui::Margin::symmetric(10.0, 8.0))
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .stick_to_bottom(self.follow)
                    .max_height(console_height)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if self.log.is_empty() {
                            ui.label(muted_text("no serial output yet"));
                        } else {
                            let font = egui::FontId::monospace(12.5);
                            let mut job = egui::text::LayoutJob::default();
                            for line in &self.log {
                                job.append(
                                    line,
                                    0.0,
                                    egui::TextFormat {
                                        font_id: font.clone(),
                                        color: log_line_color(line),
                                        ..Default::default()
                                    },
                                );
                                job.append(
                                    "\n",
                                    0.0,
                                    egui::TextFormat::simple(font.clone(), palette::MUTED),
                                );
                            }
                            ui.add(egui::Label::new(job).wrap());
                        }
                    });
            });
    }

    /// Cheap keyboard affordances; the buttons stay the primary path.
    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Q)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::S)) && self.dirty {
            self.save_settings();
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Enter)) {
            let controls = vm_controls(self.vm.status(), self.selected_profile().boot_ready);
            if controls.start {
                self.start_vm();
            } else if controls.stop {
                self.stop_vm();
            }
        }
    }
}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(Instant::now());
        // Keep polling worker verdicts/log while the window is idle.
        ctx.request_repaint_after(POLL_INTERVAL);
        self.shortcuts(ctx);

        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::none()
                    .fill(palette::PANEL)
                    .inner_margin(egui::Margin::symmetric(16.0, 10.0)),
            )
            .show(ctx, |ui| self.header(ui));
        egui::SidePanel::left("profiles")
            .default_width(280.0)
            .min_width(230.0)
            .max_width(380.0)
            .resizable(true)
            .frame(
                egui::Frame::none()
                    .fill(palette::PANEL)
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0)),
            )
            .show(ctx, |ui| self.profile_list(ui));
        egui::TopBottomPanel::bottom("log")
            .default_height(250.0)
            .min_height(120.0)
            .resizable(true)
            .frame(
                egui::Frame::none()
                    .fill(palette::PANEL)
                    .inner_margin(egui::Margin::symmetric(12.0, 8.0)),
            )
            .show(ctx, |ui| self.log_panel(ui));
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(palette::BG)
                    .inner_margin(egui::Margin::symmetric(16.0, 12.0)),
            )
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.settings_panel(ui));
            });
    }
}

// ---------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------

/// The `gui` subcommand: parse flags, load the shared launcher settings,
/// and open the window. Returns the process exit code.
pub fn run_gui(args: &[String]) -> ExitCode {
    if args.iter().skip(1).any(|a| a == "--help" || a == "-h") {
        print!("{GUI_USAGE}");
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
    let mut app = GuiApp::new(
        profile_views(),
        settings,
        config_path,
        PathBuf::from(SERIAL_LOG_PATH),
    );
    if let Some(guest) = initial_guest {
        let known = guest_profile(&["gui".to_string(), "--guest".to_string(), guest.clone()]).name;
        app.select_profile(known);
        if known != guest {
            let msg = format!("unknown guest {guest:?}; using {known}");
            note = Some(match note.take() {
                Some(n) => format!("{n}; {msg}"),
                None => msg,
            });
        }
    }
    if let Some(note) = note {
        app.message = note;
    }
    // Non-blocking startup check: the banner appears once the worker
    // answers; the window never waits on the network.
    app.start_update_check();

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 780.0])
            .with_min_inner_size([880.0, 560.0]),
        ..Default::default()
    };
    match eframe::run_native(
        "Zero Sail",
        native_options,
        Box::new(move |cc| {
            install_style(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    ) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("gui: cannot open the launcher window: {e}");
            ExitCode::FAILURE
        }
    }
}

// ---------------------------------------------------------------------
// Tests (no window, no QEMU)
// ---------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn brand_fonts_are_registered_with_fallbacks() {
        let fonts = brand_font_definitions();
        let defaults = egui::FontDefinitions::default();
        for name in ["chakra", "plex_sans", "plex_mono"] {
            assert!(fonts.font_data.contains_key(name), "missing font {name}");
        }

        let default_prop = defaults
            .families
            .get(&egui::FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        let body = &fonts.families[&egui::FontFamily::Proportional];
        assert_eq!(body.first().map(String::as_str), Some("plex_sans"));
        assert_eq!(&body[1..], default_prop.as_slice());

        let heading = &fonts.families[&display_family()];
        assert_eq!(heading.first().map(String::as_str), Some("chakra"));
        assert_eq!(heading.get(1).map(String::as_str), Some("plex_sans"));
        assert_eq!(&heading[2..], default_prop.as_slice());

        let default_mono = defaults
            .families
            .get(&egui::FontFamily::Monospace)
            .cloned()
            .unwrap_or_default();
        let mono = &fonts.families[&egui::FontFamily::Monospace];
        assert_eq!(mono.first().map(String::as_str), Some("plex_mono"));
        assert_eq!(&mono[1..], default_mono.as_slice());
    }

    fn test_settings() -> ProfileSettings {
        ProfileSettings {
            memory_mb: 4096,
            smp: 6,
            accel: Some("tcg".to_string()),
            renderer: Renderer::Virgl,
            video: VideoMode::Headless,
            audio_backend: Some("none".to_string()),
            ..ProfileSettings::default()
        }
    }

    #[test]
    fn controls_follow_state_and_readiness() {
        assert_eq!(
            vm_controls(VmStatus::Stopped, true),
            VmControls {
                start: true,
                stop: false
            }
        );
        assert_eq!(
            vm_controls(VmStatus::Stopped, false),
            VmControls {
                start: false,
                stop: false
            }
        );
        assert_eq!(
            vm_controls(VmStatus::Running, true),
            VmControls {
                start: false,
                stop: true
            }
        );
        for status in [VmStatus::Starting, VmStatus::Stopping] {
            let controls = vm_controls(status, true);
            assert!(!controls.start, "{status:?}");
            assert!(!controls.stop, "{status:?}");
        }
    }

    #[test]
    fn build_vm_config_layers_gui_settings() {
        let cfg = build_vm_config("bliss", &test_settings());
        assert_eq!(cfg.accel, "tcg");
        assert_eq!(cfg.memory_mb, 4096);
        assert_eq!(cfg.smp, 6);
        assert!(cfg.headless);
        assert_eq!(cfg.vga_device.as_deref(), Some("virtio-vga-gl"));
        assert_eq!(cfg.audio_backend.as_deref(), Some("none"));
        assert!(cfg.quiet_stdio);
        assert_eq!(
            cfg.stdio_log.as_deref(),
            Some(std::path::Path::new(QEMU_STDIO_LOG))
        );
        let append = cfg.append.clone().unwrap();
        assert!(append.contains("HWC=drm_minigbm"), "{append}");
        assert!(!append.contains("nomodeset"), "{append}");
    }

    #[test]
    fn build_vm_config_keeps_probe_accel_when_unset() {
        let settings = ProfileSettings::default();
        let cfg = build_vm_config("android-x86", &settings);
        assert_eq!(cfg.accel, crate::probe::recommended_accel_only());
    }

    #[test]
    fn settings_json_round_trips_the_gui_accel_field() {
        let mut settings = LauncherSettings::default();
        let mut entry = settings.for_profile("bliss");
        entry.accel = Some("tcg".to_string());
        entry.memory_mb = 2048;
        *settings.entry_mut("bliss") = entry.clone();
        let json = serde_json::to_string(&settings).unwrap();
        assert!(json.contains("\"accel\":\"tcg\""), "{json}");
        let loaded: LauncherSettings = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded.for_profile("bliss"), entry);
    }

    #[test]
    fn build_vm_config_applies_cpu_and_append_override() {
        // Both fields ride `apply_settings` (already TUI-wired); the GUI
        // widgets only had to stop hiding them. The override must win
        // over the VirGL fragment `test_settings` selects.
        let settings = ProfileSettings {
            cpu: Some("max".to_string()),
            append_override: Some("root=/dev/ram0 custom1".to_string()),
            ..test_settings()
        };
        let cfg = build_vm_config("bliss", &settings);
        assert_eq!(cfg.cpu.as_deref(), Some("max"));
        assert_eq!(cfg.append.as_deref(), Some("root=/dev/ram0 custom1"));
    }

    #[test]
    fn build_vm_config_applies_machine_vga_audio_tablet_and_ram_guard() {
        // All five ride `apply_settings`; the explicit VGA device wins
        // over the VirGL-derived one `test_settings` selects, while
        // the renderer still owns the append fragment.
        let settings = ProfileSettings {
            machine: Some("pc".to_string()),
            vga_device: Some("virtio-vga".to_string()),
            audio_device: Some("ac97".to_string()),
            usb_tablet: true,
            ram_guard_gb: Some(8),
            ..test_settings()
        };
        let cfg = build_vm_config("bliss", &settings);
        assert_eq!(cfg.machine.as_deref(), Some("pc"));
        assert_eq!(cfg.vga_device.as_deref(), Some("virtio-vga"));
        let append = cfg.append.clone().unwrap();
        assert!(append.contains("HWC=drm_minigbm"), "{append}");
        assert_eq!(cfg.audio_device.as_deref(), Some("ac97"));
        assert!(cfg.usb_tablet);
        assert_eq!(cfg.ram_guard_gb, Some(8));
        // `none` clears the profile-base sound device (CLI parity).
        let settings = ProfileSettings {
            audio_device: Some("none".to_string()),
            ..test_settings()
        };
        assert_eq!(build_vm_config("bliss", &settings).audio_device, None);
        // Defaults keep the profile-base machine/audio device and the
        // warn-only RAM guard.
        let cfg = build_vm_config("android-x86", &ProfileSettings::default());
        assert_eq!(cfg.machine.as_deref(), Some("q35"));
        assert_eq!(cfg.audio_device.as_deref(), Some("intel-hda"));
        assert_eq!(cfg.vga_device, None);
        assert!(!cfg.usb_tablet);
        assert_eq!(cfg.ram_guard_gb, None);
    }

    #[test]
    fn sentinel_presets_match_tui_cycles_and_keep_custom() {
        // Machine: q35 is the sentinel, pc the only other preset.
        assert_eq!(
            sentinel_preset_values(&["q35", "pc"], "q35", None),
            ["", "pc"]
        );
        assert_eq!(
            sentinel_preset_values(&["q35", "pc"], "q35", Some("microvm")),
            ["", "pc", "microvm"]
        );
        assert_eq!(sentinel_combo_value(Some("q35"), "q35"), "");
        assert_eq!(sentinel_from_combo("pc", "q35"), Some("pc".to_string()));
        // VGA device: empty sentinel = renderer-derived default.
        assert_eq!(
            sentinel_preset_values(&["virtio-vga-gl", "virtio-vga"], "", None),
            ["", "virtio-vga-gl", "virtio-vga"]
        );
        assert_eq!(sentinel_from_combo("", ""), None);
        // Audio device: intel-hda is the sentinel; `none` stays a
        // distinct explicit choice (no sound device).
        assert_eq!(
            sentinel_preset_values(
                &["intel-hda", "ac97", "none"],
                "intel-hda",
                Some("intel-hda")
            ),
            ["", "ac97", "none"]
        );
        assert_eq!(
            sentinel_from_combo("none", "intel-hda"),
            Some("none".to_string())
        );
        assert_eq!(ram_guard_label(None), "warn-only (4 GiB margin)");
        assert_eq!(ram_guard_label(Some(0)), "strict (+0 GiB)");
    }

    #[test]
    fn cpu_combo_presets_match_tui_cycle_and_keep_custom() {
        // Bare-qemu64 default: the sentinel already means qemu64, so
        // the preset list does not repeat it (TUI dedups the same way).
        assert_eq!(cpu_preset_values("qemu64", None), ["", "max"]);
        // Enriched Bliss default: all three cycle options appear.
        assert_eq!(
            cpu_preset_values("qemu64,+ssse3", None),
            ["", "qemu64", "max"]
        );
        // A custom model stored by the TUI's text edit round-trips.
        assert_eq!(
            cpu_preset_values("qemu64", Some("host")),
            ["", "max", "host"]
        );
        assert_eq!(cpu_combo_value(None, "qemu64"), "");
        assert_eq!(cpu_combo_value(Some("qemu64"), "qemu64"), "");
        assert_eq!(cpu_combo_value(Some("max"), "qemu64"), "max");
        assert_eq!(cpu_from_combo("", "qemu64"), None);
        assert_eq!(cpu_from_combo("qemu64", "qemu64"), None);
        assert_eq!(cpu_from_combo("max", "qemu64"), Some("max".to_string()));
    }

    #[test]
    fn text_draft_keeps_verbatim_until_commit_trims() {
        assert_eq!(draft_to_option(""), None);
        assert_eq!(
            draft_to_option("root=/dev/ram0 "),
            Some("root=/dev/ram0 ".to_string())
        );
        assert_eq!(
            committed_option("  root=/dev/ram0 console=ttyS0  "),
            Some("root=/dev/ram0 console=ttyS0".to_string())
        );
        assert_eq!(committed_option("   "), None);
        assert_eq!(committed_option(""), None);
    }

    #[test]
    fn tail_lines_and_uptime() {
        assert_eq!(tail_lines("a\nb\nc\nd", 2), vec!["c", "d"]);
        assert_eq!(tail_lines("", 5), Vec::<String>::new());
        assert_eq!(fmt_uptime(Duration::from_secs(3725)), "01:02:05");
    }

    #[test]
    fn update_banner_text_covers_states() {
        let version = |s: &str| update::Version::parse(s).unwrap();
        assert_eq!(update_banner_text(&UpdateUi::Idle), None);
        assert_eq!(
            update_banner_text(&UpdateUi::Available {
                current: version("0.1.0"),
                latest: version("0.2.0-pre.1"),
            })
            .as_deref(),
            Some("Update available: v0.1.0 -> v0.2.0-pre.1")
        );
        assert_eq!(
            update_banner_text(&UpdateUi::Updating).as_deref(),
            Some("Updating zero-sail...")
        );
        assert!(update_banner_text(&UpdateUi::Failed("boom".into()))
            .unwrap()
            .contains("boom"));
        assert!(update_banner_text(&UpdateUi::Updated("0.2.0".into()))
            .unwrap()
            .contains("0.2.0"));
    }
}
