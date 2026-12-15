//! Host-side input probe (`zero-sail input-probe`).
//!
//! Finds the QEMU window by title prefix, restores/focuses it, synthesizes
//! mouse clicks/drags and key presses via `SendInput`, and captures
//! client-area screenshots before/after each action with a full-frame
//! pixel-diff percentage report. Coordinates are fractions (0..1) of the
//! window CLIENT area by default, or client pixels when prefixed with
//! `px:`. The cursor is positioned with `SetCursorPos` (raw screen
//! coordinates, exact on every monitor); SendInput ABSOLUTE normalization
//! maps to the primary monitor on multi-monitor hosts and is not used.
//!
//! Screenshots are saved as 32-bit BMP (the PS probe saved PNG) so the
//! diff needs no image codec; the diff itself is computed from the raw
//! BGRA buffers exactly like the C# helper: R/G/B compared, alpha
//! ignored, threshold 0, rounded to 3 decimals.

// Most helpers below are used only by the Windows implementation
// or by unit tests; do not flag them as dead code on other hosts.
#![cfg_attr(not(windows), allow(dead_code))]

use std::path::PathBuf;
use std::process::ExitCode;

// ------------------------------------------------- pure helpers (tested)

/// Resolve one coordinate token to a client-area pixel in `[0, extent-1]`.
/// `px:N` is a client pixel; anything else is a 0..1 client fraction
/// (clamped into range, like the PS probe's warning-then-clamp).
pub fn resolve_coord_token(token: &str, extent: i32) -> Result<i32, String> {
    if extent <= 0 {
        return Err(format!("client extent is {extent}"));
    }
    let client = if let Some(rest) = token.strip_prefix("px:") {
        let num: f64 = rest
            .parse()
            .map_err(|_| format!("bad pixel coordinate '{token}'"))?;
        num.round() as i32
    } else {
        let mut frac: f64 = token
            .parse()
            .map_err(|_| format!("bad coordinate '{token}'"))?;
        frac = frac.clamp(0.0, 1.0);
        (frac * f64::from(extent)).round() as i32
    };
    Ok(client.clamp(0, extent - 1))
}

/// Full-frame diff: percentage of pixels whose R/G/B channels differ by
/// more than `threshold` (alpha ignored). Returns `-1.0` on a buffer/size
/// mismatch (the PS probe returns -1 for missing/mismatched images).
/// Rounded to 3 decimals.
pub fn diff_percent(
    a: &[u8],
    b: &[u8],
    width: usize,
    height: usize,
    stride: usize,
    threshold: i32,
) -> f64 {
    let total = width.saturating_mul(height);
    if total == 0 {
        return 0.0;
    }
    let length = stride.saturating_mul(height);
    if a.len() < length || b.len() < length {
        return -1.0;
    }
    let mut changed: u64 = 0;
    for y in 0..height {
        let row = y * stride;
        for x in 0..width {
            let i = row + x * 4;
            if (i32::from(a[i]) - i32::from(b[i])).abs() > threshold
                || (i32::from(a[i + 1]) - i32::from(b[i + 1])).abs() > threshold
                || (i32::from(a[i + 2]) - i32::from(b[i + 2])).abs() > threshold
            {
                changed += 1;
            }
        }
    }
    let pct = changed as f64 / total as f64 * 100.0;
    (pct * 1000.0).round() / 1000.0
}

