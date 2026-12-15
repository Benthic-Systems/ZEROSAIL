//! Host-side mouse→touch bridge (`zero-sail bridge`).
//!
//! A `WH_MOUSE_LL` hook swallows mouse button/wheel events inside the QEMU
//! window's client rect, so QEMU/SDL never sees the click, never engages its
//! pointer grab and never warps the cursor to the window center. The bridge
//! reads the true cursor position from the hook, maps client pixels to guest
//! pixels via `adb shell wm size` (override-aware), and injects
//! `adb shell input touchscreen tap`/`swipe`: quick tap, drag-swipe, timed hold
//! (>= 400 ms), wheel-fling scroll, plus click-to-focus (Alt +
//! `SetForegroundWindow`). Motion events pass through, so the user aims
//! freely. Injected (synthetic) clicks are classified at the press point by
//! duration alone, so concurrent physical cursor motion cannot turn a
//! synthetic tap into a drag.
//!
//! The gesture/wheel/mapping math at the top is platform-independent and
//! unit-tested; the Win32 hook, message pump, adb plumbing and window
//! tracking live in `mod win` (`cfg(windows)`).

// Most helpers below are used only by the Windows implementation
// or by unit tests; do not flag them as dead code on other hosts.
#![cfg_attr(not(windows), allow(dead_code))]

use std::path::PathBuf;
use std::process::ExitCode;
use std::time::Duration;

// ---------------------------------------------------------------- constants
//
// Fixed semantics carried over from the PowerShell bridge. Every threshold
// is mirrored by a unit test below (the 13 wheel-math checks from
// target/wheel-math-check.ps1 plus the tap/hold/drag/scroll cases).

/// Guest pixels of movement that turn a press+release into a drag-swipe.
pub const TAP_MOVE_THRESHOLD: i32 = 8;
/// A motionless press held at least this long becomes a long-press.
pub const HOLD_MIN_MS: i64 = 400;
/// Long-press duration clamp (adb same-point swipe).
pub const HOLD_MAX_MS: i64 = 3000;
/// Drag-swipe duration clamp.
pub const DRAG_MIN_MS: i64 = 30;
pub const DRAG_MAX_MS: i64 = 2000;
/// A press that never paired must not consume an unrelated release.
pub const STALE_PRESS_MS: i64 = 5000;
/// One wheel notch in `MSLLHOOKSTRUCT.mouseData` units.
pub const SCROLL_UNIT: i32 = 120;
/// Touch-fling distance per wheel notch.
pub const SCROLL_PX_PER_NOTCH: f64 = 240.0;
/// Touch-fling duration per wheel notch (constant velocity ~0.48 px/ms).
pub const SCROLL_MS_PER_NOTCH: i64 = 250;
pub const SCROLL_MS_MIN: i64 = 250;
pub const SCROLL_MS_MAX: i64 = 600;
/// Idle debounce after the last notch: a fast wheel burst coalesces into
/// ONE fling instead of overlapping swipes.
pub const SCROLL_IDLE_MS: i64 = 100;
/// I-08: idle after which even sub-notch wheel residue flushes (with
/// proportional distance) instead of stranding forever until topped up to
/// a full notch. Longer than `SCROLL_IDLE_MS` so hi-res/trackpad deltas
/// still coalesce into one small slide.
pub const SCROLL_PARTIAL_IDLE_MS: i64 = 500;
/// Heartbeat / hook-watchdog period.
pub const HEARTBEAT_MS: i64 = 15000;
/// I-03: cadence for re-querying the guest size off the pump thread.
pub const GUEST_REFRESH_MS: i64 = 30_000;
/// Throttle for the per-tick window re-find.
pub const WINDOW_REFIND_MS: i64 = 1000;
/// Patient-startup budget for `adb connect` + `wm size`.
pub const ADB_WAIT_S: u64 = 300;
pub const ADB_CONNECT_EVERY_S: u64 = 10;
pub const ADB_SIZE_POLL_S: u64 = 2;
/// I-01: while waiting for the guest size, re-check for a pre-bridge
/// pointer grab at most this often (aligned with `WINDOW_REFIND_MS`).
pub const STARTUP_GRAB_RECHECK_MS: i64 = 1000;
/// Single-instance guard (per-session, no admin rights needed).
pub const MUTEX_NAME: &str = "Local\\zero-sail-mouse-bridge";
/// P2-13: a detached adb child still running this long after spawn is
/// presumed hung against a dead/slow guest (`adb input` settles in ~1 s)
/// and is killed + reaped instead of accumulating until the bridge exits.
pub const ADB_DETACH_TIMEOUT: Duration = Duration::from_secs(10);
/// P2-13: hard cap on tracked detached adb children; spawning past it
/// kills + reaps the oldest, so a scroll burst can never grow the set
/// (or the host process table) without bound.
pub const ADB_DETACH_MAX_CHILDREN: usize = 64;
/// I-10: bound of the ordered executor's queue into the persistent
/// shell writer thread. Taps and swipes both enqueue here (`try_send`,
/// never blocking the pump); a full queue falls back to a detached adb
/// child (P2-13-bounded), which is the only path that can reorder.
pub const ADB_SHELL_QUEUE_CAPACITY: usize = 8;
/// F-01: bound for every startup adb probe (`adb connect`, `wm size`). A
/// hung `adb connect` previously used `status()` with no deadline at all,
/// freezing the WH_MOUSE_LL pump thread indefinitely.
pub const ADB_STARTUP_PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// F-01: overall deadline for the startup worker that runs connect+size.
/// Slightly above the two internally-bounded calls (10 s + 10 s) so the
/// pump-side wait never abandons a call that is about to return.
pub const ADB_STARTUP_WORKER_DEADLINE: Duration = Duration::from_secs(25);
/// F-02/F-03: how long shutdown waits for a helper thread before it
/// deliberately abandons it, bounding worst-case shutdown latency.
pub const HELPER_JOIN_TIMEOUT: Duration = Duration::from_secs(2);

// ------------------------------------- bounded waits / guards (unit-tested)

/// Per-slice decision for the F-01 startup worker-wait loop. Abort wins
/// over a delivered result: a Ctrl+C/WM_QUIT during the wait must still
/// stop the bridge. A finished worker is delivered, an expired deadline
/// is treated as a failed probe, otherwise the loop keeps pumping.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PumpWaitDecision {
    Continue,
    Deliver,
    Abort,
    Expire,
}

pub fn pump_wait_decision(
    worker_finished: bool,
    wm_quit: bool,
    stop: bool,
    deadline_reached: bool,
) -> PumpWaitDecision {
    if wm_quit || stop {
        PumpWaitDecision::Abort
    } else if worker_finished {
        PumpWaitDecision::Deliver
    } else if deadline_reached {
        PumpWaitDecision::Expire
    } else {
        PumpWaitDecision::Continue
    }
}

/// Poll result for a bounded helper-thread join (F-02/F-03).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JoinPoll {
    Wait,
    Join,
    Detach,
}

pub fn join_poll(is_finished: bool, deadline_reached: bool) -> JoinPoll {
    if is_finished {
        JoinPoll::Join
    } else if deadline_reached {
        JoinPoll::Detach
    } else {
        JoinPoll::Wait
    }
}

/// Join `thread` if it finishes within `timeout`, otherwise deliberately
/// detach it by dropping the handle. Never blocks shutdown forever
/// (F-02/F-03). Returns true when joined, false when abandoned.
///
/// Worst case when abandoned: a helper blocked in a wedged adb write or
/// shell query lives until that I/O unblocks or the process exits; a
/// bounded shutdown is preferable to an unbounded `join()` hang.
pub fn bounded_join(thread: std::thread::JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        match join_poll(thread.is_finished(), std::time::Instant::now() >= deadline) {
            JoinPoll::Join => {
                let _ = thread.join();
                return true;
            }
            JoinPoll::Detach => return false,
            JoinPoll::Wait => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// F-04: build the ambiguous-QEMU-window warning, or `None` for 0/1
/// matches. Titles are passed in enumeration order so "first" is exactly
/// the deterministic target the bridge keeps.
pub fn multiple_qemu_window_warning(titles: &[String], pattern: &str) -> Option<String> {
    if titles.len() <= 1 {
        return None;
    }
    let all = titles
        .iter()
        .map(|t| format!("'{}'", t))
        .collect::<Vec<_>>()
        .join(", ");
    Some(format!(
        "{} QEMU windows match '{}'; using first: '{}' (all: {})",
        titles.len(),
        pattern,
        titles[0],
        all
    ))
}

// ------------------------------------------------- pure math (unit-tested)

/// Signed wheel delta: the HIGH word of `mouseData` (the low word is key
/// state and always reads 0). `0x0078_0000` = +120 (wheel up),
/// `0xFF88_0000` = -120 (wheel down).
pub fn wheel_delta(mouse_data: u32) -> i32 {
    (((mouse_data >> 16) & 0xFFFF) as u16 as i16) as i32
}

/// Elapsed milliseconds between two monotonic readings (never negative for
/// a monotonic clock). The Rust port uses `Instant`, which is monotonic and
/// wrap-free on every host - the PS 5.1 `TickCount64` hole cannot exist here.
pub fn since_ms(now: i64, then: i64) -> i64 {
    now - then
}

/// Press→release duration from the hook's 32-bit millisecond timestamps.
/// `time` is ms-since-boot truncated to `u32`, so the raw difference can go
/// negative across the 49.7-day wrap; add the modulus back in that case.
pub fn wrap_duration_ms(release: u32, press: u32) -> i64 {
    let mut d = i64::from(release) - i64::from(press);
    if d < 0 {
        d += 1 << 32;
    }
    d
}

/// A completed press/release gesture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Gesture {
    /// Quick press+release in place → `adb shell input touchscreen tap`.
    Tap,
    /// Press, move >= 8 guest px, release → `adb shell input touchscreen swipe start end dur`.
    Drag { dur_ms: i64 },
    /// Press, >= 400 ms in place, release → timed same-point swipe.
    Hold { dur_ms: i64 },
}

/// Chebyshev distance between two guest points, in guest pixels (I-07):
/// the larger of the axis moves, so the tap/drag threshold has the same
/// guest meaning at any window size.
pub fn guest_move_distance(a: (i32, i32), b: (i32, i32)) -> i32 {
    (b.0 - a.0).abs().max((b.1 - a.1).abs())
}

/// Classify a completed press/release. `moved_guest_px` is the Chebyshev
/// distance between press and release in GUEST pixels; `dur_ms` the
/// (wrap-corrected) hold time. Returns `None` for a stale press (>5 s).
pub fn classify_gesture(moved_guest_px: i32, dur_ms: i64) -> Option<Gesture> {
    if !(0..=STALE_PRESS_MS).contains(&dur_ms) {
        return None;
    }
    if moved_guest_px >= TAP_MOVE_THRESHOLD {
        Some(Gesture::Drag {
            dur_ms: dur_ms.clamp(DRAG_MIN_MS, DRAG_MAX_MS),
        })
    } else if dur_ms >= HOLD_MIN_MS {
        Some(Gesture::Hold {
            dur_ms: dur_ms.clamp(HOLD_MIN_MS, HOLD_MAX_MS),
        })
    } else {
        Some(Gesture::Tap)
    }
}

/// Raw bit values of `MSLLHOOKSTRUCT.flags` that mark a low-level mouse
/// event as synthetic: `LLMHF_INJECTED` (SendInput/mouse_event) and
/// `LLMHF_LOWER_IL_INJECTED` (injected from a lower integrity level). Kept
/// as plain constants so the decoder stays platform-independent/testable.
pub const LLMHF_INJECTED_BITS: u32 = 0x1;
pub const LLMHF_LOWER_IL_INJECTED_BITS: u32 = 0x2;

/// True iff a `WH_MOUSE_LL` event was injected rather than produced by a
/// physical device. Either injected bit is sufficient.
pub fn hook_flags_injected(flags: u32) -> bool {
    flags & (LLMHF_INJECTED_BITS | LLMHF_LOWER_IL_INJECTED_BITS) != 0
}

/// Resolve which provenance governs a completed press/release pair.
///
/// The press is the gesture origin, so its injected bit alone selects the
/// classification mode. The release bit is deliberately ignored here: a
/// mismatched pair (e.g. injected press + physical release, or the reverse)
/// is inherently ambiguous, and resolving it by the press keeps the result
/// deterministic while leaving purely physical input byte-for-byte
/// unchanged. In particular, a synthetic release can never turn a physical
/// press into an injected tap, nor can a physical release turn an injected
/// press into a drag.
pub fn pair_injected(press_injected: bool, _release_injected: bool) -> bool {
    press_injected
}

/// Inputs to [`classify_press_release`]: a completed press/release pair
/// already mapped into guest coordinates by the pump.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GestureInput {
    /// Guest point frozen at press time (the gesture origin).
    pub press: (i32, i32),
    /// Guest point observed at release time (falls back to `press`).
    pub release: (i32, i32),
    /// Wrap-corrected press→release duration in ms.
    pub dur_ms: i64,
    /// Resolved provenance from [`pair_injected`] (press decides).
    pub injected: bool,
}

/// Classify a completed press/release pair, with injected clicks anchored
/// at the press point.
///
/// * Physical (`injected == false`): the Chebyshev distance between the
///   press and release guest points drives the decision, exactly as
///   [`classify_gesture`] always has. No on-screen change.
/// * Injected (`injected == true`): the gesture is driver-controlled.
///   `mouse_event`/`SendInput` synthesise the button pair, but genuine host
///   mouse motion still passes through the hook, so the cursor can drift
///   far between the synthetic press and release even though the driver
///   never meant to drag. The release point is therefore ignored: the
///   gesture is anchored at the press point and classified by duration
///   alone (quick → Tap, >= 400 ms → Hold).
///
/// A driver-driven synthetic drag is deliberately NOT inferred from the
/// release displacement: that displacement is indistinguishable from the
/// physical drift that caused this bug, so treating it as a drag would
/// reintroduce the misclassification. Callers that need a guest swipe
/// should drive it through adb/their own touch injection instead.
pub fn classify_press_release(input: GestureInput) -> Option<Gesture> {
    let moved = if input.injected {
        0
    } else {
        guest_move_distance(input.press, input.release)
    };
    classify_gesture(moved, input.dur_ms)
}

