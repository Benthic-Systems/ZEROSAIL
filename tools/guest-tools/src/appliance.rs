//! `appliance` — Tier-1 appliance-boot guest tools for VinciOS.
//!
//! The appliance boots straight towards FGO (no lock screen / home
//! picker in the way). This module is the guest-side piece only:
//! status reporting, best-effort preparation, and launch. Wiring it
//! into the image with an init `.rc` trigger is a later step.
//!
//! Every Android mechanism reused here is the host supervisor's proven
//! one, run in-guest instead of over `adb shell`:
//!
//! - boot probe: `getprop sys.boot_completed` (`supervisor.rs`
//!   `wait_boot_completed`);
//! - keyguard state: `mShowingLockscreen=` in `dumpsys window
//!   windows` (`wait_keyguard_dismissed`, guest-side the full output
//!   is parsed instead of grepping);
//! - keyguard dismiss composite: the early-boot one in `fgo-test`
//!   (`wm dismiss-keyguard; input keyevent 82; svc power stayon true;
//!   input swipe 512 720 512 250 400`) for `prepare`, and the
//!   pre-launch one (same minus the stayon put) for `launch`, each
//!   followed by the bounded keyguard poll;
//! - HOME probe: `pm resolve-activity --brief -a
//!   android.intent.action.MAIN -c android.intent.category.HOME`
//!   (the supervisor's home-picker pre-seed probe);
//! - FGO presence: `pm path com.aniplex.fategrandorder`;
//! - launch: the supervisor default `monkey -p com.aniplex.fategrandorder
//!   -c android.intent.category.LAUNCHER 1`, replaced by the exact
//!   `am start -n com.aniplex.fategrandorder/jp.delightworks.Fgo.player.AndroidPlugin
//!   -e unity <ARGS>` only when a valid `--unity-extra` is given (an
//!   extra containing newline/CR/NUL is ignored in favour of monkey,
//!   exactly as the supervisor falls back).
//!
//! No lockscreen-disable `settings put` exists anywhere in the
//! supervisor/codebase (the only settings puts are the immersive-mode
//! seeds), so `prepare` deliberately does not invent one: it reports
//! the manual step instead.

use std::process::{Command, ExitCode};
use std::time::{Duration, Instant};

/// Supervisor's exact FGO package id (e.g. its `pm path` probe).
pub(crate) const FGO_PACKAGE: &str = "com.aniplex.fategrandorder";

/// Supervisor's exact FGO player component for the `-e unity` launch.
const FGO_COMPONENT: &str = "com.aniplex.fategrandorder/jp.delightworks.Fgo.player.AndroidPlugin";

const BOOT_PROP: &str = "sys.boot_completed";

/// Shown by `prepare` instead of inventing a lockscreen setting: the
/// codebase has no proven lockscreen-disable `settings put`.
const NO_LOCKSCREEN_SETTING: &str =
    "no proven lockscreen-disable setting in codebase \u{2014} manual step";

const USAGE: &str = "\
usage: zero-sail-guest-tools appliance <status|prepare|launch>
                                [--unity-extra ARGS]   (launch only)