/// Virtual-key code for a key name (case-insensitive), mirroring the PS
/// probe's map: named keys, A-Z / 0-9 by ASCII, everything else an error.
pub fn vk_for_key(name: &str) -> Result<u16, String> {
    let key = name.to_uppercase();
    let vk = match key.as_str() {
        "ESC" => 0x1B,
        "BACK" => 0x08,
        "TAB" => 0x09,
        "ENTER" => 0x0D,
        "MENU" => 0x12,
        "CAPSLOCK" => 0x14,
        "LSHIFT" => 0xA0,
        "RSHIFT" => 0xA1,
        "LCTRL" => 0xA2,
        "RCTRL" => 0xA3,
        "LWIN" => 0x5B,
        "RWIN" => 0x5C,
        "SPACE" => 0x20,
        "PRIOR" | "PAGEUP" => 0x21,
        "NEXT" | "PAGEDOWN" => 0x22,
        "END" => 0x23,
        "HOME" => 0x24,
        "LEFT" => 0x25,
        "UP" => 0x26,
        "RIGHT" => 0x27,
        "DOWN" => 0x28,
        "SELECT" => 0x29,
        "PRINT" => 0x2A,
        "EXECUTE" => 0x2B,
        "PRINTSCREEN" => 0x2C,
        "INSERT" => 0x2D,
        "DELETE" => 0x2E,
        "HELP" => 0x2F,
        "APPS" => 0x5D,
        "MINUS" => 0xBD,
        "EQUALS" => 0xBB,
        "LEFTBRACKET" => 0xDB,
        "RIGHTBRACKET" => 0xDD,
        "SEMICOLON" => 0xBA,
        "QUOTE" => 0xDE,
        "BACKSLASH" => 0xDC,
        "COMMA" => 0xBC,
        "PERIOD" => 0xBE,
        "SLASH" => 0xBF,
        "BACKTICK" => 0xC0,
        "NUMPAD0" => 0x60,
        "NUMPAD1" => 0x61,
        "NUMPAD2" => 0x62,
        "NUMPAD3" => 0x63,
        "NUMPAD4" => 0x64,
        "NUMPAD5" => 0x65,
        "NUMPAD6" => 0x66,
        "NUMPAD7" => 0x67,
        "NUMPAD8" => 0x68,
        "NUMPAD9" => 0x69,
        "MULTIPLY" => 0x6A,
        "ADD" => 0x6B,
        "SUBTRACT" => 0x6D,
        "DECIMAL" => 0x6E,
        "DIVIDE" => 0x6F,
        "F1" => 0x70,
        "F2" => 0x71,
        "F3" => 0x72,
        "F4" => 0x73,
        "F5" => 0x74,
        "F6" => 0x75,
        "F7" => 0x76,
        "F8" => 0x77,
        "F9" => 0x78,
        "F10" => 0x79,
        "F11" => 0x7A,
        "F12" => 0x7B,
        "NUMLOCK" => 0x90,
        "SCROLL" => 0x91,
        "SHIFT" => 0x10,
        "CTRL" => 0xA2,
        "ALT" => 0x12,
        other => {
            let bytes = other.as_bytes();
            if bytes.len() == 1 && (bytes[0].is_ascii_uppercase() || bytes[0].is_ascii_digit()) {
                u16::from(bytes[0])
            } else {
                return Err(format!(
                    "unknown key name '{name}' (supported: ESC, ENTER, BACK, HOME, END, TAB, \
                     SPACE, MENU, arrows, F1-F12, A-Z, 0-9, NUMPAD0-9, punctuation names)"
                ));
            }
        }
    };
    Ok(vk)
}