/// What to do with one `WM_LBUTTONUP` at the hook (I-04).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReleaseDecision {
    /// Swallow the release and queue it for the pump: an inside release
    /// (legacy behaviour, preserved) or an outside release while a press
    /// is outstanding (recovered; the pump's mapper clamps the outside
    /// point to the nearest guest edge instead of dangling the press).
    Queue,
    /// Let the release pass down the hook chain untouched: an outside
    /// release with no swallowed press outstanding belongs to whatever
    /// window actually owns the click.
    Pass,
}

/// Pure hook-side release decision (I-04): queue inside releases as
/// before; queue an outside release only while a press is outstanding,
/// otherwise pass it through.
pub fn release_decision(press_outstanding: bool, inside: bool) -> ReleaseDecision {
    if inside || press_outstanding {
        ReleaseDecision::Queue
    } else {
        ReleaseDecision::Pass
    }
}

/// Whether the heartbeat must cancel a dangling pump press (I-04
/// backstop): a press is still stored but the left button is physically
/// up, so its release was seen by neither the inside path nor the
/// outside-release queue (e.g. a silently removed hook, Alt-Tab or a
/// secure-desktop transition mid-press). A legitimately long hold
/// (button still down) is never cancelled here.
pub fn dangling_press_cancelled(has_press: bool, physically_down: bool) -> bool {
    has_press && !physically_down
}

/// Shared axis math for [`scroll_fling`] / [`scroll_fling_x`]: target =
/// start + round(notches * px-per-notch), clamped to the guest axis;
/// duration truncates notches to an integer first, exactly like the
/// shipped PowerShell (`[int][Math]::Abs($notches) * 250`, clamped
/// 250..600). A sub-notch batch therefore slides proportionally over the
/// 250 ms floor (I-08 partial flush: a slow small slide, by design).
fn fling_axis(notches: f64, start: i32, guest_len: i32) -> (i32, i64) {
    let d = (notches * SCROLL_PX_PER_NOTCH).round() as i32;
    let max = guest_len.saturating_sub(1).max(0);
    let end = (start + d).clamp(0, max);
    let whole = notches.abs() as i64;
    let dur = (whole * SCROLL_MS_PER_NOTCH).clamp(SCROLL_MS_MIN, SCROLL_MS_MAX);
    (end, dur)
}

/// Wheel-fling target and duration for `notches` (signed; wheel down is
/// negative = finger up = `gy` decreases).
pub fn scroll_fling(notches: f64, gy: i32, guest_h: i32) -> (i32, i64) {
    fling_axis(notches, gy, guest_h)
}

/// Horizontal wheel-fling mirror of [`scroll_fling`] for
/// `WM_MOUSEHWHEEL` (I-08): tilt right is positive and increases `gx`
/// (finger swipes right), tilt left decreases it; distance, guest-edge
/// clamp and duration are identical to the vertical axis.
pub fn scroll_fling_x(notches: f64, gx: i32, guest_w: i32) -> (i32, i64) {
    fling_axis(notches, gx, guest_w)
}

/// Whether the accumulated wheel batch should flush now (I-08): a full
/// notch flushes after the `SCROLL_IDLE_MS` debounce; sub-notch residue
/// (hi-res / precision-wheel deltas below one notch, which previously
/// stranded forever until topped up) flushes after the longer
/// `SCROLL_PARTIAL_IDLE_MS` idle. A zero accumulation (opposite nudges
/// cancelling) never flushes.
pub fn scroll_ready(accum: i32, dirty: bool, last_tick: i64, now: i64) -> bool {
    if !dirty || accum == 0 {
        return false;
    }
    let idle = since_ms(now, last_tick);
    (accum.abs() >= SCROLL_UNIT && idle >= SCROLL_IDLE_MS) || idle >= SCROLL_PARTIAL_IDLE_MS
}

/// One step's decisions for the patient guest-size wait (I-01). The hook
/// must be installed before the first poll so clicks during the wait are
/// swallowed (never reach QEMU and engage its pointer grab); after the
/// size is known the legacy post-wait path owns hook/grab handling, so
/// every field stays `false`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StartupDecision {
    pub install_hook: bool,
    pub recheck_grab: bool,
    pub abort: bool,
}

/// Pure decision for one guest-size-wait step: install the hook on the
/// first step, re-check the grab every `STARTUP_GRAB_RECHECK_MS`, and
/// abort once the `waited_s` budget is spent or a stop was requested.
/// `now_ms`/`last_grab_recheck_ms` are monotonic readings (the caller
/// stamps `last_grab_recheck_ms = now_ms` whenever it acts on a recheck).
pub fn startup_decision(
    hook_installed: bool,
    guest_size_known: bool,
    stop_requested: bool,
    waited_s: u64,
    now_ms: i64,
    last_grab_recheck_ms: i64,
) -> StartupDecision {
    if guest_size_known {
        return StartupDecision {
            install_hook: false,
            recheck_grab: false,
            abort: false,
        };
    }
    if stop_requested || waited_s >= ADB_WAIT_S {
        return StartupDecision {
            install_hook: false,
            recheck_grab: false,
            abort: true,
        };
    }
    StartupDecision {
        install_hook: !hook_installed,
        recheck_grab: since_ms(now_ms, last_grab_recheck_ms) >= STARTUP_GRAB_RECHECK_MS,
        abort: false,
    }
}

/// One `try_wait` outcome for a detached adb child, abstracted from
/// `std::io::Result<Option<ExitStatus>>` (which tests cannot fabricate)
/// so the P2-13 purge decision is a pure, platform-independent function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetachPoll {
    /// `Ok(Some(_))`: the child exited and has been reaped by `try_wait`.
    Finished,
    /// `Ok(None)`: the child is still running.
    Running,
    /// `Err(_)`: the wait itself failed; the child may still be running.
    Failed,
}

/// What the reaper must do with one detached child.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DetachPurge {
    /// Leave it tracked (still running, within the timeout).
    Keep,
    /// Drop it without killing (already finished/reaped).
    Drop,
    /// Kill it, wait for it, then drop it (expired, or wait failed).
    KillAndDrop,
}

/// P2-13 purge decision for one detached child that has been running
/// for `elapsed`: finished children are simply dropped, a still-running
/// child is kept only until `timeout`, and a failed wait is treated as
/// kill-worthy at any age (the old `retain_mut` silently dropped `Err`
/// children unkilled, orphaning a possibly-running adb).
pub fn detach_purge_decision(
    poll: DetachPoll,
    elapsed: Duration,
    timeout: Duration,
) -> DetachPurge {
    match poll {
        DetachPoll::Finished => DetachPurge::Drop,
        DetachPoll::Failed => DetachPurge::KillAndDrop,
        DetachPoll::Running => {
            if elapsed >= timeout {
                DetachPurge::KillAndDrop
            } else {
                DetachPurge::Keep
            }
        }
    }
}

/// Where one gesture line goes in the ordered adb executor (I-10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dispatch {
    /// Queued on the persistent shell's bounded FIFO channel: the guest
    /// shell executes lines in pump order, so a tap -> drag -> tap ->
    /// scroll sequence can no longer scramble.
    Shell,
    /// The queue was absent, full, or disconnected: fire-and-forget
    /// detached adb child (P2-13 reaper/`Drop`-bounded). Best-effort
    /// only - this path may overtake queued lines.
    DetachedFallback,
}

/// Pure dispatch decision for the ordered executor (I-10), mirroring
/// `startup_decision` style: `true` when the `try_send` into the shell
/// queue succeeded. Ordering itself is the mpsc FIFO property of the
/// `cfg(windows)` sink (no fake-process harness exists), so this covers
/// the decision level only; both `tap()` and `swipe()` share the one
/// dispatch path that consumes it.
pub fn dispatch_queued(queued: bool) -> Dispatch {
    if queued {
        Dispatch::Shell
    } else {
        Dispatch::DetachedFallback
    }
}

/// Pack a guest size into one `u64` for the `AtomicU64` handoff from the
/// off-pump refresher thread to the pump (I-03).
pub fn pack_guest_size(w: i32, h: i32) -> u64 {
    ((w as u32 as u64) << 32) | h as u32 as u64
}

/// Unpack a guest size packed by [`pack_guest_size`]. `None` if either
/// dimension is zero or negative (invalid / never set).
pub fn unpack_guest_size(p: u64) -> Option<(i32, i32)> {
    let w = (p >> 32) as u32 as i32;
    let h = p as u32 as i32;
    if w <= 0 || h <= 0 {
        None
    } else {
        Some((w, h))
    }
}

/// Whether the periodic guest-size refresh is due (I-03). A backwards
/// clock reading is never due: `since_ms` goes negative, below the interval.
pub fn guest_refresh_due(now_ms: i64, last_ms: i64) -> bool {
    since_ms(now_ms, last_ms) >= GUEST_REFRESH_MS
}

/// Whether a freshly queried guest size should replace the pump's current
/// one: only on an actual change; a failed query (`None`) keeps the last
/// good size.
pub fn guest_size_changed(old: (i32, i32), new: Option<(i32, i32)>) -> bool {
    matches!(new, Some(n) if n != old)
}

/// Client-area pixel → guest pixel. Clamps into the client rect instead of
/// dropping (a drag released outside the window lands on the nearest edge),
/// then maps by fraction and clamps into the guest screen. `None` when
/// either rect is empty (window gone / guest size unknown).
pub fn map_client_to_guest(
    client_x: i32,
    client_y: i32,
    cw: i32,
    ch: i32,
    gw: i32,
    gh: i32,
) -> Option<(i32, i32)> {
    if cw <= 0 || ch <= 0 || gw <= 0 || gh <= 0 {
        return None;
    }
    let px = client_x.clamp(0, cw - 1);
    let py = client_y.clamp(0, ch - 1);
    let fx = f64::from(px) / f64::from(cw);
    let fy = f64::from(py) / f64::from(ch);
    let gx = ((fx * f64::from(gw)).round() as i32).clamp(0, gw - 1);
    let gy = ((fy * f64::from(gh)).round() as i32).clamp(0, gh - 1);
    Some((gx, gy))
}

/// Parse `adb shell wm size` output. An active override wins over the
/// physical panel: the guest renders - and `input` interprets
/// coordinates - in the override's space.
pub fn parse_wm_size(out: &str) -> Option<(i32, i32)> {
    for label in ["Override size:", "Physical size:"] {
        if let Some(pos) = out.find(label) {
            if let Some(size) = parse_size_token(&out[pos + label.len()..]) {
                return Some(size);
            }
        }
    }
    None
}

fn parse_size_token(s: &str) -> Option<(i32, i32)> {
    let s = s.trim_start();
    let w_end = s.find(|c: char| !c.is_ascii_digit())?;
    let w: i32 = s[..w_end].parse().ok()?;
    let rest = s[w_end..].strip_prefix('x')?;
    let h_end = rest
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(rest.len());
    let h: i32 = rest[..h_end].parse().ok()?;
    if w > 0 && h > 0 {
        Some((w, h))
    } else {
        None
    }
}

/// Command line for a tap on the persistent shell. The `touchscreen` source is
/// load-bearing: live A/B on Bliss/FGO (target/battle-104hz-and-bridge.md)
/// showed `input tap` ignored by the game while `input touchscreen tap` at
/// the same coordinates was delivered.
pub fn tap_command(gx: i32, gy: i32) -> String {
    format!("input touchscreen tap {gx} {gy}")
}

/// Command line for drag/hold/scroll swipes (same touchscreen source as
/// the tap).
pub fn swipe_command(x1: i32, y1: i32, x2: i32, y2: i32, dur_ms: i64) -> String {
    format!("input touchscreen swipe {x1} {y1} {x2} {y2} {dur_ms}")
}

/// Arguments for a detached `adb -s <serial> ...` invocation of a shell
/// command line: `shell` followed by the line's words. Keeps the fallback
/// path byte-identical to the persistent shell's command.
fn adb_shell_args(line: &str) -> Vec<String> {
    std::iter::once("shell".to_string())
        .chain(line.split_whitespace().map(str::to_string))
        .collect()
}

// ---------------------------------------------------------------- options

/// `zero-sail bridge` options, mirroring the PowerShell `param()` block.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeOptions {
    pub title_pattern: String,
    /// `None` = locate adb through the supervisor's lookup.
    pub adb: Option<PathBuf>,
    pub adb_serial: String,
    pub dry_run: bool,
}

impl Default for BridgeOptions {
    fn default() -> Self {
        Self {
            title_pattern: "qemu".to_string(),
            adb: None,
            adb_serial: "127.0.0.1:5555".to_string(),
            dry_run: false,
        }
    }
}

/// Parse `bridge` options (`args[0]` is the subcommand name).
pub fn parse_options(args: &[String]) -> BridgeOptions {
    let mut o = BridgeOptions::default();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--title-pattern" => {
                if let Some(v) = args.get(i + 1) {
                    o.title_pattern = v.clone();
                    i += 1;
                }
            }
            "--adb" => {
                if let Some(v) = args.get(i + 1) {
                    o.adb = Some(PathBuf::from(v));
                    i += 1;
                }
            }
            "--adb-serial" => {
                if let Some(v) = args.get(i + 1) {
                    o.adb_serial = v.clone();
                    i += 1;
                }
            }
            "--dry-run" => o.dry_run = true,
            _ => {}
        }
        i += 1;
    }
    o
}

/// Entry point for `zero-sail bridge`.
pub fn run(args: &[String]) -> ExitCode {
    let opts = parse_options(args);
    #[cfg(windows)]
    {
        win::run_bridge(&opts)
    }
    #[cfg(not(windows))]
    {
        let _ = &opts;
        eprintln!("bridge: the WH_MOUSE_LL mouse bridge is Windows-only");
        ExitCode::FAILURE
    }
}

// ------------------------------------------------------------ windows impl
#[cfg(windows)]
mod win {
    use super::*;
    use std::collections::VecDeque;
    use std::io::Write;
    use std::os::windows::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
    use std::sync::mpsc::{self, SyncSender};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::time::{Duration, Instant};