Tier-1 appliance boot: report/prep/launch straight into FGO.

  appliance status   Print boot_completed (getprop sys.boot_completed),
                     keyguard state (mShowingLockscreen in dumpsys window
                     windows), the default HOME activity (pm
                     resolve-activity --brief -a android.intent.action.MAIN
                     -c android.intent.category.HOME) and whether the FGO
                     package is present (pm path com.aniplex.fategrandorder).
                     Exit 0 when a report is printed (individual values
                     may read no/unknown/absent); 2 on usage error.
  appliance prepare  Best-effort and idempotent: dismiss the keyguard
                     with the supervisor's boot composite (wm
                     dismiss-keyguard, MENU keyevent 82, svc power stayon
                     true, swipe up) and poll briefly for it to clear.
                     No lockscreen-disable setting is applied: none is
                     proven in the codebase, so that is reported as a
                     manual step. FGO presence is only reported, never
                     required, so prepare succeeds before the splits are
                     installed (first-run setup). Exit 0 after the
                     best-effort steps (step failures are reported, not
                     fatal); 2 on usage error.
  appliance launch [--unity-extra ARGS]
                     Launch FGO when its package is present: dismiss the
                     keyguard (supervisor pre-launch composite), then the
                     supervisor's default monkey launch. A valid
                     --unity-extra instead uses the supervisor's exact
                     am start -n <component> -e unity <ARGS>; an extra
                     containing newline/CR/NUL is ignored and monkey is
                     used, as in the supervisor.
                     Exit 0 launched; 1 probe/launch error; 2 FGO not
                     installed (prints 'copy splits and run setup') or
                     usage error.";

/// Supervisor's early-boot dismiss composite (`fgo-test`, after the
/// boot wait): `wm dismiss-keyguard; input keyevent 82; svc power
/// stayon true; input swipe 512 720 512 250 400`. Run step-by-step
/// in-guest; the supervisor's `;` chain also continued past failures.
const DISMISS_EARLY: &[&[&str]] = &[
    &["wm", "dismiss-keyguard"],
    &["input", "keyevent", "82"],
    &["svc", "power", "stayon", "true"],
    &["input", "swipe", "512", "720", "512", "250", "400"],
];

/// Supervisor's pre-launch dismiss composite (right before launch,
/// where the keyguard has re-locked during install; no stayon put):
/// `wm dismiss-keyguard; input keyevent 82; input swipe 512 720 512
/// 250 400`.
const DISMISS_PRE_LAUNCH: &[&[&str]] = &[
    &["wm", "dismiss-keyguard"],
    &["input", "keyevent", "82"],
    &["input", "swipe", "512", "720", "512", "250", "400"],
];

#[derive(Debug, PartialEq, Eq)]
enum ApplianceCmd {
    Status,
    Prepare,
    Launch { unity_extra: Option<String> },
}

fn parse_appliance_cmd(args: &[String]) -> Result<ApplianceCmd, String> {
    use crate::pcattr::split_flag;
    let verb = args
        .get(1)
        .ok_or_else(|| "appliance needs a subcommand (status|prepare|launch)".to_string())?;
    let rest = &args[2..];
    match verb.as_str() {
        "status" | "prepare" => {
            if let Some(extra) = rest.first() {
                return Err(format!(
                    "unexpected argument for appliance {verb}: {extra} \
                     (status/prepare take no arguments)"
                ));
            }
            Ok(if verb == "status" {
                ApplianceCmd::Status
            } else {
                ApplianceCmd::Prepare
            })
        }
        "launch" => {
            let mut unity_extra: Option<String> = None;
            let mut i = 0;
            while i < rest.len() {
                let (flag, inline) = split_flag(&rest[i]);
                match flag {
                    "--unity-extra" => {
                        let v = match inline {
                            Some(v) => v.to_string(),
                            None => {
                                let v = rest
                                    .get(i + 1)
                                    .ok_or_else(|| "--unity-extra needs a value".to_string())?;
                                i += 1;
                                v.clone()
                            }
                        };
                        unity_extra = Some(v);
                    }
                    f if f.starts_with("--") => return Err(format!("unrecognized argument: {f}")),
                    _ => {
                        return Err(format!(
                            "unexpected extra argument for appliance launch: {}",
                            rest[i]
                        ))
                    }
                }
                i += 1;
            }
            Ok(ApplianceCmd::Launch { unity_extra })
        }
        other => Err(format!(
            "unknown appliance subcommand {other:?} \
             (expected status|prepare|launch)"
        )),
    }
}

/// `sys.boot_completed` output: exactly `1` means booted (the
/// supervisor's poll treats anything else as not-yet).
fn boot_completed(output: &str) -> bool {
    output.trim() == "1"
}

