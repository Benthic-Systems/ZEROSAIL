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

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::time::{Duration, Instant};

use eframe::egui;

use crate::supervisor::{self, AndroidSession, QemuConfig};
use crate::tui::{
    apply_settings, profile_views, LauncherSettings, ProfileSettings, ProfileView, Renderer,
    VideoMode, DEFAULT_CONFIG_PATH, SERIAL_LOG_PATH,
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
edit its QEMU settings (accelerator, audio backend, vCPUs, RAM,
window/headless, VirGL), start/stop the VM, and watch the serial log.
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
        session: AndroidSession,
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
        session: AndroidSession,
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
                let _ = tx.send(VmEvent::Started { profile, session });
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
            let text = supervisor::read_text_tail(&self.log_path, SERIAL_LOG_TAIL_BYTES);
            if !text.is_empty() {
                self.log = tail_lines(&text, MAX_LOG_LINES);
            }
        }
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
// egui UI
// ---------------------------------------------------------------------

impl GuiApp {
    fn status_bar(&mut self, ui: &mut egui::Ui) {
        let status = self.vm.status();
        let color = match status {
            VmStatus::Stopped => egui::Color32::GRAY,
            VmStatus::Starting | VmStatus::Stopping => egui::Color32::YELLOW,
            VmStatus::Running => egui::Color32::GREEN,
        };
        ui.horizontal(|ui| {
            ui.heading("Zero Sail");
            ui.separator();
            ui.colored_label(color, format!("VM: {}", status.label()));
            if let Some(profile) = self.vm.profile() {
                ui.label(profile);
            }
            if let Some(started) = self.vm.started() {
                ui.label(format!("up {}", fmt_uptime(started.elapsed())));
            }
            if status == VmStatus::Running {
                ui.label("adb 127.0.0.1:5555");
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.button("Quit").clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Close);
                }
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
        ui.heading("Guest profiles");
        ui.add_space(4.0);
        for i in 0..self.profiles.len() {
            let profile = &self.profiles[i];
            let readiness = if profile.boot_ready {
                "images ready"
            } else {
                "images missing"
            };
            let label = format!("{}  ({readiness})", profile.name);
            if ui.selectable_label(self.selected == i, label).clicked() {
                self.selected = i;
            }
            if self.selected == i {
                ui.indent(("profile-files", i), |ui| {
                    for (label, present) in &profile.files {
                        let mark = if *present { "ok" } else { "missing" };
                        ui.small(format!("{label}: {mark}"));
                    }
                    ui.small(&profile.fgo_detail);
                });
            }
        }
        ui.add_space(8.0);
        ui.separator();
        ui.label(format!("settings: {}", self.settings_path.display()));
        ui.label("shared with `zero-sail play`");
    }

    fn settings_panel(&mut self, ui: &mut egui::Ui) {
        let name = self.selected_profile().name.clone();
        let before = self.settings.for_profile(&name);
        let mut s = before.clone();
        let mut changed = false;

        ui.heading(format!("{name} settings"));
        ui.add_space(4.0);

        egui::Grid::new("gui-settings-grid")
            .num_columns(2)
            .spacing([16.0, 8.0])
            .show(ui, |ui| {
                ui.label("Accelerator");
                let mut accel = s.accel.clone().unwrap_or_default();
                egui::ComboBox::from_id_salt("accel")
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
                ui.end_row();

                ui.label("Audio backend");
                let mut audio = s.audio_backend.clone().unwrap_or_default();
                egui::ComboBox::from_id_salt("audio")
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
                ui.end_row();

                ui.label("vCPUs");
                changed |= ui.add(egui::Slider::new(&mut s.smp, 1..=32)).changed();
                ui.end_row();

                ui.label("RAM (MiB)");
                changed |= ui
                    .add(
                        egui::DragValue::new(&mut s.memory_mb)
                            .range(1024..=65536)
                            .speed(256),
                    )
                    .changed();
                ui.end_row();

                ui.label("Display");
                let mut windowed = matches!(s.video, VideoMode::Window);
                if ui
                    .checkbox(
                        &mut windowed,
                        format!("windowed (SDL) - {}", s.video.label()),
                    )
                    .changed()
                {
                    s.video = if windowed {
                        VideoMode::Window
                    } else {
                        VideoMode::Headless
                    };
                    changed = true;
                }
                ui.end_row();

                ui.label("Renderer");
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
                ui.end_row();
            });

        if changed {
            *self.settings.entry_mut(&name) = s;
            self.dirty = true;
        }

        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let controls = vm_controls(self.vm.status(), self.selected_profile().boot_ready);
            if ui
                .add_enabled(controls.start, egui::Button::new("Start VM"))
                .clicked()
            {
                self.start_vm();
            }
            if ui
                .add_enabled(controls.stop, egui::Button::new("Stop VM"))
                .clicked()
            {
                self.stop_vm();
            }
            if ui
                .add_enabled(self.dirty, egui::Button::new("Save settings"))
                .clicked()
            {
                self.save_settings();
            }
            if self.dirty {
                ui.label("(unsaved)");
            }
            match self.vm.status() {
                VmStatus::Starting | VmStatus::Stopping => {
                    ui.spinner();
                }
                _ => {}
            }
        });

        if !self.selected_profile().boot_ready {
            ui.colored_label(
                egui::Color32::YELLOW,
                format!(
                    "missing guest images - prepare with `{}`",
                    guest_profile(&["gui".to_string(), "--guest".to_string(), name.clone()])
                        .prepare_command
                ),
            );
        }
        if !self.message.is_empty() {
            ui.add_space(4.0);
            ui.label(&self.message);
        }
    }

    fn log_panel(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.heading("Serial log");
            ui.label(self.log_path.display().to_string());
            ui.label(format!("({} lines)", self.log.len()));
        });
        egui::ScrollArea::vertical()
            .stick_to_bottom(true)
            .auto_shrink([false, false])
            .show(ui, |ui| {
                if self.log.is_empty() {
                    ui.weak("no serial output yet");
                } else {
                    ui.add(
                        egui::Label::new(egui::RichText::new(self.log.join("\n")).monospace())
                            .wrap(),
                    );
                }
            });
    }
}

impl eframe::App for GuiApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        self.poll(Instant::now());
        // Keep polling worker verdicts/log while the window is idle.
        ctx.request_repaint_after(POLL_INTERVAL);

        egui::TopBottomPanel::top("status").show(ctx, |ui| self.status_bar(ui));
        egui::SidePanel::left("profiles")
            .default_width(270.0)
            .resizable(true)
            .show(ctx, |ui| self.profile_list(ui));
        egui::TopBottomPanel::bottom("log")
            .default_height(260.0)
            .resizable(true)
            .show(ctx, |ui| self.log_panel(ui));
        egui::CentralPanel::default().show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| self.settings_panel(ui));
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
            .with_inner_size([1100.0, 720.0])
            .with_min_inner_size([800.0, 500.0]),
        ..Default::default()
    };
    match eframe::run_native(
        "Zero Sail",
        native_options,
        Box::new(move |_cc| Ok(Box::new(app))),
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