    use windows::core::PWSTR;
    use windows::Win32::Foundation::{
        CloseHandle, BOOL, HANDLE, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WAIT_ABANDONED,
        WAIT_OBJECT_0, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::System::Console::SetConsoleCtrlHandler;
    use windows::Win32::System::Threading::{
        CreateMutexW, OpenProcess, QueryFullProcessImageNameW, ReleaseMutex, WaitForSingleObject,
        PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::HiDpi::{
        GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        keybd_event, GetAsyncKeyState, KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, VK_MENU,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CallNextHookEx, DispatchMessageW, EnumWindows, GetClientRect, GetCursorPos,
        GetForegroundWindow, GetWindowTextW, GetWindowThreadProcessId, IsWindowVisible,
        PeekMessageW, SetForegroundWindow, SetProcessDPIAware, SetWindowsHookExW, TranslateMessage,
        UnhookWindowsHookEx, HHOOK, MSG, MSLLHOOKSTRUCT, PM_REMOVE, WH_MOUSE_LL, WM_LBUTTONDBLCLK,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEHWHEEL, WM_MOUSEWHEEL,
        WM_QUIT, WM_RBUTTONDOWN, WM_RBUTTONUP,
    };

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    // ------------------------------------------------------ hook shared state

    /// One swallowed mouse event handed from the hook to the pump.
    #[derive(Debug, Clone, Copy)]
    struct HookEvent {
        x: i32,
        y: i32,
        /// Wheel delta for kinds 2/3, hook tick time for kinds 0/1.
        data: i32,
        /// 0 = left press, 1 = left release, 2 = vertical wheel notch,
        /// 3 = horizontal wheel notch (I-08).
        kind: u8,
        /// True when `MSLLHOOKSTRUCT.flags` has an injected bit
        /// (`LLMHF_INJECTED` / `LLMHF_LOWER_IL_INJECTED`). The pump resolves
        /// the pair's provenance from the press flag via `pair_injected`.
        injected: bool,
    }

    struct HookShared {
        /// QEMU window handle: single source of truth for hook, pump and
        /// coordinate mapper (a stale value here is SILENT).
        hwnd: AtomicIsize,
        hook: AtomicIsize,
        /// Every mouse event the hook received (liveness probe).
        events_seen: AtomicU64,
        /// I-04: true between a swallowed inside press and its release, so
        /// an outside release is recognised (queued + swallowed, clamped
        /// at the pump) instead of stranding the pump's press.
        press_outstanding: AtomicBool,
        queue: Mutex<VecDeque<HookEvent>>,
    }

    static HOOK: OnceLock<HookShared> = OnceLock::new();

    fn hook() -> &'static HookShared {
        HOOK.get_or_init(|| HookShared {
            hwnd: AtomicIsize::new(0),
            hook: AtomicIsize::new(0),
            events_seen: AtomicU64::new(0),
            press_outstanding: AtomicBool::new(false),
            queue: Mutex::new(VecDeque::new()),
        })
    }

    fn set_hwnd(h: HWND) {
        hook().hwnd.store(h.0, Ordering::SeqCst);
    }

    fn get_hwnd() -> HWND {
        HWND(hook().hwnd.load(Ordering::SeqCst))
    }

    /// True iff the screen point is inside the QEMU window's client rect.
    unsafe fn inside_client(hwnd: HWND, x: i32, y: i32) -> bool {
        if hwnd.0 == 0 {
            return false;
        }
        let mut p = POINT { x, y };
        if !ScreenToClient(hwnd, &mut p).as_bool() {
            return false;
        }
        let mut cli = RECT::default();
        if GetClientRect(hwnd, &mut cli).is_err() {
            return false;
        }
        let cw = cli.right - cli.left;
        let ch = cli.bottom - cli.top;
        p.x >= 0 && p.x < cw && p.y >= 0 && p.y < ch
    }

    /// Low-level mouse hook. Swallows in-window button/wheel events (never
    /// forwards them to QEMU), enqueues left press/release and wheel notches,
    /// and passes everything else - including motion - down the chain.
    unsafe extern "system" fn hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            if let Some(h) = HOOK.get() {
                h.events_seen.fetch_add(1, Ordering::SeqCst);
                let msg = wparam.0 as u32;
                let info = &*(lparam.0 as *const MSLLHOOKSTRUCT);
                // Synthetic button events (SendInput/mouse_event) are
                // flagged; physical device input is not. Thread this into
                // the pump so injected clicks can be classified at the
                // press point instead of wherever the host cursor drifted.
                let injected = hook_flags_injected(info.flags);
                let inside = inside_client(get_hwnd(), info.pt.x, info.pt.y);
                let push = |ev: HookEvent| {
                    if let Ok(mut q) = h.queue.lock() {
                        q.push_back(ev);
                    }
                };
                // I-04: a release OUTSIDE the client rect while a press is
                // outstanding is queued + swallowed too (the pump's mapper
                // clamps it to the nearest guest edge), instead of passing
                // through unseen and leaving the pump's press dangling to
                // pair with a later unrelated release. An outside release
                // with nothing outstanding passes through to its owner.
                if msg == WM_LBUTTONUP
                    && release_decision(h.press_outstanding.load(Ordering::SeqCst), inside)
                        == ReleaseDecision::Queue
                {
                    h.press_outstanding.store(false, Ordering::SeqCst);
                    push(HookEvent {
                        x: info.pt.x,
                        y: info.pt.y,
                        data: info.time as i32,
                        kind: 1,
                        injected,
                    });
                    return LRESULT(1);
                }
                if inside {
                    match msg {
                        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
                            // I-04: remember the swallowed press so its
                            // (possibly outside) release is recovered above.
                            h.press_outstanding.store(true, Ordering::SeqCst);
                            push(HookEvent {
                                x: info.pt.x,
                                y: info.pt.y,
                                data: info.time as i32,
                                kind: 0,
                                injected,
                            });
                            return LRESULT(1);
                        }
                        WM_RBUTTONDOWN | WM_RBUTTONUP | WM_MBUTTONDOWN | WM_MBUTTONUP => {
                            // Swallowed but not replayed: the guest UI is
                            // touch-driven; letting QEMU see them re-arms
                            // the pointer grab.
                            return LRESULT(1);
                        }
                        WM_MOUSEWHEEL => {
                            // Signed delta lives in the HIGH word; the low
                            // word is key state (always 0).
                            let delta = wheel_delta(info.mouseData);
                            push(HookEvent {
                                x: info.pt.x,
                                y: info.pt.y,
                                data: delta,
                                kind: 2,
                                injected,
                            });
                            return LRESULT(1);
                        }
                        WM_MOUSEHWHEEL => {
                            // I-08: horizontal wheel, same HIGH-word delta
                            // encoding as the vertical wheel.
                            let delta = wheel_delta(info.mouseData);
                            push(HookEvent {
                                x: info.pt.x,
                                y: info.pt.y,
                                data: delta,
                                kind: 3,
                                injected,
                            });
                            return LRESULT(1);
                        }
                        _ => {}
                    }
                }
            }
        }
        let hhook = HOOK
            .get()
            .map(|h| HHOOK(h.hook.load(Ordering::SeqCst)))
            .unwrap_or(HHOOK(0));
        CallNextHookEx(hhook, code, wparam, lparam)
    }

    fn install_hook() -> HHOOK {
        unsafe {
            match SetWindowsHookExW(WH_MOUSE_LL, Some(hook_proc), HINSTANCE::default(), 0) {
                Ok(h) => {
                    hook().hook.store(h.0, Ordering::SeqCst);
                    h
                }
                Err(_) => HHOOK(0),
            }
        }
    }

    /// Re-install the hook: install the new one BEFORE unhooking the old
    /// (unhooking first leaves a gap where a click reaches QEMU and can
    /// engage its pointer grab). Windows silently removes a WH_MOUSE_LL
    /// hook whose callback misses LowLevelHooksTimeout; there is no API to
    /// query liveness, so the heartbeat watchdog calls this.
    fn reinstall_hook() -> HHOOK {
        let old = HHOOK(hook().hook.load(Ordering::SeqCst));
        let fresh = install_hook();
        if fresh.0 == 0 {
            hook().hook.store(old.0, Ordering::SeqCst);
            return HHOOK(0);
        }
        if old.0 != 0 {
            unsafe {
                let _ = UnhookWindowsHookEx(old);
            }
        }
        fresh
    }

    fn uninstall_hook() {
        let h = HHOOK(hook().hook.swap(0, Ordering::SeqCst));
        if h.0 != 0 {
            unsafe {
                let _ = UnhookWindowsHookEx(h);
            }
        }
    }

    /// Ctrl+C / close request: break the pump so the hook and mutex are
    /// released deliberately (the OS would clean up on exit anyway).
    static STOP: AtomicBool = AtomicBool::new(false);

    unsafe extern "system" fn ctrl_handler(_ctrl_type: u32) -> BOOL {
        STOP.store(true, Ordering::SeqCst);
        BOOL(1)
    }

    // -------------------------------------------------------- window finding

    struct SearchCtx {
        pattern: String,
        found: HWND,
        /// Every matching QEMU window (hwnd + title) in enumeration order,
        /// for the F-04 ambiguity warning. `found` stays the first match.
        matches: Vec<(HWND, String)>,
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut SearchCtx);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let mut buf = [0u16; 256];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..len as usize]);
        if title
            .to_lowercase()
            .starts_with(&ctx.pattern.to_lowercase())
        {
            // A title prefix can collide (e.g. a console titled "QEMU ..."):
            // only accept a window owned by a qemu-system-* process.
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if process_name(pid)
                .map(|n| n.to_lowercase().starts_with("qemu-system-"))
                .unwrap_or(false)
            {
                // F-04: keep the FIRST match as the deterministic target,
                // but do not stop enumerating - an ambiguous prefix (two
                // VMs) must be reported instead of silently mis-targeting.
                if ctx.found.0 == 0 {
                    ctx.found = hwnd;
                }
                ctx.matches.push((hwnd, title));
            }
        }
        BOOL(1)
    }

    unsafe fn process_name(pid: u32) -> Option<String> {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok();
        let _ = CloseHandle(handle);
        if !ok {
            return None;
        }
        let path = String::from_utf16_lossy(&buf[..len as usize]);
        std::path::Path::new(&path)
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
    }

    unsafe fn find_qemu_window(pattern: &str) -> HWND {
        let mut ctx = SearchCtx {
            pattern: pattern.to_string(),
            found: HWND(0),
            matches: Vec::new(),
        };
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut ctx as *mut SearchCtx as isize));
        // F-04: mirror input_probe's guard - an ambiguous prefix can route
        // gestures to the wrong guest, so name every match and the chosen
        // first. 0/1 matches stay silent and behave exactly as before.
        let titles = ctx
            .matches
            .iter()
            .map(|(_, t)| t.clone())
            .collect::<Vec<_>>();
        if let Some(warning) = multiple_qemu_window_warning(&titles, pattern) {
            eprintln!("mouse-bridge: WARNING - {warning}");
        }
        ctx.found
    }

    unsafe fn window_title(hwnd: HWND) -> String {
        let mut buf = [0u16; 512];
        let len = GetWindowTextW(hwnd, &mut buf);
        if len <= 0 {
            return String::new();
        }
        String::from_utf16_lossy(&buf[..len as usize])
    }

    // -------------------------------------------------------- focus / grab

    /// One-time Ctrl+Alt+G (hardware scan codes) to clear a grab that
    /// predates the bridge. Afterwards the swallow keeps QEMU from grabbing.
    unsafe fn send_alt_g() {
        let key = |vk: u8, scan: u8, up: bool| {
            keybd_event(
                vk,
                scan,
                if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                0,
            )
        };
        key(0x11, 0x1D, false); // LCTRL down
        key(0x12, 0x38, false); // LALT down
        key(0x47, 0x23, false); // G down
        key(0x47, 0x23, true); // G up
        key(0x12, 0x38, true); // LALT up
        key(0x11, 0x1D, true); // LCTRL up
    }

    /// Click-to-focus: the hook swallows in-window clicks, so Windows never
    /// activates the window. A synthetic Alt keypress unlocks the Windows
    /// foreground lock, then `SetForegroundWindow`. Skipped when already
    /// foreground so it never yanks focus from another app.
    unsafe fn focus_qemu(hwnd: HWND) {
        if hwnd.0 == 0 {
            return;
        }
        if GetForegroundWindow() == hwnd {
            return;
        }
        keybd_event(VK_MENU.0 as u8, 0x38, KEYBD_EVENT_FLAGS(0), 0);
        let _ = SetForegroundWindow(hwnd);
        keybd_event(VK_MENU.0 as u8, 0x38, KEYEVENTF_KEYUP, 0);
    }

    unsafe fn is_grabbed(hwnd: HWND) -> bool {
        hwnd.0 != 0 && window_title(hwnd).contains("Press Ctrl-Alt-G")
    }

    /// I-04 backstop probe: is the left button physically down right now?
    /// `GetAsyncKeyState`'s high bit is the current state (the low bit -
    /// pressed since the last call - is ignored). Checked on the pump
    /// thread at heartbeat cadence, never on the hook path.
    unsafe fn left_button_down() -> bool {
        // VK_LBUTTON == 0x01.
        (GetAsyncKeyState(0x01) as u16 & 0x8000) != 0
    }

    /// Release a grab that predates (or slipped past) the bridge: only
    /// when QEMU is foreground+grabbed right now, so the synthetic
    /// Ctrl+Alt+G can never land in another app. Used for the periodic
    /// re-checks during the guest-size wait and the legacy one-shot
    /// check right after it.
    unsafe fn maybe_release_grab(hwnd: HWND) {
        if hwnd.0 != 0 && GetForegroundWindow() == hwnd && is_grabbed(hwnd) {
            send_alt_g();
            println!("mouse-bridge: grab release sent (window was foreground+grabbed)");
        }
    }

    /// One periodic re-check during the guest-size wait: keep the hook's
    /// window reference fresh (throttled like the pump's re-find), then
    /// release a foreground grab if one engaged before the hook caught
    /// the click (or while a blocking adb poll starved the hook).
    unsafe fn startup_recheck(hwnd: &mut HWND, pattern: &str, now: i64, last_find_ms: &mut i64) {
        if (hwnd.0 == 0 || !IsWindowVisible(*hwnd).as_bool())
            && since_ms(now, *last_find_ms) >= WINDOW_REFIND_MS
        {
            *last_find_ms = now;
            *hwnd = find_qemu_window(pattern);
            set_hwnd(*hwnd);
        }
        maybe_release_grab(*hwnd);
    }

    // ------------------------------------------------------------- adb sink

    /// Kill `child` and reap it (mirrors `supervisor::kill_and_wait`,
    /// P2-04). Dropping a `Child` does NOT kill it, so every path that
    /// discards a still-possibly-running child goes through here first.
    /// Best-effort: errors are ignored (the child may already have exited;
    /// `wait` on an already-reaped child returns its cached status).
    fn kill_and_wait(child: &mut Child) {
        let _ = child.kill();
        let _ = child.wait();
    }

    /// RAII owner of the persistent shell inside the writer thread:
    /// replacing or dropping it kills + waits the old shell, so the shell
    /// process is reaped on write failure, on respawn, on channel close,
    /// and even if the writer thread unwinds.
    struct ShellGuard(Option<Child>);

    impl ShellGuard {
        fn child_mut(&mut self) -> Option<&mut Child> {
            self.0.as_mut()
        }

        fn replace(&mut self, new: Option<Child>) {
            if let Some(mut old) = std::mem::replace(&mut self.0, new) {
                kill_and_wait(&mut old);
            }
        }
    }

    impl Drop for ShellGuard {
        fn drop(&mut self) {
            if let Some(mut child) = self.0.take() {
                kill_and_wait(&mut child);
            }
        }
    }

    /// adb command sink: ONE ordered executor for every gesture (I-10).
    /// Taps, drag/hold swipes and scroll flings all become shell lines on
    /// the same bounded FIFO channel (`ADB_SHELL_QUEUE_CAPACITY`) feeding
    /// the persistent-shell writer thread, so the guest shell serialises
    /// them in pump order - a tap -> drag (or scroll -> tap) sequence can
    /// no longer race a thread write against a fresh `CreateProcess`. A
    /// swipe now occupies the guest shell for its duration (up to the
    /// 3 s hold clamp), so a following tap waits in the channel instead
    /// of overtaking it: that wait *is* the ordering guarantee. The pump
    /// never blocks (`try_send`); only a full/absent/dead queue falls
    /// back to a detached child, the one path that may reorder (burst
    /// relief, P2-13-bounded below).
    ///
    /// P2-13: detached children are timestamped and reaped by
    /// `reap_expired` (finished → drop, running past
    /// `ADB_DETACH_TIMEOUT` → kill+wait+drop, wait `Err` → kill+wait+drop),
    /// the set is capped at `ADB_DETACH_MAX_CHILDREN` (oldest killed), and
    /// `Drop` kills + waits every remaining child and joins the shell
    /// writer thread — so no helper process or thread outlives `Adb` on
    /// any exit path, early return or unwind included. The persistent
    /// shell itself has no timeout (it is meant to stay open).
    struct Adb {
        path: PathBuf,
        serial: String,
        cmd_tx: Option<SyncSender<String>>,
        cmd_thread: Option<std::thread::JoinHandle<()>>,
        children: Vec<(Child, Instant)>,
    }

    impl Adb {
        fn new(path: PathBuf, serial: String) -> Self {
            let (cmd_tx, cmd_thread) = start_shell(&path, &serial);
            println!("mouse-bridge: persistent adb shell started");
            Self {
                path,
                serial,
                cmd_tx: Some(cmd_tx),
                cmd_thread: Some(cmd_thread),
                children: Vec::new(),
            }
        }

        /// The single dispatch path for tap and swipe lines alike
        /// (I-10): queue the line on the persistent shell, or - only
        /// when the queue is absent/full/disconnected - fall back to a
        /// detached child carrying byte-identical words. The line is
        /// recovered from `TrySendError` so the fallback reuses exactly
        /// what would have been written to the shell.
        fn dispatch_line(&mut self, line: String) {
            let (queued, leftover) = match &self.cmd_tx {
                Some(tx) => match tx.try_send(line) {
                    Ok(()) => (true, None),
                    Err(
                        mpsc::TrySendError::Full(line) | mpsc::TrySendError::Disconnected(line),
                    ) => (false, Some(line)),
                },
                None => (false, Some(line)),
            };
            if dispatch_queued(queued) == Dispatch::DetachedFallback {
                if let Some(line) = leftover {
                    self.detached(&adb_shell_args(&line));
                }
            }
        }

        fn tap(&mut self, gx: i32, gy: i32) {
            self.dispatch_line(tap_command(gx, gy));
        }

        fn swipe(&mut self, x1: i32, y1: i32, x2: i32, y2: i32, dur_ms: i64) {
            self.dispatch_line(swipe_command(x1, y1, x2, y2, dur_ms));
        }

        /// P2-13 reaper: drop finished children, kill+wait children that
        /// outlived `ADB_DETACH_TIMEOUT` or whose `try_wait` failed.
        fn reap_expired(&mut self) {
            let now = Instant::now();
            self.children.retain_mut(|(child, started)| {
                let poll = match child.try_wait() {
                    Ok(Some(_)) => DetachPoll::Finished,
                    Ok(None) => DetachPoll::Running,
                    Err(_) => DetachPoll::Failed,
                };
                match detach_purge_decision(poll, now.duration_since(*started), ADB_DETACH_TIMEOUT)
                {
                    DetachPurge::Keep => true,
                    DetachPurge::Drop => false,
                    DetachPurge::KillAndDrop => {
                        kill_and_wait(child);
                        false
                    }
                }
            });
        }

        /// P2-13 cap: at `ADB_DETACH_MAX_CHILDREN` tracked children, kill +
        /// reap the oldest (front of the vec) to make room for the next.
        fn enforce_detach_cap(&mut self) {
            while self.children.len() >= ADB_DETACH_MAX_CHILDREN {
                let (mut oldest, _started) = self.children.remove(0);
                kill_and_wait(&mut oldest);
            }
        }

        fn detached(&mut self, args: &[String]) {
            // Reap first so expired/finished children never crowd the cap.
            self.reap_expired();
            let mut cmd = Command::new(&self.path);
            cmd.arg("-s")
                .arg(&self.serial)
                .args(args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null());
            cmd.creation_flags(CREATE_NO_WINDOW);
            if let Ok(child) = cmd.spawn() {
                self.enforce_detach_cap();
                self.children.push((child, Instant::now()));
            }
        }
    }

    impl Drop for Adb {
        fn drop(&mut self) {
            // Persistent shell first: closing the channel ends the writer
            // thread, whose ShellGuard kills + waits the shell. F-02: bound
            // the join - a shell that stopped reading stdin can wedge
            // `write_all`/`flush` forever, and an unbounded `join()` here
            // would hang shutdown. Normal shutdown still joins promptly.
            self.cmd_tx.take();
            if let Some(thread) = self.cmd_thread.take() {
                if !bounded_join(thread, HELPER_JOIN_TIMEOUT) {
                    eprintln!(
                        "mouse-bridge: WARNING - adb shell writer did not stop within {}s; abandoning it (wedged stdin)",
                        HELPER_JOIN_TIMEOUT.as_secs()
                    );
                }
            }
            for (mut child, _started) in self.children.drain(..) {
                kill_and_wait(&mut child);
            }
        }
    }

    fn spawn_shell(adb: &std::path::Path, serial: &str) -> Option<Child> {
        let mut cmd = Command::new(adb);
        cmd.args(["-s", serial, "shell"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cmd.creation_flags(CREATE_NO_WINDOW);
        cmd.spawn().ok()
    }

    /// Writer thread owning the persistent shell's stdin - the ordered
    /// executor (I-10) for taps and swipes alike. Bounded channel:
    /// `try_send` never blocks the pump; a dead or stalled shell is
    /// respawned lazily on the next line, and a full queue falls back to a
    /// detached adb process. Returns the sender plus the thread handle so
    /// `Adb`'s Drop can close the channel and join (P2-13); the thread's
    /// `ShellGuard` reaps the shell on every exit, unwind included.
    fn start_shell(
        adb: &std::path::Path,
        serial: &str,
    ) -> (SyncSender<String>, std::thread::JoinHandle<()>) {
        let adb = adb.to_path_buf();
        let serial = serial.to_string();
        let (tx, rx) = mpsc::sync_channel::<String>(ADB_SHELL_QUEUE_CAPACITY);
        let thread = std::thread::spawn(move || {
            let mut shell = ShellGuard(None);
            for line in rx {
                loop {
                    let stale = match shell.child_mut() {
                        None => true,
                        Some(child) => !matches!(child.try_wait(), Ok(None)),
                    };
                    if stale {
                        // Reap the old shell before replacing it: a
                        // finished shell was already reaped by try_wait
                        // (the kill attempt is harmless), and a failed
                        // wait is killed here instead of orphaned by a
                        // plain drop of the old `Child`.
                        shell.replace(spawn_shell(&adb, &serial));
                    }
                    let Some(child) = shell.child_mut() else {
                        break;
                    };
                    let ok = child.stdin.as_mut().is_some_and(|stdin| {
                        stdin
                            .write_all(line.as_bytes())
                            .and_then(|_| stdin.write_all(b"\n"))
                            .and_then(|_| stdin.flush())
                            .is_ok()
                    });
                    if ok {
                        break;
                    }
                    shell.replace(None);
                }
            }
            // Channel closed: ShellGuard's Drop kills + waits the shell.
        });
        (tx, thread)
    }

    // --------------------------------------------------------- guest / adb

    fn adb_connect(adb: &std::path::Path, serial: &str) {
        let mut cmd = Command::new(adb);
        cmd.args(["connect", serial]).stdin(Stdio::null());
        cmd.creation_flags(CREATE_NO_WINDOW);
        // F-01: bounded, like `query_guest_size`. An unbounded `status()`
        // here froze the hook pump until adb returned (possibly forever).
        // Probes are never fatal: a pre-boot port is not listening yet.
        let _ = crate::supervisor::run_with_timeout(&mut cmd, ADB_STARTUP_PROBE_TIMEOUT);
    }

    fn query_guest_size(adb: &std::path::Path, serial: &str) -> Option<(i32, i32)> {
        let mut cmd = Command::new(adb);
        cmd.args(["-s", serial, "shell", "wm size"]);
        let (_status, out) =
            crate::supervisor::run_with_timeout(&mut cmd, ADB_STARTUP_PROBE_TIMEOUT)?;
        parse_wm_size(&out)
    }

    /// F-01: result of a startup adb call run off the pump thread.
    enum StartupAdbWait<T> {
        Done(T),
        Quit,
        Stopped,
        TimedOut,
    }

    /// F-01: run `job` on a worker and keep pumping WH_MOUSE_LL messages on
    /// this thread in 5 ms slices until it finishes. The worker's own calls
    /// are internally bounded, so a stalled adb can never freeze the pump
    /// or hang startup. WM_QUIT / Ctrl+C are honoured during the wait.
    fn pump_while_adb<T: Send + 'static>(
        job: impl FnOnce() -> T + Send + 'static,
        deadline: Instant,
    ) -> StartupAdbWait<T> {
        let (tx, rx) = mpsc::channel::<T>();
        std::thread::spawn(move || {
            let _ = tx.send(job());
        });
        loop {
            let wm_quit = pump_messages();
            let stop = STOP.load(Ordering::SeqCst);
            let recv = rx.recv_timeout(Duration::from_millis(5));
            // Ok and Disconnected both mean the worker is done (Disconnected
            // = it returned without a value / panicked: a failed probe).
            let worker_finished = !matches!(recv, Err(mpsc::RecvTimeoutError::Timeout));
            match pump_wait_decision(worker_finished, wm_quit, stop, Instant::now() >= deadline) {
                PumpWaitDecision::Continue => continue,
                PumpWaitDecision::Deliver => {
                    return match recv {
                        Ok(v) => StartupAdbWait::Done(v),
                        _ => StartupAdbWait::TimedOut,
                    }
                }
                PumpWaitDecision::Abort => {
                    return if wm_quit {
                        StartupAdbWait::Quit
                    } else {
                        StartupAdbWait::Stopped
                    }
                }
                PumpWaitDecision::Expire => return StartupAdbWait::TimedOut,
            }
        }
    }

    // -------------------------------------------------------------- pump

    #[derive(Debug, Clone, Copy)]
    struct Press {
        x: i32,
        y: i32,
        /// Guest point mapped at press time (I-05); `None` falls back to
        /// the live rect at release.
        guest: Option<(i32, i32)>,
        t: u32,
        /// Injected bit from the press event; decides the classification
        /// mode for the pair (see `pair_injected`).
        injected: bool,
    }

    #[derive(Default)]
    struct Counters {
        tap: u32,
        swipe: u32,
        hold: u32,
        scroll: u32,
    }

    struct Pump {
        hwnd: HWND,
        guest: (i32, i32),
        press: Option<Press>,
        counters: Counters,
        scroll_accum: i32,
        scroll_dirty: bool,
        scroll_last_tick: i64,
        scroll_pos: (i32, i32),
        /// Guest point mapped at the last notch (I-05); `None` falls back
        /// to the live rect at flush time.
        scroll_guest: Option<(i32, i32)>,
        /// I-08: horizontal-wheel mirror of the vertical batch above
        /// (separate accumulation/origin so interleaved axes flush at
        /// their own positions).
        scroll_h_accum: i32,
        scroll_h_dirty: bool,
        scroll_h_last_tick: i64,
        scroll_h_pos: (i32, i32),
        /// Guest point mapped at the last horizontal notch (I-05-style
        /// capture); `None` falls back to the live rect at flush time.
        scroll_h_guest: Option<(i32, i32)>,
        last_find_tick: i64,
        last_hb: i64,
        last_events: u64,
        last_cursor: (i32, i32),
    }

    unsafe fn screen_to_guest(p: &Pump, x: i32, y: i32) -> Option<(i32, i32)> {
        if p.hwnd.0 == 0 {
            return None;
        }
        let mut pt = POINT { x, y };
        if !ScreenToClient(p.hwnd, &mut pt).as_bool() {
            return None;
        }
        let mut cli = RECT::default();
        if GetClientRect(p.hwnd, &mut cli).is_err() {
            return None;
        }
        map_client_to_guest(
            pt.x,
            pt.y,
            cli.right - cli.left,
            cli.bottom - cli.top,
            p.guest.0,
            p.guest.1,
        )
    }

    fn now_ms(start: Instant) -> i64 {
        start.elapsed().as_millis() as i64
    }

    /// Drain the thread message queue once (what makes WH_MOUSE_LL
    /// callbacks fire on this thread). Returns true on `WM_QUIT`.
    fn pump_messages() -> bool {
        unsafe {
            let mut msg = MSG::default();
            let mut quitting = false;
            while PeekMessageW(&mut msg, HWND::default(), 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    quitting = true;
                    break;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            quitting
        }
    }

    fn handle_event(
        p: &mut Pump,
        adb: &mut Adb,
        ev: HookEvent,
        dry_run: bool,
        pattern: &str,
        now: i64,
    ) {
        unsafe {
            if p.hwnd.0 == 0 || !IsWindowVisible(p.hwnd).as_bool() {
                p.hwnd = find_qemu_window(pattern);
                set_hwnd(p.hwnd);
                if p.hwnd.0 == 0 {
                    p.press = None;
                    // I-04: keep the hook-side mirror in sync with the
                    // discarded press, or the next outside release would
                    // queue a phantom clamped gesture.
                    hook().press_outstanding.store(false, Ordering::SeqCst);
                    return;
                }
            }
            match ev.kind {
                0 => {
                    focus_qemu(p.hwnd);
                    // I-05: freeze the press point in guest coords now, so
                    // a window resize/move during the press cannot remap it.
                    let guest = screen_to_guest(p, ev.x, ev.y);
                    p.press = Some(Press {
                        x: ev.x,
                        y: ev.y,
                        guest,
                        t: ev.data as u32,
                        injected: ev.injected,
                    });
                }
                2 => {
                    p.scroll_accum += ev.data;
                    p.scroll_pos = (ev.x, ev.y);
                    p.scroll_guest = screen_to_guest(p, ev.x, ev.y);
                    p.scroll_dirty = true;
                    p.scroll_last_tick = now;
                }
                3 => {
                    // I-08: horizontal notch; capture the guest origin
                    // now, exactly like the vertical axis (I-05).
                    p.scroll_h_accum += ev.data;
                    p.scroll_h_pos = (ev.x, ev.y);
                    p.scroll_h_guest = screen_to_guest(p, ev.x, ev.y);
                    p.scroll_h_dirty = true;
                    p.scroll_h_last_tick = now;
                }
                _ => {
                    let Some(press) = p.press.take() else { return };
                    // I-05: prefer the press point frozen at capture; the
                    // live rect is only the fallback (and the refind+retry
                    // below stays for a press captured mid-window-loss).
                    let mut a = press.guest.or_else(|| screen_to_guest(p, press.x, press.y));
                    if a.is_none() {
                        // Window may have been recreated since the last
                        // pump check (QEMU restart): re-find, retry once.
                        p.hwnd = find_qemu_window(pattern);
                        set_hwnd(p.hwnd);
                        a = screen_to_guest(p, press.x, press.y);
                    }
                    let Some(a) = a else { return };
                    // Release endpoint deliberately keeps the live rect
                    // (I-05): you release where you release now.
                    let b = screen_to_guest(p, ev.x, ev.y).unwrap_or(a);
                    let dur = wrap_duration_ms(ev.data as u32, press.t);
                    // The press is the gesture origin: an injected press is
                    // anchored at its own point (release drift, possibly
                    // from physical mouse motion, cannot fake a drag), while
                    // physical presses keep the shipped press→release math
                    // (I-07: threshold distance in guest px, not host px).
                    let Some(g) = classify_press_release(GestureInput {
                        press: a,
                        release: b,
                        dur_ms: dur,
                        injected: pair_injected(press.injected, ev.injected),
                    }) else {
                        return;
                    };
                    match g {
                        Gesture::Tap => {
                            p.counters.tap += 1;
                            if dry_run {
                                println!(
                                    "[dry] tap #{} guest({},{}) screen({},{})",
                                    p.counters.tap, a.0, a.1, ev.x, ev.y
                                );
                            } else {
                                adb.tap(a.0, a.1);
                                println!(
                                    "tap #{} guest({},{}) screen({},{})",
                                    p.counters.tap, a.0, a.1, ev.x, ev.y
                                );
                            }
                        }
                        Gesture::Drag { dur_ms } => {
                            p.counters.swipe += 1;
                            if dry_run {
                                println!(
                                    "[dry] swipe #{} guest({},{})->({},{}) {}ms",
                                    p.counters.swipe, a.0, a.1, b.0, b.1, dur_ms
                                );
                            } else {
                                adb.swipe(a.0, a.1, b.0, b.1, dur_ms);
                                println!(
                                    "swipe #{} guest({},{})->({},{}) {}ms",
                                    p.counters.swipe, a.0, a.1, b.0, b.1, dur_ms
                                );
                            }
                        }
                        Gesture::Hold { dur_ms } => {
                            p.counters.hold += 1;
                            if dry_run {
                                println!(
                                    "[dry] hold #{} guest({},{}) {}ms",
                                    p.counters.hold, a.0, a.1, dur_ms
                                );
                            } else {
                                adb.swipe(a.0, a.1, a.0, a.1, dur_ms);
                                println!(
                                    "hold #{} guest({},{}) {}ms",
                                    p.counters.hold, a.0, a.1, dur_ms
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // ------------------------------------------------------------ entry

    /// Enable DPI awareness before any window metric is read: hook
    /// coordinates are physical screen px, but an unaware process gets
    /// virtualized client metrics under display scaling (taps drift
    /// bottom-right, edge points fall outside the rect and are dropped).
    unsafe fn enable_dpi() {
        if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).0 == 0 {
            let _ = SetProcessDPIAware();
        }
    }

    /// Owns the single-instance mutex: released and closed on EVERY return
    /// path (early failures included), not just the normal pump exit.
    struct MutexGuard(HANDLE);

    impl Drop for MutexGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = ReleaseMutex(self.0);
                let _ = CloseHandle(self.0);
            }
        }
    }

    unsafe fn acquire_mutex() -> Option<MutexGuard> {
        let name: Vec<u16> = MUTEX_NAME
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();
        let handle = CreateMutexW(None, false, windows::core::PCWSTR(name.as_ptr())).ok()?;
        let wait = WaitForSingleObject(handle, 0);
        if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
            Some(MutexGuard(handle))
        } else {
            // Another live instance holds it: two bridges shadow each other
            // in the LL hook chain ("alive but silent" input).
            let _ = CloseHandle(handle);
            None
        }
    }

    pub(super) fn run_bridge(opts: &BridgeOptions) -> ExitCode {
        let adb_path = match &opts.adb {
            Some(p) => p.clone(),
            None => match crate::supervisor::locate_adb() {
                Some(p) => p,
                None => {
                    eprintln!("adb not found (pass --adb ...)");
                    return ExitCode::FAILURE;
                }
            },
        };

        unsafe {
            enable_dpi();
            let Some(_mutex) = acquire_mutex() else {
                println!("mouse-bridge: another instance holds {MUTEX_NAME} - exiting");
                return ExitCode::SUCCESS;
            };
            println!(
                "mouse-bridge: pid={} holds {MUTEX_NAME}",
                std::process::id()
            );

            let _ = SetConsoleCtrlHandler(Some(ctrl_handler), true);
            // F-03: allow `run_bridge` to be reused in one process - a prior
            // run (or a WM_QUIT exit) leaves STOP set, so reset it here.
            STOP.store(false, Ordering::SeqCst);

            // Patient startup: the bridge may be launched before the guest
            // is up (or before a VM restart) - retry connect + size, and the
            // window re-find handles a window that appears later.
            //
            // I-01: locate the window and install the WH_MOUSE_LL hook
            // BEFORE the wait (`startup_decision` emits install on the
            // first step), and pump hook messages in slices between polls,
            // so clicks during the (up to 300 s) boot are swallowed instead
            // of reaching QEMU and engaging its pointer grab. Events
            // captured before the size is known are gated: they are
            // discarded below, never replayed onto the booted guest. A
            // grab that still engaged (e.g. a click during a blocking adb
            // poll) is re-checked periodically, not just once after.
            let wait_start = Instant::now();
            let mut hwnd = find_qemu_window(&opts.title_pattern);
            set_hwnd(hwnd);
            if hwnd.0 == 0 {
                println!("mouse-bridge: WARNING - no QEMU window at startup; retrying during the guest-size wait");
            } else {
                println!(
                    "mouse-bridge: target window hwnd={} dpi={} title='{}'",
                    hwnd.0,
                    GetDpiForWindow(hwnd),
                    window_title(hwnd)
                );
            }
            let mut hook_installed = false;
            let mut guest = None;
            let mut waited_s: u64 = 0;
            let mut next_connect_s: u64 = 0;
            let mut last_grab_recheck_ms: i64 = -STARTUP_GRAB_RECHECK_MS;
            let mut last_find_ms: i64 = -WINDOW_REFIND_MS;
            let mut aborted = false;
            let mut timed_out = false;
            while guest.is_none() && !aborted {
                let now = wait_start.elapsed().as_millis() as i64;
                let decision = startup_decision(
                    hook_installed,
                    guest.is_some(),
                    STOP.load(Ordering::SeqCst),
                    waited_s,
                    now,
                    last_grab_recheck_ms,
                );
                if decision.abort {
                    timed_out = waited_s >= ADB_WAIT_S;
                    break;
                }
                if decision.install_hook {
                    if install_hook().0 == 0 {
                        eprintln!("SetWindowsHookExW failed");
                        return ExitCode::FAILURE;
                    }
                    hook_installed = true;
                    println!(
                        "mouse-bridge: pid={} started (Rust bridge)",
                        std::process::id()
                    );
                }
                if decision.recheck_grab {
                    last_grab_recheck_ms = now;
                    startup_recheck(&mut hwnd, &opts.title_pattern, now, &mut last_find_ms);
                }
                if pump_messages() {
                    break;
                }
                // F-01: run connect + size on a worker while THIS thread
                // keeps pumping the LL hook (both calls are bounded, and
                // `pump_while_adb` also honours WM_QUIT / Ctrl+C).
                let do_connect = waited_s >= next_connect_s;
                if do_connect {
                    next_connect_s = waited_s + ADB_CONNECT_EVERY_S;
                }
                let probe_adb = adb_path.clone();
                let probe_serial = opts.adb_serial.clone();
                let probe_deadline = Instant::now() + ADB_STARTUP_WORKER_DEADLINE;
                match pump_while_adb(
                    move || {
                        if do_connect {
                            adb_connect(&probe_adb, &probe_serial);
                        }
                        query_guest_size(&probe_adb, &probe_serial)
                    },
                    probe_deadline,
                ) {
                    StartupAdbWait::Done(size) => guest = size,
                    StartupAdbWait::Quit | StartupAdbWait::Stopped => aborted = true,
                    StartupAdbWait::TimedOut => guest = None,
                }
                if guest.is_none() {
                    // Sleep in 5 ms pump slices (the main loop's cadence)
                    // so hook callbacks fire - and swallow - throughout
                    // the wait instead of only after it.
                    let mut slept_ms: u64 = 0;
                    while slept_ms < ADB_SIZE_POLL_S * 1000 && !aborted {
                        if pump_messages() {
                            aborted = true;
                            break;
                        }
                        let now = wait_start.elapsed().as_millis() as i64;
                        let decision = startup_decision(
                            hook_installed,
                            guest.is_some(),
                            STOP.load(Ordering::SeqCst),
                            waited_s,
                            now,
                            last_grab_recheck_ms,
                        );
                        if decision.abort {
                            aborted = true;
                            break;
                        }
                        if decision.recheck_grab {
                            last_grab_recheck_ms = now;
                            startup_recheck(&mut hwnd, &opts.title_pattern, now, &mut last_find_ms);
                        }
                        std::thread::sleep(Duration::from_millis(5));
                        slept_ms += 5;
                    }
                    waited_s += ADB_SIZE_POLL_S;
                }
            }
            let Some(guest) = guest else {
                uninstall_hook();
                if timed_out {
                    eprintln!(
                        "could not query guest screen size via adb ({}) within {ADB_WAIT_S}s; is the VM up?",
                        opts.adb_serial
                    );
                    return ExitCode::FAILURE;
                }
                println!("mouse-bridge: stopped during guest-size wait (hook removed)");
                return ExitCode::SUCCESS;
            };
            if waited_s > 0 {
                println!("mouse-bridge: guest size acquired after {waited_s}s");
            }
            // Events swallowed while the size was unknown were gated, not
            // gestured: drop them rather than replay stale boot-time
            // clicks/wheel flings onto the now-booted guest.
            let discarded = hook()
                .queue
                .lock()
                .map(|mut q| {
                    let n = q.len();
                    q.clear();
                    n
                })
                .unwrap_or(0);
            if discarded > 0 {
                println!(
                    "mouse-bridge: discarded {discarded} mouse event(s) captured before guest size was known"
                );
            }
            // I-04: a press swallowed during the wait was discarded with
            // the queue above; do not let its mirror pair a post-wait
            // outside release with a press the pump never stored.
            hook().press_outstanding.store(false, Ordering::SeqCst);
            // Refresh the window if it was lost during the wait (the
            // periodic recheck normally keeps it current).
            if hwnd.0 == 0 || !IsWindowVisible(hwnd).as_bool() {
                hwnd = find_qemu_window(&opts.title_pattern);
                set_hwnd(hwnd);
            }
            // Legacy one-shot release of a grab that predates the bridge
            // (final check; periodic rechecks already ran during the wait).
            maybe_release_grab(hwnd);
            println!(
                "mouse-bridge: guest {}x{}, window title ~ '{}', adb serial {}",
                guest.0, guest.1, opts.title_pattern, opts.adb_serial
            );
            if opts.dry_run {
                println!("mouse-bridge: DRY RUN (no taps will be sent)");
            }
            println!(
                "mouse-bridge: running - click/drag/scroll inside the QEMU window \
                 (swallowed -> adb touch gestures); Ctrl+C to stop"
            );

            // I-03: paths for the guest-size refresher thread, cloned
            // before `adb_path` moves into the sink below.
            let refresher_adb = adb_path.clone();
            let refresher_serial = opts.adb_serial.clone();
            let mut adb = Adb::new(adb_path, opts.adb_serial.clone());
            let start = Instant::now();
            let mut p = Pump {
                hwnd,
                guest,
                press: None,
                counters: Counters::default(),
                scroll_accum: 0,
                scroll_dirty: false,
                scroll_last_tick: 0,
                scroll_pos: (0, 0),
                scroll_guest: None,
                scroll_h_accum: 0,
                scroll_h_dirty: false,
                scroll_h_last_tick: 0,
                scroll_h_pos: (0, 0),
                scroll_h_guest: None,
                last_find_tick: -WINDOW_REFIND_MS,
                last_hb: 0,
                last_events: 0,
                last_cursor: (0, 0),
            };
            // I-03: refresh the guest size off the pump thread (the query
            // has a 10 s timeout and must never block the pump) and hand
            // the result over via an atomic; the pump swaps `p.guest` on
            // its heartbeat tick, so `p.guest` stays pump-owned. The
            // thread sleeps in 1 s slices so `STOP` breaks it promptly;
            // `guest_refresh_due` gates the actual 30 s cadence.
            let guest_atomic = Arc::new(AtomicU64::new(pack_guest_size(p.guest.0, p.guest.1)));
            // F-03: keep the handle so every exit path (STOP, WM_QUIT,
            // normal loop end) can signal and join the refresher.
            let refresher_thread = {
                let a = guest_atomic.clone();
                std::thread::spawn(move || {
                    let started = Instant::now();
                    let mut last_ms: i64 = 0;
                    loop {
                        std::thread::sleep(Duration::from_millis(1000));
                        if STOP.load(Ordering::SeqCst) {
                            break;
                        }
                        let now = now_ms(started);
                        if !guest_refresh_due(now, last_ms) {
                            continue;
                        }
                        last_ms = now;
                        if let Some(s) = query_guest_size(&refresher_adb, &refresher_serial) {
                            if unpack_guest_size(a.load(Ordering::SeqCst)) != Some(s) {
                                a.store(pack_guest_size(s.0, s.1), Ordering::SeqCst);
                            }
                        }
                    }
                })
            };
            loop {
                if STOP.load(Ordering::SeqCst) {
                    break;
                }
                // Pump: PeekMessage drains the thread queue, which is what
                // makes WH_MOUSE_LL callbacks fire on this thread. WM_QUIT
                // ends the pump (the bridge itself never posts it, but an
                // external PostThreadMessage/close must not be ignored).
                if pump_messages() {
                    break;
                }

                // Drain swallowed events.
                let now = now_ms(start);
                loop {
                    let ev = hook().queue.lock().ok().and_then(|mut q| q.pop_front());
                    let Some(ev) = ev else { break };
                    handle_event(&mut p, &mut adb, ev, opts.dry_run, &opts.title_pattern, now);
                }

                // P2-13: age out detached adb children on every pump tick,
                // not only on spawn, so they are reaped even when input stops.
                adb.reap_expired();

                // Flush wheel accumulation: one touch fling per notch batch.
                if scroll_ready(p.scroll_accum, p.scroll_dirty, p.scroll_last_tick, now) {
                    let notches = f64::from(p.scroll_accum) / f64::from(SCROLL_UNIT);
                    p.scroll_accum = 0;
                    p.scroll_dirty = false;
                    // I-05: prefer the origin frozen at the last notch;
                    // fall back to the live rect.
                    let origin = p
                        .scroll_guest
                        .take()
                        .or_else(|| screen_to_guest(&p, p.scroll_pos.0, p.scroll_pos.1));
                    if let Some((gx, gy)) = origin {
                        let (gy2, dur) = scroll_fling(notches, gy, p.guest.1);
                        p.counters.scroll += 1;
                        if opts.dry_run {
                            println!(
                                "[dry] scroll #{} guest({},{})->({},{}) {}ms",
                                p.counters.scroll, gx, gy, gx, gy2, dur
                            );
                        } else {
                            adb.swipe(gx, gy, gx, gy2, dur);
                            println!(
                                "scroll #{} guest({},{})->({},{}) {}ms",
                                p.counters.scroll, gx, gy, gx, gy2, dur
                            );
                        }
                    }
                }

                // I-08: horizontal wheel flush, mirroring the vertical
                // batch (same partial-residue readiness, ordered executor
                // via `adb.swipe`).
                if scroll_ready(
                    p.scroll_h_accum,
                    p.scroll_h_dirty,
                    p.scroll_h_last_tick,
                    now,
                ) {
                    let notches = f64::from(p.scroll_h_accum) / f64::from(SCROLL_UNIT);
                    p.scroll_h_accum = 0;
                    p.scroll_h_dirty = false;
                    let origin = p
                        .scroll_h_guest
                        .take()
                        .or_else(|| screen_to_guest(&p, p.scroll_h_pos.0, p.scroll_h_pos.1));
                    if let Some((gx, gy)) = origin {
                        let (gx2, dur) = scroll_fling_x(notches, gx, p.guest.0);
                        p.counters.scroll += 1;
                        if opts.dry_run {
                            println!(
                                "[dry] scroll-h #{} guest({},{})->({},{}) {}ms",
                                p.counters.scroll, gx, gy, gx2, gy, dur
                            );
                        } else {
                            adb.swipe(gx, gy, gx2, gy, dur);
                            println!(
                                "scroll-h #{} guest({},{})->({},{}) {}ms",
                                p.counters.scroll, gx, gy, gx2, gy, dur
                            );
                        }
                    }
                }

                // Keep the hook's window reference fresh independent of
                // clicks (throttled to 1/s: an unthrottled EnumWindows scan
                // every 5 ms tick starves the hook callbacks on this thread).
                if (p.hwnd.0 == 0 || !IsWindowVisible(p.hwnd).as_bool())
                    && since_ms(now, p.last_find_tick) >= WINDOW_REFIND_MS
                {
                    p.last_find_tick = now;
                    p.hwnd = find_qemu_window(&opts.title_pattern);
                    set_hwnd(p.hwnd);
                }

                // Heartbeat + hook watchdog: a silently removed WH_MOUSE_LL
                // hook leaves NO trace; log liveness every 15 s and
                // re-install when the cursor moved over the QEMU window but
                // the hook saw no event since the last beat.
                if since_ms(now, p.last_hb) >= HEARTBEAT_MS {
                    // I-03: adopt a guest size refreshed off-pump (swap
                    // only on change; a failed refresh keeps the last
                    // good size). Also re-check the pointer grab here -
                    // the post-wait residual of I-01.
                    if let Some(ns) = unpack_guest_size(guest_atomic.load(Ordering::SeqCst)) {
                        if guest_size_changed(p.guest, Some(ns)) {
                            println!(
                                "mouse-bridge: guest size {}x{} -> {}x{}",
                                p.guest.0, p.guest.1, ns.0, ns.1
                            );
                            p.guest = ns;
                        }
                    }
                    maybe_release_grab(p.hwnd);
                    // I-04 backstop: a press still stored at heartbeat
                    // cadence (queued releases drain every pump tick, so
                    // a live release would already have consumed it) with
                    // the button physically up means the release was
                    // missed entirely - cancel it instead of letting it
                    // pair with a later unrelated release, and clear the
                    // hook-side mirror to match.
                    if dangling_press_cancelled(p.press.is_some(), left_button_down()) {
                        p.press = None;
                        hook().press_outstanding.store(false, Ordering::SeqCst);
                        println!(
                            "mouse-bridge: dangling press cancelled (left button physically up, no release seen)"
                        );
                    }
                    let events = hook().events_seen.load(Ordering::SeqCst);
                    let mut cur = POINT::default();
                    let cur_ok = GetCursorPos(&mut cur).is_ok();
                    let moved = cur_ok
                        && (cur.x != p.last_cursor.0 || cur.y != p.last_cursor.1)
                        && inside_client(p.hwnd, cur.x, cur.y);
                    if moved && events == p.last_events {
                        if reinstall_hook().0 == 0 {
                            println!(
                                "mouse-bridge: WARN hook reinstall FAILED (SetWindowsHookExW)"
                            );
                        } else {
                            println!(
                                "mouse-bridge: hook re-installed (input activity but no hook events)"
                            );
                        }
                    }
                    let queue_len = hook().queue.lock().map(|q| q.len()).unwrap_or(0);
                    println!(
                        "mouse-bridge: heartbeat hwnd={} events={} (+{}) queue={} taps={} swipes={} holds={} scrolls={}",
                        p.hwnd.0,
                        events,
                        events - p.last_events,
                        queue_len,
                        p.counters.tap,
                        p.counters.swipe,
                        p.counters.hold,
                        p.counters.scroll
                    );
                    p.last_hb = now;
                    p.last_events = events;
                    if cur_ok {
                        p.last_cursor = (cur.x, cur.y);
                    }
                }

                std::thread::sleep(Duration::from_millis(5));
            }
            // F-03: signal the refresher on EVERY exit path (STOP break,
            // WM_QUIT break, normal loop end) and join it with a short
            // bound, so it cannot outlive the bridge or keep spawning
            // `adb shell wm size` queries after shutdown.
            STOP.store(true, Ordering::SeqCst);
            uninstall_hook();
            if !bounded_join(refresher_thread, HELPER_JOIN_TIMEOUT) {
                println!(
                    "mouse-bridge: WARN guest-size refresher did not stop within {}s (abandoned)",
                    HELPER_JOIN_TIMEOUT.as_secs()
                );
            }
            println!("mouse-bridge: stopped (hook removed)");
            ExitCode::SUCCESS
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The 13 wheel-math checks, mirroring target/wheel-math-check.ps1
    // (11 `Check` assertions + the 3-row fling table collapsed into 2
    // table-driven cases). The PowerShell script asserts on source text
    // because PS has no types; in Rust each invariant is a real value.

    #[test]
    fn wheel_check_01_decode_reads_high_word() {
        // `(short)((d.mouseData >> 16) & 0xFFFF)`: 0x0078_0000 -> 120.
        assert_eq!(wheel_delta(0x0078_0000), 120);
        assert_eq!(wheel_delta(0xFF88_0000), -120);
    }

    #[test]
    fn wheel_check_02_decode_plus_120_wheel_up() {
        assert_eq!(wheel_delta(0x0078_0000), 120);
    }

    #[test]
    fn wheel_check_03_decode_minus_120_wheel_down() {
        assert_eq!(wheel_delta(0xFF88_0000), -120);
    }

    #[test]
    fn wheel_check_04_low_word_is_zero_old_bug() {
        // The low word is key state and always 0; decoding it (the old bug)
        // can never see the notch.
        assert_eq!(0x0078_0000u32 & 0xFFFF, 0);
        assert_eq!(wheel_delta(0x0000_0078), 0);
        assert_ne!(wheel_delta(0x0078_0000), (0x0078_0000u32 & 0xFFFF) as i32);
    }

    #[test]
    fn wheel_check_05_distance_240_px_per_notch() {
        // Shipped formula: `gy2 = gy + round(notches * 240)`. Wheel down
        // (negative notches) = finger up = gy decreases; wheel up increases.
        assert_eq!(scroll_fling(1.0, 500, 1000).0, 500 + 240);
        assert_eq!(scroll_fling(2.0, 500, 1000).0, 500 + 480);
        assert_eq!(scroll_fling(-1.0, 500, 1000).0, 500 - 240);
    }

    #[test]
    fn wheel_check_06_duration_250_per_notch_clamped() {
        assert_eq!(scroll_fling(1.0, 0, 1000).1, 250);
        assert_eq!(scroll_fling(2.0, 0, 1000).1, 500);
        // 3 notches would be 750 ms -> clamped to 600.
        assert_eq!(scroll_fling(3.0, 0, 1000).1, 600);
        // Half a notch truncates to 0 -> floor 250.
        assert_eq!(scroll_fling(0.5, 0, 1000).1, 250);
    }

    #[test]
    fn wheel_check_07_idle_debounce_100ms() {
        assert!(!scroll_ready(120, true, 1000, 1099));
        assert!(scroll_ready(120, true, 1000, 1100));
        // I-08: below one full notch used to never flush (residue stranded
        // until topped up); it now flushes after the partial idle.
        assert!(!scroll_ready(60, true, 1000, 1499));
        assert!(scroll_ready(60, true, 1000, 1500));
        assert!(scroll_ready(60, true, 1000, 2000));
        // Not dirty (already flushed) never flushes.
        assert!(!scroll_ready(120, false, 1000, 2000));
        // Zero accumulation (opposite nudges cancelling) never flushes.
        assert!(!scroll_ready(0, true, 1000, 2000));
        assert_eq!(SCROLL_PARTIAL_IDLE_MS, 500);
    }

    #[test]
    fn wheel_partial_residue_flushes_proportionally() {
        // I-08: sub-notch residue flushes only at the partial idle, and
        // its distance is proportional (half a notch = 120 px) over the
        // 250 ms duration floor - a slow small slide, not a full fling.
        assert!(!scroll_ready(119, true, 0, 499));
        assert!(scroll_ready(119, true, 0, 500));
        assert!(!scroll_ready(-1, true, 0, 499));
        assert!(scroll_ready(-1, true, 0, 500));
        assert_eq!(scroll_fling(0.5, 500, 1000), (620, 250));
        assert_eq!(scroll_fling(-0.5, 500, 1000), (380, 250));
        assert_eq!(scroll_fling(0.25, 500, 1000).0, 560);
    }

    #[test]
    fn scroll_fling_x_mirrors_vertical() {
        // I-08: horizontal axis uses the identical distance/clamp/duration
        // math as the vertical axis (tilt right +, tilt left -).
        for n in [1.0, 2.0, -1.0, 0.5, -0.5] {
            assert_eq!(scroll_fling_x(n, 500, 2000), scroll_fling(n, 500, 2000));
        }
        assert_eq!(scroll_fling_x(1.0, 500, 1000).0, 740);
        assert_eq!(scroll_fling_x(-10.0, 100, 1000).0, 0);
        assert_eq!(scroll_fling_x(10.0, 100, 1000).0, 999);
        assert_eq!(scroll_fling_x(3.0, 0, 1000).1, 600);
    }

    #[test]
    fn release_decision_recovers_outside_release_only_when_outstanding() {
        // I-04 table: inside releases queue as before; an outside release
        // queues (swallowed, clamped by the pump's mapper) only while a
        // press is outstanding, otherwise it passes through to its owner.
        assert_eq!(release_decision(true, true), ReleaseDecision::Queue);
        assert_eq!(release_decision(true, false), ReleaseDecision::Queue);
        assert_eq!(release_decision(false, true), ReleaseDecision::Queue);
        assert_eq!(release_decision(false, false), ReleaseDecision::Pass);
        // The recovered outside release point really does clamp to the
        // nearest guest edge through the existing mapper (the clamp the
        // old inside-only gate made unreachable).
        assert_eq!(
            map_client_to_guest(-50, 99_999, 1280, 720, 1080, 1920),
            Some((0, 1917))
        );
        assert_eq!(
            map_client_to_guest(99_999, -50, 1280, 720, 1080, 1920),
            Some((1079, 0))
        );
    }

    #[test]
    fn dangling_press_cancelled_only_when_button_physically_up() {
        // I-04 heartbeat backstop: cancel only a stored press whose
        // button is physically up; a long hold (still down) and the
        // no-press case are left alone.
        assert!(dangling_press_cancelled(true, false));
        assert!(!dangling_press_cancelled(true, true));
        assert!(!dangling_press_cancelled(false, false));
        assert!(!dangling_press_cancelled(false, true));
    }

    #[test]
    fn wheel_check_08_nowms_arithmetic_is_subtraction() {
        // PS parsed `(Get-NowMs - $x)` as a command call, so the subtraction
        // silently never happened. In Rust these are plain i64 subtractions;
        // pin the semantics (including the pre-epoch/negative direction).
        assert_eq!(since_ms(5100, 5000), 100);
        assert_eq!(since_ms(5000, 5100), -100);
        assert!(!scroll_ready(120, true, 5000, 4900));
    }

    #[test]
    fn wheel_check_09_send_tap_defined() {
        // `function Send-Tap` + the persistent shell line it writes.
        assert_eq!(tap_command(3, 4), "input touchscreen tap 3 4");
    }

    #[test]
    fn injected_commands_use_the_touchscreen_source() {
        // Live A/B (target/battle-104hz-and-bridge.md): FGO on Bliss ignores
        // `input tap` but delivers `input touchscreen tap` at the same
        // coordinates, so every injected gesture names the touchscreen
        // source. The original PowerShell bridge used the plain `input tap` /
        // `input swipe` form.
        assert_eq!(tap_command(720, 600), "input touchscreen tap 720 600");
        assert_eq!(
            swipe_command(720, 600, 720, 300, 250),
            "input touchscreen swipe 720 600 720 300 250"
        );
        // I-10: tap and swipe lines share the `input touchscreen ` prefix
        // and shape, so routing both through the one ordered shell queue
        // (and the detached fallback, which reuses the same line) cannot
        // silently diverge in source or form.
        let tap_line = tap_command(720, 600);
        let swipe_line = swipe_command(720, 600, 720, 300, 250);
        for line in [&tap_line, &swipe_line] {
            assert!(line.starts_with("input touchscreen "), "{line}");
            let words: Vec<&str> = line.split_whitespace().collect();
            assert_eq!(words[..2], ["input", "touchscreen"], "{line}");
            assert_eq!(
                adb_shell_args(line)[..3],
                ["shell", "input", "touchscreen"],
                "{line}"
            );
        }
        assert!(tap_line.starts_with("input touchscreen tap "));
        assert!(swipe_line.starts_with("input touchscreen swipe "));
        // The detached fallback carries exactly the same words after
        // `shell` (what `adb -s <serial> shell ...` executes).
        assert_eq!(
            adb_shell_args(&tap_command(720, 600)),
            ["shell", "input", "touchscreen", "tap", "720", "600"]
        );
        assert_eq!(
            adb_shell_args(&swipe_command(1, 2, 3, 4, 500)),
            [
                "shell",
                "input",
                "touchscreen",
                "swipe",
                "1",
                "2",
                "3",
                "4",
                "500"
            ]
        );
    }

    #[test]
    fn wheel_check_10_tap_branch_uses_send_tap() {
        // Quick press+release classifies as the tap gesture.
        assert_eq!(classify_gesture(0, 100), Some(Gesture::Tap));
        assert_eq!(classify_gesture(7, 399), Some(Gesture::Tap));
    }

    #[test]
    fn wheel_check_11_shell_started_after_guest_size() {
        // The PS check asserts `Start-AdbShell` appears after the guest-size
        // loop. In Rust guest size is a typed precondition: mapping is
        // impossible without it (`run_bridge` also starts the shell only
        // after the size wait).
        assert_eq!(map_client_to_guest(10, 10, 100, 100, 0, 0), None);
        assert_eq!(map_client_to_guest(10, 10, 0, 0, 1080, 1920), None);
        assert!(map_client_to_guest(10, 10, 100, 100, 1080, 1920).is_some());
    }

    #[test]
    fn wheel_check_12_fling_table_1_2_3_notches() {
        // The script's printed table: n notches -> n*240 px over
        // clamp(n*250, 250, 600) ms.
        for n in 1..=3 {
            let (gy2, dur) = scroll_fling(f64::from(n), 1000, 2000);
            assert_eq!(gy2 - 1000, n * 240, "n={n}");
            assert_eq!(dur, i64::from(n * 250).min(600), "n={n}");
        }
    }

    #[test]
    fn wheel_check_13_fling_clamps_to_guest_edges() {
        assert_eq!(scroll_fling(-10.0, 100, 1000).0, 0);
        assert_eq!(scroll_fling(10.0, 100, 1000).0, 999);
        assert_eq!(scroll_fling(-10.0, 0, 1000).0, 0);
    }

    // Tap/hold/drag thresholds (the same fixed semantics as the PS pump).

    #[test]
    fn gesture_thresholds() {
        // Move threshold (guest px, I-07): 7 guest px is still a tap/hold,
        // 8 guest px becomes a drag.
        assert_eq!(classify_gesture(7, 100), Some(Gesture::Tap));
        assert_eq!(
            classify_gesture(8, 100),
            Some(Gesture::Drag { dur_ms: 100 })
        );
        // Hold threshold: 399 ms is a tap, 400 ms a hold.
        assert_eq!(classify_gesture(0, 399), Some(Gesture::Tap));
        assert_eq!(
            classify_gesture(0, 400),
            Some(Gesture::Hold { dur_ms: 400 })
        );
        // Duration clamps.
        assert_eq!(
            classify_gesture(8, 10),
            Some(Gesture::Drag {
                dur_ms: DRAG_MIN_MS
            })
        );
        assert_eq!(
            classify_gesture(8, 4000),
            Some(Gesture::Drag {
                dur_ms: DRAG_MAX_MS
            })
        );
        assert_eq!(
            classify_gesture(0, 4500),
            Some(Gesture::Hold {
                dur_ms: HOLD_MAX_MS
            })
        );
        // Stale press (>5 s) is dropped, never paired with a later release.
        assert_eq!(classify_gesture(0, 5001), None);
        assert_eq!(classify_gesture(0, 9999), None);
    }

    // Injected-click classification (LLMHF_INJECTED / LLMHF_LOWER_IL_INJECTED).

    #[test]
    fn hook_flags_injected_decodes_both_bits() {
        assert!(!hook_flags_injected(0));
        assert!(hook_flags_injected(LLMHF_INJECTED_BITS));
        assert!(hook_flags_injected(LLMHF_LOWER_IL_INJECTED_BITS));
        assert!(hook_flags_injected(
            LLMHF_INJECTED_BITS | LLMHF_LOWER_IL_INJECTED_BITS
        ));
        // Unrelated flag bits (e.g. LLMHF_INPUT_QUEUE bit 3) stay physical.
        assert!(!hook_flags_injected(0x8));
        assert!(!hook_flags_injected(0xFFFF_FFFC));
    }

    #[test]
    fn injected_click_with_cursor_drift_is_tap_at_press_point() {
        // The replay bug: a synthetic mouse_event press+release (90 ms)
        // while the physical host mouse moved >8 guest px. The release
        // point is drifted; an injected pair must still be a Tap anchored
        // at the press point.
        let press = (500, 400);
        let drifted_release = (560, 440); // 60 guest px away
        assert_eq!(guest_move_distance(press, drifted_release), 60);
        assert_eq!(
            classify_press_release(GestureInput {
                press,
                release: drifted_release,
                dur_ms: 90,
                injected: true,
            }),
            Some(Gesture::Tap)
        );
        // Even an extreme drift cannot fake a drag for an injected click.
        assert_eq!(
            classify_press_release(GestureInput {
                press,
                release: (1079, 1919),
                dur_ms: 10,
                injected: true,
            }),
            Some(Gesture::Tap)
        );
    }

    #[test]
    fn physical_click_with_cursor_drift_is_drag_unchanged() {
        // Physical semantics are byte-for-byte unchanged: release drift
        // >= 8 guest px is still a drag, at the actual release point.
        let input = GestureInput {
            press: (500, 400),
            release: (508, 400),
            dur_ms: 100,
            injected: false,
        };
        assert_eq!(guest_move_distance(input.press, input.release), 8);
        assert_eq!(
            classify_press_release(input),
            Some(Gesture::Drag { dur_ms: 100 })
        );
        // The legacy pure classifier gives the same answer.
        assert_eq!(
            classify_gesture(8, 100),
            Some(Gesture::Drag { dur_ms: 100 })
        );
    }

    #[test]
    fn injected_hold_threshold_and_stale_press() {
        // Injected gestures classify by duration alone at the press point:
        // 399 ms is a tap, 400 ms a hold, clamped/stale as for physical.
        let pair = |dur_ms: i64| GestureInput {
            press: (300, 300),
            release: (900, 900), // large drift: must be ignored
            dur_ms,
            injected: true,
        };
        assert_eq!(classify_press_release(pair(399)), Some(Gesture::Tap));
        assert_eq!(
            classify_press_release(pair(400)),
            Some(Gesture::Hold { dur_ms: 400 })
        );
        assert_eq!(
            classify_press_release(pair(4500)),
            Some(Gesture::Hold {
                dur_ms: HOLD_MAX_MS
            })
        );
        assert_eq!(classify_press_release(pair(5001)), None);
    }

    #[test]
    fn mismatched_press_release_flags_resolve_by_press() {
        // The press is the gesture origin, so its flag decides the mode for
        // both mismatch directions. This keeps every outcome deterministic
        // and never changes the behaviour of a purely physical press.
        assert!(pair_injected(true, false));
        assert!(!pair_injected(false, true));
        // Injected press + physical release: still a Tap at the press point.
        assert_eq!(
            classify_press_release(GestureInput {
                press: (100, 100),
                release: (400, 400),
                dur_ms: 90,
                injected: pair_injected(true, false),
            }),
            Some(Gesture::Tap)
        );
        // Physical press + injected release: physical semantics retained.
        assert_eq!(
            classify_press_release(GestureInput {
                press: (100, 100),
                release: (108, 100),
                dur_ms: 90,
                injected: pair_injected(false, true),
            }),
            Some(Gesture::Drag { dur_ms: 90 })
        );
    }

    #[test]
    fn guest_move_distance_is_chebyshev_in_guest_px() {
        // I-07: same point, axis moves, diagonal = max axis, both signs.
        assert_eq!(guest_move_distance((100, 100), (100, 100)), 0);
        assert_eq!(guest_move_distance((100, 100), (103, 100)), 3);
        assert_eq!(guest_move_distance((100, 100), (100, 97)), 3);
        assert_eq!(guest_move_distance((100, 100), (120, 115)), 20);
        assert_eq!(guest_move_distance((100, 100), (80, 90)), 20);
        assert_eq!(guest_move_distance((720, 600), (712, 601)), 8);
    }

    #[test]
    fn guest_px_threshold_scales_with_window() {
        // I-07 scale regressions: the threshold is 8 GUEST px, so its host
        // meaning follows the window/guest ratio instead of being fixed.
        // Fullscreen 2560-wide window over a 1024 guest: 8 host px of
        // jitter is only ~3 guest px and must stay a tap (8 host px would
        // have dragged under the old screen-px threshold).
        let press = map_client_to_guest(1280, 720, 2560, 1440, 1024, 576).unwrap();
        let release = map_client_to_guest(1288, 720, 2560, 1440, 1024, 576).unwrap();
        assert_eq!(press, (512, 288));
        assert_eq!(guest_move_distance(press, release), 3);
        assert_eq!(
            classify_gesture(guest_move_distance(press, release), 100),
            Some(Gesture::Tap)
        );
        // Tiny window: 7 host px is ~20 guest px and must drag (7 host px
        // would have stayed a tap under the old threshold).
        let press = map_client_to_guest(128, 128, 256, 256, 720, 720).unwrap();
        let release = map_client_to_guest(135, 128, 256, 256, 720, 720).unwrap();
        assert_eq!(press, (360, 360));
        assert_eq!(guest_move_distance(press, release), 20);
        assert_eq!(
            classify_gesture(guest_move_distance(press, release), 100),
            Some(Gesture::Drag { dur_ms: 100 })
        );
    }

    #[test]
    fn press_guest_point_is_frozen_at_capture() {
        // I-05 invariant, via the pure mapper: the press guest point is
        // mapped with the rect at press time and stored; resizing the
        // client afterwards changes the LIVE re-map of the same client
        // coords but not the stored point.
        let captured = map_client_to_guest(320, 180, 1280, 720, 1080, 1920);
        assert_eq!(captured, Some((270, 480)));
        let live_after_resize = map_client_to_guest(320, 180, 2560, 1440, 1080, 1920);
        assert_eq!(live_after_resize, Some((135, 240)));
        assert_ne!(captured, live_after_resize);
    }

    #[test]
    fn guest_refresh_due_cadence() {
        // I-03: not due before the interval, due exactly at it, and a
        // backwards clock is never due.
        assert!(!guest_refresh_due(29_999, 0));
        assert!(guest_refresh_due(30_000, 0));
        assert!(guest_refresh_due(30_001, 0));
        assert!(!guest_refresh_due(39_999, 10_000));
        assert!(guest_refresh_due(40_000, 10_000));
        assert!(!guest_refresh_due(0, 10_000));
        assert!(!guest_refresh_due(9_999, 10_000));
        // Periodic hits on the refresh cadence (caller stamps `last`).
        let mut last = -GUEST_REFRESH_MS;
        let mut hits = Vec::new();
        for now in (0..=60_000).step_by(5_000) {
            if guest_refresh_due(now, last) {
                hits.push(now);
                last = now;
            }
        }
        assert_eq!(hits, [0, 30_000, 60_000]);
    }

    #[test]
    fn pack_unpack_guest_size_round_trip_and_rejects_invalid() {
        // I-03 handoff encoding: valid sizes round-trip; 0 and negative
        // dimensions (in either half) are rejected.
        for size in [(1080, 1920), (720, 1280), (1, 1)] {
            assert_eq!(
                unpack_guest_size(pack_guest_size(size.0, size.1)),
                Some(size)
            );
        }
        assert_eq!(unpack_guest_size(0), None);
        assert_eq!(unpack_guest_size(pack_guest_size(0, 1920)), None);
        assert_eq!(unpack_guest_size(pack_guest_size(1080, 0)), None);
        assert_eq!(unpack_guest_size(pack_guest_size(-1, 1920)), None);
        assert_eq!(unpack_guest_size(pack_guest_size(1080, -1)), None);
    }

    #[test]
    fn guest_size_changed_only_on_change() {
        // I-03 swap decision: a new size swaps, the same size or a failed
        // query (`None`) keeps the pump's current size.
        let old = (1080, 1920);
        assert!(guest_size_changed(old, Some((720, 1280))));
        assert!(guest_size_changed(old, Some((1920, 1080))));
        assert!(!guest_size_changed(old, Some(old)));
        assert!(!guest_size_changed(old, None));
    }

    #[test]
    fn duration_wraps_across_49_day_boundary() {
        // press just before the u32 wrap, release just after it.
        assert_eq!(wrap_duration_ms(100, u32::MAX - 50), 151);
        assert_eq!(wrap_duration_ms(5000, 4000), 1000);
    }

    #[test]
    fn guest_size_prefers_override() {
        let out = "Physical size: 1080x1920\nOverride size: 720x1280\n";
        assert_eq!(parse_wm_size(out), Some((720, 1280)));
        assert_eq!(
            parse_wm_size("Physical size: 1080x1920\n"),
            Some((1080, 1920))
        );
        assert_eq!(parse_wm_size("garbage"), None);
        // Malformed override falls back to physical.
        assert_eq!(
            parse_wm_size("Override size: junk\nPhysical size: 800x600\n"),
            Some((800, 600))
        );
    }

    #[test]
    fn client_to_guest_mapping_is_window_relative() {
        // Center of a 1280x720 client on a 1080x1920 guest.
        assert_eq!(
            map_client_to_guest(640, 360, 1280, 720, 1080, 1920),
            Some((540, 960))
        );
        // Negative / oversize client coords clamp to the nearest edge.
        assert_eq!(
            map_client_to_guest(-100, -100, 1280, 720, 1080, 1920),
            Some((0, 0))
        );
        // Bottom-right client pixel: 719/720 * 1920 rounds to 1917; the
        // guest-height clamp is an upper bound, not a snap to the edge.
        assert_eq!(
            map_client_to_guest(99999, 99999, 1280, 720, 1080, 1920),
            Some((1079, 1917))
        );
    }

    #[test]
    fn startup_hook_installed_before_first_poll() {
        // I-01: the very first wait step must install the hook (the caller
        // installs before connect/poll), and only once.
        let first = startup_decision(false, false, false, 0, 0, -STARTUP_GRAB_RECHECK_MS);
        assert!(first.install_hook);
        assert!(!first.abort);
        let next = startup_decision(true, false, false, 0, 0, -STARTUP_GRAB_RECHECK_MS);
        assert!(!next.install_hook);
    }

    #[test]
    fn startup_grab_recheck_is_periodic() {
        // Rechecks fire on the STARTUP_GRAB_RECHECK_MS cadence, stamped by
        // the caller, never between beats.
        let mut last = -STARTUP_GRAB_RECHECK_MS;
        let mut hits = Vec::new();
        for now in (0..=5000).step_by(250) {
            let d = startup_decision(true, false, false, 0, now, last);
            if d.recheck_grab {
                hits.push(now);
                last = now;
            }
        }
        assert_eq!(hits, [0, 1000, 2000, 3000, 4000, 5000]);
        // A last-recheck in the future is never due.
        assert!(!startup_decision(true, false, false, 0, 1000, 5000).recheck_grab);
    }

    #[test]
    fn startup_wait_timeout_still_bounded() {
        // Simulate the caller: poll (fail), advance by ADB_SIZE_POLL_S,
        // repeat. Abort must land exactly when the budget is spent -
        // finite polls, no install/recheck on the aborting step.
        let mut waited_s = 0;
        let mut polls = 0;
        loop {
            let d = startup_decision(true, false, false, waited_s, 0, 0);
            if d.abort {
                assert_eq!(waited_s, ADB_WAIT_S);
                assert!(!d.install_hook && !d.recheck_grab);
                break;
            }
            polls += 1;
            waited_s += ADB_SIZE_POLL_S;
            assert!(polls <= ADB_WAIT_S / ADB_SIZE_POLL_S, "wait not bounded");
        }
        assert_eq!(polls, ADB_WAIT_S / ADB_SIZE_POLL_S);
        // Overshoot and an explicit stop both abort immediately.
        assert!(startup_decision(true, false, false, ADB_WAIT_S + 1, 0, 0).abort);
        assert!(startup_decision(true, false, true, 0, 0, 0).abort);
    }

    #[test]
    fn startup_no_decisions_after_size_known() {
        // Once the size is known the wait loop has exited: no install, no
        // recheck, no abort - post-wait behavior is unchanged even if the
        // budget/stop inputs look abort-worthy.
        for hook_installed in [false, true] {
            for stop in [false, true] {
                let d = startup_decision(hook_installed, true, stop, ADB_WAIT_S, 999_999, -1);
                assert_eq!(
                    d,
                    StartupDecision {
                        install_hook: false,
                        recheck_grab: false,
                        abort: false,
                    }
                );
            }
        }
    }

    #[test]
    fn detach_running_child_expires_at_timeout() {
        // P2-13: a still-running detached adb child is kept only within
        // the timeout (10 s; `adb input` settles in ~1 s) and killed +
        // reaped at/after it. The tracked set is hard-capped.
        use std::time::Duration;
        assert_eq!(ADB_DETACH_TIMEOUT, Duration::from_secs(10));
        assert_eq!(ADB_DETACH_MAX_CHILDREN, 64);
        for (elapsed, want) in [
            (Duration::ZERO, DetachPurge::Keep),
            (Duration::from_millis(9_999), DetachPurge::Keep),
            (Duration::from_secs(10), DetachPurge::KillAndDrop),
            (Duration::from_secs(60), DetachPurge::KillAndDrop),
        ] {
            assert_eq!(
                detach_purge_decision(DetachPoll::Running, elapsed, ADB_DETACH_TIMEOUT),
                want,
                "elapsed={elapsed:?}"
            );
        }
    }

    #[test]
    fn detach_finished_drops_and_failed_kills_at_any_age() {
        // P2-13: finished children are dropped without a kill at any age;
        // a failed wait is kill-worthy even when young (the pre-fix
        // `retain_mut` silently dropped `Err` children unkilled).
        use std::time::Duration;
        for elapsed in [Duration::ZERO, Duration::from_secs(60)] {
            assert_eq!(
                detach_purge_decision(DetachPoll::Finished, elapsed, ADB_DETACH_TIMEOUT),
                DetachPurge::Drop,
                "elapsed={elapsed:?}"
            );
            assert_eq!(
                detach_purge_decision(DetachPoll::Failed, elapsed, ADB_DETACH_TIMEOUT),
                DetachPurge::KillAndDrop,
                "elapsed={elapsed:?}"
            );
        }
    }

    #[test]
    fn dispatch_queued_selects_shell_else_detached_fallback() {
        // I-10 decision level (ordering itself is the mpsc FIFO property
        // of the `cfg(windows)` sink; there is no fake-process harness):
        // a successful `try_send` keeps the line on the ordered shell,
        // anything else takes the P2-13-bounded detached fallback.
        assert_eq!(dispatch_queued(true), Dispatch::Shell);
        assert_eq!(dispatch_queued(false), Dispatch::DetachedFallback);
        // The queue the decision guards is the spec'd bound of 8.
        assert_eq!(ADB_SHELL_QUEUE_CAPACITY, 8);
        // A rapid tap -> drag -> tap -> scroll burst with room in the
        // queue dispatches every line to the shell, in order.
        let burst: Vec<Dispatch> = [true, true, true, true]
            .iter()
            .map(|q| dispatch_queued(*q))
            .collect();
        assert_eq!(burst, [Dispatch::Shell; 4]);
        // A single full-queue moment falls back for that line only.
        let mixed: Vec<Dispatch> = [true, false, true]
            .iter()
            .map(|q| dispatch_queued(*q))
            .collect();
        assert_eq!(
            mixed,
            [Dispatch::Shell, Dispatch::DetachedFallback, Dispatch::Shell]
        );
    }

    #[test]
    fn options_parse_like_the_ps_param_block() {
        let args: Vec<String> = [
            "bridge",
            "--title-pattern",
            "zs",
            "--adb-serial",
            "1.2.3.4:5555",
            "--dry-run",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let o = parse_options(&args);
        assert_eq!(o.title_pattern, "zs");
        assert_eq!(o.adb_serial, "1.2.3.4:5555");
        assert!(o.dry_run);
        assert_eq!(o.adb, None);
        assert_eq!(
            parse_options(&["bridge".to_string()]),
            BridgeOptions::default()
        );
    }

    #[test]
    fn startup_probe_and_join_timeouts_are_bounded() {
        // F-01: every startup adb call is bounded, and the pump-side
        // worker deadline exceeds the two internally-bounded calls so it
        // never abandons a call that is about to return. F-02/F-03: helper
        // joins are bounded too.
        assert_eq!(
            ADB_STARTUP_PROBE_TIMEOUT,
            std::time::Duration::from_secs(10)
        );
        assert!(ADB_STARTUP_WORKER_DEADLINE > ADB_STARTUP_PROBE_TIMEOUT * 2);
        assert_eq!(HELPER_JOIN_TIMEOUT, std::time::Duration::from_secs(2));
    }

    #[test]
    fn pump_wait_decision_abort_wins_over_delivery() {
        // F-01: Ctrl+C / WM_QUIT during a startup adb call must still stop
        // the bridge, even if the worker result arrived at the same slice.
        assert_eq!(
            pump_wait_decision(true, true, false, false),
            PumpWaitDecision::Abort
        );
        assert_eq!(
            pump_wait_decision(true, false, true, false),
            PumpWaitDecision::Abort
        );
        assert_eq!(
            pump_wait_decision(true, false, false, true),
            PumpWaitDecision::Deliver
        );
        assert_eq!(
            pump_wait_decision(false, false, false, true),
            PumpWaitDecision::Expire
        );
        assert_eq!(
            pump_wait_decision(false, false, false, false),
            PumpWaitDecision::Continue
        );
    }

    #[test]
    fn join_poll_joins_finished_detaches_expired() {
        // F-02/F-03: a finished helper is joined even at the deadline, an
        // unfinished one is abandoned only after the deadline, else wait.
        assert_eq!(join_poll(true, false), JoinPoll::Join);
        assert_eq!(join_poll(true, true), JoinPoll::Join);
        assert_eq!(join_poll(false, false), JoinPoll::Wait);
        assert_eq!(join_poll(false, true), JoinPoll::Detach);
    }

    #[test]
    fn bounded_join_joins_fast_and_detaches_slow() {
        // No real adb: plain threads only. A quick helper joins promptly;
        // a wedged helper is abandoned at the deadline rather than hanging.
        let quick = std::thread::spawn(|| {});
        assert!(bounded_join(quick, HELPER_JOIN_TIMEOUT));
        let wedged =
            std::thread::spawn(|| std::thread::sleep(std::time::Duration::from_millis(80)));
        assert!(!bounded_join(wedged, std::time::Duration::from_millis(5)));
    }

    #[test]
    fn multiple_qemu_window_warning_only_on_ambiguity() {
        // F-04: 0/1 matches stay silent (existing behavior); 2+ name every
        // title and the deterministic first pick.
        assert_eq!(multiple_qemu_window_warning(&[], "zs"), None);
        assert_eq!(
            multiple_qemu_window_warning(&["zs-alpha".to_string()], "zs"),
            None
        );
        let two = ["zs-alpha".to_string(), "zs-beta".to_string()];
        let warning = multiple_qemu_window_warning(&two, "zs").unwrap();
        assert!(warning.contains("2 QEMU windows match 'zs'"));
        assert!(warning.contains("using first: 'zs-alpha'"));
        assert!(warning.contains("'zs-beta'"));
        let three = ["zs-a".to_string(), "zs-b".to_string(), "zs-c".to_string()];
        assert!(multiple_qemu_window_warning(&three, "zs")
            .unwrap()
            .contains("3 QEMU windows match 'zs'"));
    }
}