/// Keyguard state classified from `dumpsys window windows` output,
/// on the supervisor's `mShowingLockscreen=` token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeyguardState {
    Showing,
    Dismissed,
    Unknown,
}

fn classify_keyguard(output: &str) -> KeyguardState {
    for line in output.lines() {
        if line.contains("mShowingLockscreen=true") {
            return KeyguardState::Showing;
        }
        if line.contains("mShowingLockscreen=false") {
            return KeyguardState::Dismissed;
        }
    }
    KeyguardState::Unknown
}

/// FGO install state from `pm path <package>` output: the package is
/// present iff at least one `package:` line lists an installed APK
/// (base or split). `None` output means the probe itself could not
/// run, which is distinct from absent.
#[derive(Debug, PartialEq, Eq)]
enum FgoPresence {
    Present(Vec<String>),
    Absent,
    Unknown,
}

fn fgo_presence(output: Option<&str>) -> FgoPresence {
    let Some(output) = output else {
        return FgoPresence::Unknown;
    };
    let paths: Vec<String> = output
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("package:"))
        .map(str::to_string)
        .collect();
    if paths.is_empty() {
        FgoPresence::Absent
    } else {
        FgoPresence::Present(paths)
    }
}

/// Default HOME activity parsed from `pm resolve-activity --brief`
/// output: the component is the whitespace-free line containing `/`
/// (the preceding summary line carries `isDefault=` instead).
#[derive(Debug, PartialEq, Eq)]
struct HomeActivity {
    component: Option<String>,
    is_default: Option<bool>,
}

fn parse_home_activity(output: &str) -> HomeActivity {
    let component = output
        .lines()
        .map(str::trim)
        .find(|l| l.contains('/') && !l.contains(char::is_whitespace))
        .map(str::to_string);
    let is_default = if output.contains("isDefault=true") {
        Some(true)
    } else if output.contains("isDefault=false") {
        Some(false)
    } else {
        None
    };
    HomeActivity {
        component,
        is_default,
    }
}

/// A value destined to become one argv token (the supervisor's
/// `--launch-unity-extra` goes through its shell quoting) must not
/// carry a line break or NUL.
fn valid_shell_value(v: &str) -> bool {
    !v.contains(['\n', '\r', '\0'])
}

/// How `launch` starts FGO, mirroring the supervisor: monkey by
/// default, the exact `am start -e unity` component only for a valid
/// `--unity-extra`, monkey again (with the extra ignored) for an
/// invalid one.
#[derive(Debug, PartialEq, Eq)]
enum LaunchMode {
    Monkey,
    AmStartUnity(String),
}

#[derive(Debug, PartialEq, Eq)]
struct LaunchPlan {
    mode: LaunchMode,
    /// A `--unity-extra` was supplied but rejected (newline/CR/NUL).
    ignored_unity_extra: bool,
}

fn choose_launch(unity_extra: Option<&str>) -> LaunchPlan {
    match unity_extra {
        None => LaunchPlan {
            mode: LaunchMode::Monkey,
            ignored_unity_extra: false,
        },
        Some(extra) if valid_shell_value(extra) => LaunchPlan {
            mode: LaunchMode::AmStartUnity(extra.to_string()),
            ignored_unity_extra: false,
        },
        Some(_) => LaunchPlan {
            mode: LaunchMode::Monkey,
            ignored_unity_extra: true,
        },
    }
}