/// Split an actions string on `;` (trim, drop empties), like the PS probe.
pub fn action_list(actions: &str) -> Vec<String> {
    actions
        .split(';')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// Upper bound for a CLI drag duration in ms (10 s). Without it, a
/// malformed action carrying `u32::MAX` would interpolate ~268 M points
/// (~4 GB Vec) and sleep for days (F-11).
pub const MAX_DRAG_MS: u32 = 10_000;
/// Defense-in-depth cap on interpolation points for direct callers of
/// [`drag_steps`]; the CLI duration cap keeps the count well below this.
pub const MAX_DRAG_STEPS: usize = 1000;

/// Parse and bound a drag duration token. Non-numeric, zero, and absurd
/// (> `MAX_DRAG_MS`) values get a descriptive parse error instead of
/// driving an unbounded allocation/sleep loop.
pub fn parse_drag_duration(token: &str) -> Result<u32, String> {
    let dur: u32 = token
        .parse()
        .map_err(|_| format!("drag duration must be a positive integer in ms, got '{token}'"))?;
    if dur == 0 {
        return Err(format!("drag duration must be > 0 ms, got '{token}'"));
    }
    if dur > MAX_DRAG_MS {
        return Err(format!(
            "drag duration {dur}ms exceeds {MAX_DRAG_MS}ms maximum"
        ));
    }
    Ok(dur)
}

/// GDI handle validity: `CreateCompatibleDC`/`CreateCompatibleBitmap`
/// fail with NULL (0) and `SelectObject` fails with NULL or HGDI_ERROR
/// (-1). Only positive handles are usable. Pure so the check is
/// unit-testable without a live GUI (F-12).
fn gdi_handle_ok(handle: isize) -> bool {
    handle > 0
}

/// Drag interpolation in screen pixels: `steps` samples (>= 2) and the
/// per-step sleep, mirroring the PS probe's 16 ms cadence math. The step
/// count is capped at [`MAX_DRAG_STEPS`] even for direct callers.
pub fn drag_steps(from: (i32, i32), to: (i32, i32), dur_ms: u32) -> (Vec<(i32, i32)>, u32) {
    let steps = ((f64::from(dur_ms) / 16.0).ceil() as u32)
        .max(2)
        .min(MAX_DRAG_STEPS as u32);
    let per_step = ((f64::from(dur_ms) / f64::from(steps)).round() as u32).max(1);
    let mut pts = Vec::with_capacity(steps as usize);
    for i in 1..=steps {
        let t = f64::from(i) / f64::from(steps);
        let ix = (f64::from(from.0) + (f64::from(to.0 - from.0) * t)).round() as i32;
        let iy = (f64::from(from.1) + (f64::from(to.1 - from.1) * t)).round() as i32;
        pts.push((ix, iy));
    }
    (pts, per_step)
}

// ---------------------------------------------------------------- options

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeOptions {
    pub title_pattern: String,
    pub timeout_sec: u64,
    pub actions: String,
    pub out_dir: PathBuf,
    pub list_windows: bool,
    pub no_screenshots: bool,
}

impl Default for ProbeOptions {
    fn default() -> Self {
        Self {
            title_pattern: "qemu".to_string(),
            timeout_sec: 10,
            actions: String::new(),
            out_dir: PathBuf::from("images/input-probe"),
            list_windows: false,
            no_screenshots: false,
        }
    }
}

/// Parse `input-probe` options (`args[0]` is the subcommand name).
pub fn parse_options(args: &[String]) -> ProbeOptions {
    let mut o = ProbeOptions::default();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--title-pattern" => {
                if let Some(v) = args.get(i + 1) {
                    o.title_pattern = v.clone();
                    i += 1;
                }
            }
            "--timeout" => {
                if let Some(v) = args.get(i + 1) {
                    o.timeout_sec = v.parse().unwrap_or(o.timeout_sec);
                    i += 1;
                }
            }
            "--actions" => {
                if let Some(v) = args.get(i + 1) {
                    o.actions = v.clone();
                    i += 1;
                }
            }
            "--out-dir" => {
                if let Some(v) = args.get(i + 1) {
                    o.out_dir = PathBuf::from(v);
                    i += 1;
                }
            }
            "--list-windows" => o.list_windows = true,
            "--no-screenshots" => o.no_screenshots = true,
            _ => {}
        }
        i += 1;
    }
    o
}

/// Entry point for `zero-sail input-probe`.
pub fn run(args: &[String]) -> ExitCode {
    let opts = parse_options(args);
    #[cfg(windows)]
    {
        win::run_probe(&opts)
    }
    #[cfg(not(windows))]
    {
        let _ = &opts;
        eprintln!("input-probe: window capture/injection is Windows-only");
        ExitCode::FAILURE
    }
}

// ------------------------------------------------------------ windows impl
#[cfg(windows)]
mod win {
    use super::*;
    use std::time::{Duration, Instant};

    use windows::Win32::Foundation::{BOOL, HWND, LPARAM, POINT, RECT};
    use windows::Win32::Graphics::Gdi::{
        BitBlt, ClientToScreen, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject,
        GetDC, GetDIBits, ReleaseDC, SelectObject, BITMAPINFO, DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        SendInput, INPUT, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
        KEYEVENTF_KEYUP, MOUSEINPUT, MOUSE_EVENT_FLAGS, VIRTUAL_KEY,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetClientRect, GetForegroundWindow, GetWindowTextLengthW, GetWindowTextW,
        GetWindowThreadProcessId, IsWindowVisible, SetCursorPos, SetForegroundWindow, ShowWindow,
        SW_RESTORE,
    };

    #[derive(Debug, Clone)]
    struct WindowInfo {
        hwnd: HWND,
        pid: u32,
        title: String,
    }

    struct WinMap {
        origin_x: i32,
        origin_y: i32,
        width: i32,
        height: i32,
    }

    fn log(level: &str, msg: &str) {
        println!("[{level}] {msg}");
    }

    unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let out = &mut *(lparam.0 as *mut Vec<WindowInfo>);
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return BOOL(1);
        }
        let mut buf = vec![0u16; len as usize + 1];
        let got = GetWindowTextW(hwnd, &mut buf);
        if got <= 0 {
            return BOOL(1);
        }
        let title = String::from_utf16_lossy(&buf[..got as usize]);
        if title.is_empty() {
            return BOOL(1);
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        out.push(WindowInfo { hwnd, pid, title });
        BOOL(1)
    }

    unsafe fn enum_windows() -> Vec<WindowInfo> {
        let mut out: Vec<WindowInfo> = Vec::new();
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut out as *mut _ as isize));
        out
    }

    unsafe fn client_map(hwnd: HWND) -> Result<WinMap, String> {
        let mut rect = RECT::default();
        GetClientRect(hwnd, &mut rect).map_err(|e| format!("GetClientRect failed: {e}"))?;
        let mut origin = POINT { x: 0, y: 0 };
        if !ClientToScreen(hwnd, &mut origin).as_bool() {
            return Err("ClientToScreen failed".to_string());
        }
        Ok(WinMap {
            origin_x: origin.x,
            origin_y: origin.y,
            width: rect.right - rect.left,
            height: rect.bottom - rect.top,
        })
    }

    /// Client-area screenshot as top-down 32-bit BGRA.
    unsafe fn capture_client(map: &WinMap) -> Result<Vec<u8>, String> {
        let (w, h) = (map.width, map.height);
        if w <= 0 || h <= 0 {
            return Err("client rect has zero size".to_string());
        }
        let screen = GetDC(HWND::default());
        if !gdi_handle_ok(screen.0) {
            return Err("GetDC failed".to_string());
        }
        // Validate every GDI handle before passing it on: on failure,
        // clean up only the resources that were successfully created and
        // return a descriptive error instead of using a null/error handle
        // (F-12).
        let mem = CreateCompatibleDC(screen);
        if !gdi_handle_ok(mem.0) {
            let _ = ReleaseDC(HWND::default(), screen);
            return Err("CreateCompatibleDC failed".to_string());
        }
        let bmp = CreateCompatibleBitmap(screen, w, h);
        if !gdi_handle_ok(bmp.0) {
            let _ = DeleteDC(mem);
            let _ = ReleaseDC(HWND::default(), screen);
            return Err("CreateCompatibleBitmap failed".to_string());
        }
        let old: HGDIOBJ = SelectObject(mem, bmp);
        if !gdi_handle_ok(old.0) {
            let _ = DeleteObject(bmp);
            let _ = DeleteDC(mem);
            let _ = ReleaseDC(HWND::default(), screen);
            return Err("SelectObject failed (could not select capture bitmap)".to_string());
        }
        let blt = BitBlt(mem, 0, 0, w, h, screen, map.origin_x, map.origin_y, SRCCOPY);
        // Restore the original bitmap only because SelectObject succeeded.
        let _ = SelectObject(mem, old);

        let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
        let mut bi = BITMAPINFO::default();
        bi.bmiHeader.biSize = std::mem::size_of_val(&bi.bmiHeader) as u32;
        bi.bmiHeader.biWidth = w;
        // Negative height = top-down rows, matching the PS LockBits buffer.
        bi.bmiHeader.biHeight = -h;
        bi.bmiHeader.biPlanes = 1;
        bi.bmiHeader.biBitCount = 32;
        bi.bmiHeader.biCompression = 0; // BI_RGB
        let got = GetDIBits(
            mem,
            bmp,
            0,
            h as u32,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            &mut bi,
            DIB_RGB_COLORS,
        );

        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(HWND::default(), screen);
        blt.map_err(|e| format!("BitBlt failed: {e}"))?;
        if got != h {
            return Err(format!("GetDIBits returned {got} of {h} lines"));
        }
        Ok(buf)
    }

    /// Save top-down BGRA as an uncompressed 32-bit BMP (bottom-up rows).
    fn save_bmp(path: &std::path::Path, w: i32, h: i32, bgra: &[u8]) -> std::io::Result<()> {
        let (w, h) = (w as usize, h as usize);
        let row = w * 4;
        let image = row * h;
        let mut out = Vec::with_capacity(54 + image);
        out.extend_from_slice(b"BM");
        out.extend_from_slice(&((54 + image) as u32).to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&54u32.to_le_bytes());
        out.extend_from_slice(&40u32.to_le_bytes());
        out.extend_from_slice(&(w as i32).to_le_bytes());
        out.extend_from_slice(&(h as i32).to_le_bytes());
        out.extend_from_slice(&1u16.to_le_bytes());
        out.extend_from_slice(&32u16.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
        out.extend_from_slice(&(image as u32).to_le_bytes());
        out.extend_from_slice(&2835i32.to_le_bytes());
        out.extend_from_slice(&2835i32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        for y in (0..h).rev() {
            out.extend_from_slice(&bgra[y * row..(y + 1) * row]);
        }
        std::fs::write(path, out)
    }

    unsafe fn send_mouse(flags: MOUSE_EVENT_FLAGS) -> bool {
        let mut input = INPUT {
            r#type: INPUT_MOUSE,
            ..Default::default()
        };
        input.Anonymous.mi = MOUSEINPUT {
            dx: 0,
            dy: 0,
            mouseData: 0,
            dwFlags: flags,
            time: 0,
            dwExtraInfo: 0,
        };
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32) == 1
    }

    unsafe fn send_key(vk: u16, up: bool) -> bool {
        let mut input = INPUT {
            r#type: INPUT_KEYBOARD,
            ..Default::default()
        };
        input.Anonymous.ki = KEYBDINPUT {
            wVk: VIRTUAL_KEY(vk),
            wScan: 0,
            dwFlags: if up {
                KEYEVENTF_KEYUP
            } else {
                KEYBD_EVENT_FLAGS(0)
            },
            time: 0,
            dwExtraInfo: 0,
        };
        SendInput(&[input], std::mem::size_of::<INPUT>() as i32) == 1
    }

    /// Move with SetCursorPos (raw screen coordinates, exact on every
    /// monitor), then inject the button event at the current position.
    unsafe fn send_mouse_raw(x: i32, y: i32, flags: MOUSE_EVENT_FLAGS) -> Result<(), String> {
        SetCursorPos(x, y).map_err(|e| format!("SetCursorPos failed: {e}"))?;
        if !send_mouse(flags) {
            return Err("SendInput(mouse) failed".to_string());
        }
        Ok(())
    }

    fn action_click(tokens: &[String], map: &WinMap) -> Result<String, String> {
        if tokens.len() != 2 {
            return Err(format!(
                "click expects 1 coordinate token, got {}",
                tokens.len() - 1
            ));
        }
        let xy: Vec<&str> = tokens[1].split(',').collect();
        if xy.len() != 2 {
            return Err(format!(
                "click coordinate must be 'X,Y', got '{}'",
                tokens[1]
            ));
        }
        let cx = resolve_coord_token(xy[0], map.width)?;
        let cy = resolve_coord_token(xy[1], map.height)?;
        let sx = map.origin_x + cx;
        let sy = map.origin_y + cy;
        unsafe {
            send_mouse_raw(sx, sy, MOUSE_EVENT_FLAGS(0))?;
            send_mouse_raw(
                sx,
                sy,
                windows::Win32::UI::Input::KeyboardAndMouse::MOUSEEVENTF_LEFTDOWN,
            )?;
            std::thread::sleep(Duration::from_millis(30));
            send_mouse_raw(
                sx,
                sy,
                windows::Win32::UI::Input::KeyboardAndMouse::MOUSEEVENTF_LEFTUP,
            )?;
        }
        Ok(format!("client({cx},{cy}) screen({sx},{sy})"))
    }

    fn action_drag(tokens: &[String], map: &WinMap) -> Result<String, String> {
        if tokens.len() != 4 {
            return Err(format!(
                "drag expects 'X1,Y1 X2,Y2 DUR_MS', got {} tokens",
                tokens.len() - 1
            ));
        }
        let p1: Vec<&str> = tokens[1].split(',').collect();
        let p2: Vec<&str> = tokens[2].split(',').collect();
        if p1.len() != 2 || p2.len() != 2 {
            return Err(format!(
                "drag coordinates must be 'X,Y' pairs, got '{}' and '{}'",
                tokens[1], tokens[2]
            ));
        }
        let dur = parse_drag_duration(&tokens[3])?;
        let cx1 = resolve_coord_token(p1[0], map.width)?;
        let cy1 = resolve_coord_token(p1[1], map.height)?;
        let cx2 = resolve_coord_token(p2[0], map.width)?;
        let cy2 = resolve_coord_token(p2[1], map.height)?;
        let s1 = (map.origin_x + cx1, map.origin_y + cy1);
        let s2 = (map.origin_x + cx2, map.origin_y + cy2);
        unsafe {
            send_mouse_raw(s1.0, s1.1, MOUSE_EVENT_FLAGS(0))?;
            std::thread::sleep(Duration::from_millis(30));
            send_mouse_raw(
                s1.0,
                s1.1,
                windows::Win32::UI::Input::KeyboardAndMouse::MOUSEEVENTF_LEFTDOWN,
            )?;
            let (pts, per_step) = drag_steps(s1, s2, dur);
            let steps = pts.len();
            for p in pts {
                send_mouse_raw(p.0, p.1, MOUSE_EVENT_FLAGS(0))?;
                std::thread::sleep(Duration::from_millis(u64::from(per_step)));
            }
            send_mouse_raw(
                s2.0,
                s2.1,
                windows::Win32::UI::Input::KeyboardAndMouse::MOUSEEVENTF_LEFTUP,
            )?;
            Ok(format!(
                "client(({cx1},{cy1})->({cx2},{cy2})) screen(({},{})->({},{})) {dur}ms/{steps} steps",
                s1.0, s1.1, s2.0, s2.1
            ))
        }
    }

    fn action_key(tokens: &[String]) -> Result<String, String> {
        if tokens.len() != 2 {
            return Err(format!(
                "key expects 1 key-name token, got {}",
                tokens.len() - 1
            ));
        }
        let vk = vk_for_key(&tokens[1])?;
        unsafe {
            if !send_key(vk, false) {
                return Err("SendInput(key down) failed".to_string());
            }
            std::thread::sleep(Duration::from_millis(40));
            if !send_key(vk, true) {
                return Err("SendInput(key up) failed".to_string());
            }
        }
        Ok(format!("key '{}' (VK=0x{vk:02X})", tokens[1]))
    }

    fn find_window(pattern: &str, timeout: Duration) -> Option<WindowInfo> {
        let deadline = Instant::now() + timeout;
        loop {
            let matches: Vec<WindowInfo> = unsafe { enum_windows() }
                .into_iter()
                .filter(|w| w.title.to_lowercase().starts_with(&pattern.to_lowercase()))
                .collect();
            if matches.len() > 1 {
                log(
                    "WARN",
                    &format!(
                        "{} windows match '{}'; using first: '{}'",
                        matches.len(),
                        pattern,
                        matches[0].title
                    ),
                );
            }
            if let Some(w) = matches.into_iter().next() {
                return Some(w);
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    }

    pub(super) fn run_probe(opts: &ProbeOptions) -> ExitCode {
        unsafe {
            // Per-monitor-v2 like bridge.rs: hook/host coordinates are
            // physical px, so an unaware (virtualized) process would map
            // ClientToScreen and SetCursorPos differently on mixed-DPI
            // displays. Legacy fallback only if PMv2 is unavailable.
            use windows::Win32::UI::HiDpi::{
                SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            };
            use windows::Win32::UI::WindowsAndMessaging::SetProcessDPIAware;
            if SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).0 == 0 {
                let _ = SetProcessDPIAware();
            }
        }
        if opts.list_windows {
            println!("Top-level visible windows (pid, hwnd, title):");
            let infos = unsafe { enum_windows() };
            if infos.is_empty() {
                println!("  (none)");
            }
            for w in infos {
                println!("  {:>6}  0x{:X}  {}", w.pid, w.hwnd.0, w.title);
            }
            return exit(0);
        }

        log(
            "INFO",
            &format!(
                "searching for window matching '{}' (timeout {}s)...",
                opts.title_pattern, opts.timeout_sec
            ),
        );
        let Some(window) = find_window(&opts.title_pattern, Duration::from_secs(opts.timeout_sec))
        else {
            log(
                "ERROR",
                &format!(
                    "window matching '{}' not found within {}s",
                    opts.title_pattern, opts.timeout_sec
                ),
            );
            return exit(2);
        };
        log(
            "INFO",
            &format!(
                "found window '{}' (pid={}, hwnd=0x{:X})",
                window.title, window.pid, window.hwnd.0
            ),
        );

        unsafe {
            let _ = ShowWindow(window.hwnd, SW_RESTORE);
            std::thread::sleep(Duration::from_millis(300));
            let _ = SetForegroundWindow(window.hwnd);
            std::thread::sleep(Duration::from_millis(300));
            let fg = GetForegroundWindow();
            if fg != window.hwnd {
                log(
                    "WARN",
                    &format!(
                        "WARNING: '{}' is NOT the foreground window (foreground=0x{:X}); input may land elsewhere",
                        window.title, fg.0
                    ),
                );
            } else {
                log("INFO", "window restored and focused");
            }
        }

        let map = match unsafe { client_map(window.hwnd) } {
            Ok(m) => m,
            Err(e) => {
                log("ERROR", &e);
                return exit(3);
            }
        };
        if map.width <= 0 || map.height <= 0 {
            log(
                "ERROR",
                "client rect has zero size; window may be minimized or hidden",
            );
            return exit(3);
        }
        log(
            "INFO",
            &format!(
                "client area {}x{} at screen ({},{})",
                map.width, map.height, map.origin_x, map.origin_y
            ),
        );

        let actions = action_list(&opts.actions);
        if actions.is_empty() {
            log("INFO", "no actions specified; nothing to send");
            return exit(0);
        }

        if !opts.no_screenshots {
            if let Err(e) = std::fs::create_dir_all(&opts.out_dir) {
                log(
                    "ERROR",
                    &format!("cannot create {}: {e}", opts.out_dir.display()),
                );
                return exit(1);
            }
            log(
                "INFO",
                &format!("screenshots -> {}", opts.out_dir.display()),
            );
        }

        let mut sent = 0usize;
        let mut failed = 0usize;
        let mut shots = 0usize;
        for (index, action) in actions.iter().enumerate() {
            let n = index + 1;
            let tokens: Vec<String> = action.split_whitespace().map(str::to_string).collect();
            let verb = tokens.first().map(|s| s.to_lowercase()).unwrap_or_default();
            log(
                "ACTION",
                &format!("[{n}/{}] action: {action}", actions.len()),
            );
            let mut before = None;
            if !opts.no_screenshots {
                let p = opts.out_dir.join(format!("{n:02}_{verb}_before.bmp"));
                match unsafe { capture_client(&map) } {
                    Ok(buf) => {
                        let _ = save_bmp(&p, map.width, map.height, &buf);
                        before = Some(buf);
                        shots += 1;
                    }
                    Err(e) => log("ERROR", &format!("screenshot failed: {e}")),
                }
            }
            let result = match verb.as_str() {
                "click" => action_click(&tokens, &map),
                "drag" => action_drag(&tokens, &map),
                "key" => action_key(&tokens),
                other => Err(format!(
                    "unknown action '{other}' (expected click/drag/key)"
                )),
            };
            match result {
                Ok(detail) => {
                    sent += 1;
                    let mut diff_text = "n/a".to_string();
                    if !opts.no_screenshots {
                        std::thread::sleep(Duration::from_millis(300));
                        let after_path = opts.out_dir.join(format!("{n:02}_{verb}_after.bmp"));
                        match unsafe { capture_client(&map) } {
                            Ok(after) => {
                                let _ = save_bmp(&after_path, map.width, map.height, &after);
                                shots += 1;
                                if let Some(b) = &before {
                                    let pct = diff_percent(
                                        b,
                                        &after,
                                        map.width as usize,
                                        map.height as usize,
                                        map.width as usize * 4,
                                        0,
                                    );
                                    diff_text = if pct < 0.0 {
                                        "n/a (size mismatch)".to_string()
                                    } else {
                                        format!("{pct:.3}%")
                                    };
                                }
                            }
                            Err(e) => log("ERROR", &format!("screenshot failed: {e}")),
                        }
                    }
                    log(
                        "ACTION",
                        &format!(
                            "[{n}/{}] sent {verb} {detail}; changed pixels: {diff_text}",
                            actions.len()
                        ),
                    );
                }
                Err(e) => {
                    failed += 1;
                    log(
                        "ERROR",
                        &format!("[{n}/{}] FAILED {verb}: {e}", actions.len()),
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(250));
        }

        println!();
        println!("--- summary ---");
        println!("window      : {} (pid={})", window.title, window.pid);
        println!(
            "actions     : {} requested, {sent} sent, {failed} failed",
            actions.len()
        );
        if !opts.no_screenshots {
            println!("screenshots : {shots} files in {}", opts.out_dir.display());
        }
        if failed > 0 || sent == 0 {
            exit(1)
        } else {
            exit(0)
        }
    }

    fn exit(code: i32) -> ExitCode {
        if code == 0 {
            println!("PROBE RESULT: success");
        } else {
            println!("PROBE RESULT: failure");
        }
        ExitCode::from(code as u8)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coordinate_tokens_fraction_and_px() {
        assert_eq!(resolve_coord_token("0.5", 1280), Ok(640));
        assert_eq!(resolve_coord_token("px:100", 1280), Ok(100));
        assert_eq!(resolve_coord_token("px:1279.6", 1280), Ok(1279));
        // Fractions clamp into 0..1 and the result into 0..extent-1.
        assert_eq!(resolve_coord_token("1.0", 1280), Ok(1279));
        assert_eq!(resolve_coord_token("2.0", 1280), Ok(1279));
        assert_eq!(resolve_coord_token("-0.5", 1280), Ok(0));
        assert!(resolve_coord_token("nope", 1280).is_err());
        assert!(resolve_coord_token("0.5", 0).is_err());
    }

    #[test]
    fn diff_is_full_frame_rgb_only() {
        // 4x4 RGBA (stride 16): identical -> 0.
        let a = vec![10u8; 4 * 4 * 4];
        assert_eq!(diff_percent(&a, &a, 4, 4, 16, 0), 0.0);
        // Alpha-only change is ignored.
        let mut b = a.clone();
        for px in b.chunks_mut(4) {
            px[3] = 250;
        }
        assert_eq!(diff_percent(&a, &b, 4, 4, 16, 0), 0.0);
        // One changed pixel of 16 -> 6.25%.
        let mut c = a.clone();
        c[0] = 11;
        assert_eq!(diff_percent(&a, &c, 4, 4, 16, 0), 6.25);
        // Threshold: a delta of 1 is ignored at threshold 1.
        assert_eq!(diff_percent(&a, &c, 4, 4, 16, 1), 0.0);
        // Size mismatch -> -1.
        assert_eq!(diff_percent(&a, &[0u8; 4], 4, 4, 16, 0), -1.0);
    }

    #[test]
    fn key_names_map_like_the_ps_table() {
        assert_eq!(vk_for_key("A"), Ok(0x41));
        assert_eq!(vk_for_key("a"), Ok(0x41));
        assert_eq!(vk_for_key("9"), Ok(0x39));
        assert_eq!(vk_for_key("ENTER"), Ok(0x0D));
        assert_eq!(vk_for_key("pageup"), Ok(0x21));
        assert_eq!(vk_for_key("F12"), Ok(0x7B));
        assert_eq!(vk_for_key("NUMPAD5"), Ok(0x65));
        assert!(vk_for_key("NOPE").is_err());
    }

    #[test]
    fn action_list_splits_and_trims() {
        assert_eq!(
            action_list(" click 0.5,0.5 ; ; drag 0.2,0.8 0.8,0.2 800 "),
            vec![
                "click 0.5,0.5".to_string(),
                "drag 0.2,0.8 0.8,0.2 800".to_string()
            ]
        );
        assert!(action_list("  ;  ").is_empty());
    }

    #[test]
    fn drag_interpolation_endpoints() {
        let (pts, per_step) = drag_steps((100, 100), (200, 200), 160);
        assert_eq!(pts.len(), 10);
        assert_eq!(pts.last(), Some(&(200, 200)));
        assert_eq!(per_step, 16);
        // Short durations still take >= 2 steps.
        let (pts, _) = drag_steps((0, 0), (10, 10), 1);
        assert_eq!(pts.len(), 2);
    }

    #[test]
    fn drag_duration_parse_is_bounded() {
        assert_eq!(parse_drag_duration("800"), Ok(800));
        assert_eq!(parse_drag_duration("10000"), Ok(MAX_DRAG_MS));
        for bad in ["0", "10001", "4294967295", "-1", "abc", ""] {
            let err = parse_drag_duration(bad).unwrap_err();
            assert!(err.contains("drag duration"), "bad token {bad:?}: {err}");
        }
        assert!(parse_drag_duration("10001")
            .unwrap_err()
            .contains("exceeds 10000ms maximum"));
    }

    #[test]
    fn drag_steps_caps_point_count_for_direct_callers() {
        let (pts, _) = drag_steps((0, 0), (10, 10), u32::MAX);
        assert_eq!(pts.len(), MAX_DRAG_STEPS);
        assert_eq!(pts.last(), Some(&(10, 10)));
        // Normal durations are unaffected by the cap.
        assert_eq!(drag_steps((0, 0), (10, 10), 800).0.len(), 50);
    }

    #[test]
    fn gdi_handle_check_rejects_null_and_error() {
        // NULL and HGDI_ERROR (-1) are both failures; only positive
        // handles are usable. Pure helper needs no live GUI (F-12).
        assert!(!gdi_handle_ok(0));
        assert!(!gdi_handle_ok(-1));
        assert!(gdi_handle_ok(1));
        assert!(gdi_handle_ok(0x1234));
    }

    #[test]
    fn options_parse() {
        let args: Vec<String> = [
            "input-probe",
            "--title-pattern",
            "zs",
            "--timeout",
            "3",
            "--actions",
            "click 0.5,0.5",
            "--out-dir",
            "tmp/x",
            "--list-windows",
            "--no-screenshots",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let o = parse_options(&args);
        assert_eq!(o.title_pattern, "zs");
        assert_eq!(o.timeout_sec, 3);
        assert_eq!(o.actions, "click 0.5,0.5");
        assert_eq!(o.out_dir, PathBuf::from("tmp/x"));
        assert!(o.list_windows);
        assert!(o.no_screenshots);
    }
}