/// The exact argv for a launch plan. Guest-side exec passes the unity
/// extra as ONE argv token directly (the supervisor single-quotes it
/// into its adb shell string to reach the same single token).
fn launch_argv(plan: &LaunchPlan) -> Vec<String> {
    match &plan.mode {
        LaunchMode::Monkey => [
            "monkey",
            "-p",
            FGO_PACKAGE,
            "-c",
            "android.intent.category.LAUNCHER",
            "1",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect(),
        LaunchMode::AmStartUnity(extra) => vec![
            "am".to_string(),
            "start".to_string(),
            "-n".to_string(),
            FGO_COMPONENT.to_string(),
            "-e".to_string(),
            "unity".to_string(),
            extra.clone(),
        ],
    }
}

/// Raw probe outputs for `status` (`None` = the probe binary could
/// not be executed at all, reported as unknown rather than absent).
struct ProbeOutputs {
    boot: Option<String>,
    window: Option<String>,
    home: Option<String>,
    fgo_path: Option<String>,
}

fn collect_probes() -> ProbeOutputs {
    ProbeOutputs {
        boot: capture("getprop", &[BOOT_PROP]),
        window: capture("dumpsys", &["window", "windows"]),
        home: capture(
            "pm",
            &[
                "resolve-activity",
                "--brief",
                "-a",
                "android.intent.action.MAIN",
                "-c",
                "android.intent.category.HOME",
            ],
        ),
        fgo_path: capture("pm", &["path", FGO_PACKAGE]),
    }
}

fn keyguard_line(output: Option<&str>) -> String {
    match output {
        None => "keyguard: unknown (dumpsys window windows could not run)".to_string(),
        Some(out) => match classify_keyguard(out) {
            KeyguardState::Showing => "keyguard: showing (mShowingLockscreen=true)".to_string(),
            KeyguardState::Dismissed => {
                "keyguard: dismissed (mShowingLockscreen=false)".to_string()
            }
            KeyguardState::Unknown => {
                "keyguard: unknown (no mShowingLockscreen in dumpsys window windows)".to_string()
            }
        },
    }
}

fn fgo_line(output: Option<&str>) -> String {
    match fgo_presence(output) {
        FgoPresence::Present(paths) => format!(
            "fgo_package: present ({FGO_PACKAGE}; {} path(s): {})",
            paths.len(),
            paths.join(", ")
        ),
        FgoPresence::Absent => {
            format!("fgo_package: absent ({FGO_PACKAGE}; pm path returned no package: lines)")
        }
        FgoPresence::Unknown => {
            format!("fgo_package: unknown ({FGO_PACKAGE}; pm path could not run)")
        }
    }
}

/// The human-readable `status` report from raw probe outputs.
fn format_status(p: &ProbeOutputs) -> String {
    let boot_line = match &p.boot {
        None => format!("boot_completed: unknown (getprop {BOOT_PROP} could not run)"),
        Some(out) if boot_completed(out) => {
            format!("boot_completed: yes ({BOOT_PROP}=1)")
        }
        Some(out) => format!("boot_completed: no ({BOOT_PROP}={:?})", out.trim()),
    };
    let home_line = match &p.home {
        None => "home: unknown (pm resolve-activity could not run)".to_string(),
        Some(out) => {
            let home = parse_home_activity(out);
            match (home.component, home.is_default) {
                (Some(c), Some(d)) => format!("home: {c} (isDefault={d})"),
                (Some(c), None) => format!("home: {c}"),
                (None, _) => {
                    "home: none found (no HOME activity in pm resolve-activity)".to_string()
                }
            }
        }
    };
    [
        boot_line,
        keyguard_line(p.window.as_deref()),
        home_line,
        fgo_line(p.fgo_path.as_deref()),
    ]
    .join("\n")
}

/// Run a guest command, returning stdout lossily (`None` on spawn
/// failure; the child's exit status is the caller's to ignore here).
fn capture(program: &str, args: &[&str]) -> Option<String> {
    let o = Command::new(program).args(args).output().ok()?;
    Some(String::from_utf8_lossy(&o.stdout).into_owned())
}

/// Run a guest command, returning its full output.
fn run_argv(argv: &[String]) -> std::io::Result<std::process::Output> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty argv"))?;
    Command::new(program).args(args).output()
}

/// Issue every step of a supervisor dismiss composite, continuing
/// past failures like the supervisor's `;` chain. Reports whether
/// every step ran successfully; callers stay best-effort regardless.
fn dismiss_keyguard(steps: &[&[&str]]) -> bool {
    let mut all_ok = true;
    for argv in steps {
        let owned: Vec<String> = argv.iter().map(|s| s.to_string()).collect();
        match run_argv(&owned) {
            Ok(o) if o.status.success() => {}
            Ok(o) => {
                all_ok = false;
                eprintln!(
                    "appliance: dismiss step {} exited {} (best-effort, continuing)",
                    argv.join(" "),
                    o.status
                );
            }
            Err(e) => {
                all_ok = false;
                eprintln!(
                    "appliance: dismiss step {} failed: {e} (best-effort, continuing)",
                    argv.join(" ")
                );
            }
        }
    }
    all_ok
}

/// Guest-side `wait_keyguard_dismissed`: poll `dumpsys window
/// windows` every 500 ms until the keyguard reads dismissed or the
/// budget expires, returning the last classification.
fn wait_keyguard_dismissed(budget: Duration) -> KeyguardState {
    let deadline = Instant::now() + budget;
    let mut state = KeyguardState::Unknown;
    loop {
        if let Some(out) = capture("dumpsys", &["window", "windows"]) {
            state = classify_keyguard(&out);
            if state == KeyguardState::Dismissed {
                return state;
            }
        }
        let now = Instant::now();
        if now >= deadline {
            return state;
        }
        let remaining = deadline - now;
        std::thread::sleep(Duration::from_millis(500).min(remaining));
    }
}

fn run_status() -> ExitCode {
    println!("appliance status");
    println!("{}", format_status(&collect_probes()));
    ExitCode::SUCCESS
}

fn run_prepare() -> ExitCode {
    println!("appliance prepare: dismissing keyguard (supervisor boot composite)");
    // Best-effort by design: every step failure is reported above and
    // preparation continues; the first-run setup flow must not fail
    // here (in particular not because FGO is absent).
    let _ = dismiss_keyguard(DISMISS_EARLY);
    let state = wait_keyguard_dismissed(Duration::from_secs(3));
    println!(
        "keyguard: {} after dismiss (best-effort)",
        match state {
            KeyguardState::Showing => "showing",
            KeyguardState::Dismissed => "dismissed",
            KeyguardState::Unknown => "unknown",
        }
    );
    println!("lockscreen-disable setting: skipped \u{2014} {NO_LOCKSCREEN_SETTING}");
    match fgo_presence(capture("pm", &["path", FGO_PACKAGE]).as_deref()) {
        FgoPresence::Present(paths) => {
            println!(
                "fgo_package: present ({FGO_PACKAGE}; {} path(s))",
                paths.len()
            )
        }
        FgoPresence::Absent => {
            println!("FGO not installed \u{2014} copy splits and run setup (prepare continues)");
        }
        FgoPresence::Unknown => {
            println!("fgo_package: unknown ({FGO_PACKAGE}; pm path could not run)");
        }
    }
    println!("appliance prepare: done (best-effort)");
    ExitCode::SUCCESS
}

fn run_launch(unity_extra: Option<String>) -> ExitCode {
    let presence = fgo_presence(capture("pm", &["path", FGO_PACKAGE]).as_deref());
    let paths = match presence {
        FgoPresence::Present(paths) => paths,
        FgoPresence::Absent => {
            println!("FGO not installed \u{2014} copy splits and run setup");
            return ExitCode::from(2);
        }
        FgoPresence::Unknown => {
            eprintln!("appliance launch: could not probe {FGO_PACKAGE} (pm path could not run)");
            return ExitCode::FAILURE;
        }
    };
    println!(
        "appliance launch: {FGO_PACKAGE} present ({} path(s))",
        paths.len()
    );
    // Unlock again right before launch (the keyguard re-locks), then
    // the supervisor's bounded wait, exactly as before its launch.
    let _ = dismiss_keyguard(DISMISS_PRE_LAUNCH);
    let _ = wait_keyguard_dismissed(Duration::from_secs(2));
    let plan = choose_launch(unity_extra.as_deref());
    if plan.ignored_unity_extra {
        println!("ignoring --unity-extra (contains newline/CR/NUL); using monkey launch");
    }
    let argv = launch_argv(&plan);
    let shown_extra = match &plan.mode {
        LaunchMode::Monkey => "monkey".to_string(),
        LaunchMode::AmStartUnity(extra) => format!("am start -e unity {extra}"),
    };
    println!("appliance launch: launching FGO via {shown_extra}");
    match run_argv(&argv) {
        Ok(o) => {
            let text = String::from_utf8_lossy(&o.stdout);
            let err = String::from_utf8_lossy(&o.stderr);
            for chunk in [text.trim(), err.trim()] {
                if !chunk.is_empty() {
                    println!("{chunk}");
                }
            }
            if o.status.success() {
                ExitCode::SUCCESS
            } else {
                eprintln!("appliance launch: {} exited {}", argv.join(" "), o.status);
                ExitCode::FAILURE
            }
        }
        Err(e) => {
            eprintln!("appliance launch: {} failed: {e}", argv.join(" "));
            ExitCode::FAILURE
        }
    }
}

pub fn run(args: &[String]) -> ExitCode {
    if args.len() < 2 || args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let cmd = match parse_appliance_cmd(args) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("appliance: {e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match cmd {
        ApplianceCmd::Status => run_status(),
        ApplianceCmd::Prepare => run_prepare(),
        ApplianceCmd::Launch { unity_extra } => run_launch(unity_extra),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn argv(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn boot_completed_is_exactly_one() {
        assert!(boot_completed("1"));
        assert!(boot_completed("1\n"));
        assert!(boot_completed(" 1 \r\n"));
        assert!(!boot_completed("0"));
        assert!(!boot_completed(""));
        assert!(!boot_completed("true"));
        assert!(!boot_completed("10"));
    }

    #[test]
    fn keyguard_classifies_on_showing_lockscreen_token() {
        assert_eq!(
            classify_keyguard("  mShowingLockscreen=true mShowingDream=false\n"),
            KeyguardState::Showing
        );
        assert_eq!(
            classify_keyguard("mShowingLockscreen=false\n"),
            KeyguardState::Dismissed
        );
        // First token wins when a dump carries both windows.
        assert_eq!(
            classify_keyguard("mShowingLockscreen=false\nmShowingLockscreen=true\n"),
            KeyguardState::Dismissed
        );
        // A guest whose dumpsys lacks the field stays unknown (the
        // supervisor's poll likewise just expires its budget).
        assert_eq!(
            classify_keyguard("mCurrentFocus=Window{abc}\n"),
            KeyguardState::Unknown
        );
        assert_eq!(classify_keyguard(""), KeyguardState::Unknown);
    }

    #[test]
    fn fgo_presence_reads_pm_path_lines() {
        let out = "package:/data/app/com.aniplex.fategrandorder/base.apk\n\
                   package:/data/app/com.aniplex.fategrandorder/split_config.arm64.apk\n";
        assert_eq!(
            fgo_presence(Some(out)),
            FgoPresence::Present(vec![
                "package:/data/app/com.aniplex.fategrandorder/base.apk".to_string(),
                "package:/data/app/com.aniplex.fategrandorder/split_config.arm64.apk".to_string(),
            ])
        );
        assert_eq!(fgo_presence(Some("")), FgoPresence::Absent);
        assert_eq!(
            fgo_presence(Some("Unable to find package: com.aniplex.fategrandorder\n")),
            FgoPresence::Absent
        );
        assert_eq!(fgo_presence(Some("garbage\n")), FgoPresence::Absent);
        // CRLF line endings from a guest shell still parse.
        assert_eq!(
            fgo_presence(Some("package:/data/app/x/base.apk\r\n")),
            FgoPresence::Present(vec!["package:/data/app/x/base.apk".to_string()])
        );
        // Probe could not run at all: unknown, not absent.
        assert_eq!(fgo_presence(None), FgoPresence::Unknown);
    }

    #[test]
    fn home_activity_parses_brief_resolve_output() {
        let out = "priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=true\n\
                   com.android.launcher3/.Launcher\n";
        assert_eq!(
            parse_home_activity(out),
            HomeActivity {
                component: Some("com.android.launcher3/.Launcher".to_string()),
                is_default: Some(true),
            }
        );
        let out = "priority=0 preferredOrder=0 match=0x108000 specificIndex=-1 isDefault=false\n\
                   com.android.taskbar/.HomeActivity\n";
        assert_eq!(
            parse_home_activity(out).component.as_deref(),
            Some("com.android.taskbar/.HomeActivity")
        );
        assert_eq!(parse_home_activity(out).is_default, Some(false));
        assert_eq!(
            parse_home_activity("No Activity found\n"),
            HomeActivity {
                component: None,
                is_default: None,
            }
        );
        assert_eq!(parse_home_activity("").component, None);
    }

    #[test]
    fn launch_choice_mirrors_supervisor_monkey_and_am_start() {
        // Default: monkey (supervisor's non-extra path).
        assert_eq!(
            choose_launch(None),
            LaunchPlan {
                mode: LaunchMode::Monkey,
                ignored_unity_extra: false,
            }
        );
        // Valid extra: exact am-start component with the unity extra.
        assert_eq!(
            choose_launch(Some("ARGS")),
            LaunchPlan {
                mode: LaunchMode::AmStartUnity("ARGS".to_string()),
                ignored_unity_extra: false,
            }
        );
        // Invalid extra (newline/CR/NUL): ignored, monkey fallback.
        for bad in ["a\nb", "a\rb", "a\0b"] {
            let plan = choose_launch(Some(bad));
            assert_eq!(plan.mode, LaunchMode::Monkey, "extra {bad:?}");
            assert!(plan.ignored_unity_extra, "extra {bad:?}");
        }
        assert!(valid_shell_value("plain args here"));
        assert!(!valid_shell_value("a\nb"));
        assert!(!valid_shell_value("a\0b"));
    }

    #[test]
    fn launch_argv_is_supervisors_exact_commands() {
        let monkey = launch_argv(&choose_launch(None));
        assert_eq!(
            monkey,
            argv(&[
                "monkey",
                "-p",
                "com.aniplex.fategrandorder",
                "-c",
                "android.intent.category.LAUNCHER",
                "1",
            ])
        );
        // The unity extra stays ONE argv token, spaces/quotes and all.
        let am = launch_argv(&choose_launch(Some("-force-glcore \"on\" 'x'")));
        assert_eq!(
            am,
            vec![
                "am".to_string(),
                "start".to_string(),
                "-n".to_string(),
                "com.aniplex.fategrandorder/jp.delightworks.Fgo.player.AndroidPlugin".to_string(),
                "-e".to_string(),
                "unity".to_string(),
                "-force-glcore \"on\" 'x'".to_string(),
            ]
        );
        assert_eq!(FGO_COMPONENT, am[3]);
    }

    #[test]
    fn dismiss_composites_match_supervisor_tokens() {
        assert_eq!(
            DISMISS_EARLY,
            &[
                &["wm", "dismiss-keyguard"][..],
                &["input", "keyevent", "82"][..],
                &["svc", "power", "stayon", "true"][..],
                &["input", "swipe", "512", "720", "512", "250", "400"][..],
            ][..]
        );
        // Pre-launch is the same composite minus the stayon put.
        assert_eq!(
            DISMISS_PRE_LAUNCH,
            &[
                &["wm", "dismiss-keyguard"][..],
                &["input", "keyevent", "82"][..],
                &["input", "swipe", "512", "720", "512", "250", "400"][..],
            ][..]
        );
    }

    #[test]
    fn parse_subcommands_and_unity_extra_forms() {
        assert_eq!(
            parse_appliance_cmd(&argv(&["appliance", "status"])).unwrap(),
            ApplianceCmd::Status
        );
        assert_eq!(
            parse_appliance_cmd(&argv(&["appliance", "prepare"])).unwrap(),
            ApplianceCmd::Prepare
        );
        assert_eq!(
            parse_appliance_cmd(&argv(&["appliance", "launch"])).unwrap(),
            ApplianceCmd::Launch { unity_extra: None }
        );
        assert_eq!(
            parse_appliance_cmd(&argv(&["appliance", "launch", "--unity-extra", "A B"])).unwrap(),
            ApplianceCmd::Launch {
                unity_extra: Some("A B".to_string()),
            }
        );
        assert_eq!(
            parse_appliance_cmd(&argv(&["appliance", "launch", "--unity-extra=A=B"])).unwrap(),
            ApplianceCmd::Launch {
                unity_extra: Some("A=B".to_string()),
            }
        );
        for bad in [
            argv(&["appliance"]),
            argv(&["appliance", "bogus"]),
            argv(&["appliance", "status", "extra"]),
            argv(&["appliance", "prepare", "--unity-extra", "x"]),
            argv(&["appliance", "launch", "positional"]),
            argv(&["appliance", "launch", "--bogus"]),
            argv(&["appliance", "launch", "--unity-extra"]),
        ] {
            assert!(parse_appliance_cmd(&bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn format_status_reports_each_field() {
        let p = ProbeOutputs {
            boot: Some("1\n".to_string()),
            window: Some("mShowingLockscreen=false\n".to_string()),
            home: Some("isDefault=true\ncom.android.launcher3/.Launcher\n".to_string()),
            fgo_path: Some("package:/data/app/x/base.apk\n".to_string()),
        };
        let report = format_status(&p);
        assert!(
            report.contains("boot_completed: yes (sys.boot_completed=1)"),
            "{report}"
        );
        assert!(report.contains("keyguard: dismissed"), "{report}");
        assert!(
            report.contains("home: com.android.launcher3/.Launcher (isDefault=true)"),
            "{report}"
        );
        assert!(report.contains("fgo_package: present"), "{report}");
        assert!(report.contains("package:/data/app/x/base.apk"), "{report}");

        let p = ProbeOutputs {
            boot: Some(String::new()),
            window: Some("no token here\n".to_string()),
            home: Some("No Activity found\n".to_string()),
            fgo_path: Some(String::new()),
        };
        let report = format_status(&p);
        assert!(report.contains("boot_completed: no"), "{report}");
        assert!(report.contains("keyguard: unknown"), "{report}");
        assert!(report.contains("home: none found"), "{report}");
        assert!(report.contains("fgo_package: absent"), "{report}");

        // Probes that could not run read unknown, never absent/no.
        let p = ProbeOutputs {
            boot: None,
            window: None,
            home: None,
            fgo_path: None,
        };
        let report = format_status(&p);
        assert!(report.contains("boot_completed: unknown"), "{report}");
        assert!(report.contains("keyguard: unknown"), "{report}");
        assert!(report.contains("home: unknown"), "{report}");
        assert!(report.contains("fgo_package: unknown"), "{report}");
    }

    #[test]
    fn usage_documents_exit_codes_and_absent_fgo() {
        assert!(USAGE.contains("appliance status"));
        assert!(USAGE.contains("appliance prepare"));
        assert!(USAGE.contains("appliance launch"));
        assert!(USAGE.contains("copy splits and run setup"));
        assert!(USAGE.contains("Exit 0 launched; 1 probe/launch error; 2"));
        assert!(NO_LOCKSCREEN_SETTING.contains("manual step"));
    }
}
