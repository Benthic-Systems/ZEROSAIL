# mouse-bridge.ps1 - translate real mouse gestures in the QEMU window into
# guest-side touch gestures (adb input tap/swipe), seamlessly (no pointer grab).
#
# WHY touch, not mouse: FGO's battle UI (Unity 2018 legacy input) reads only
# Input.touches and ignores mouse-source (BTN_MOUSE) events - live-proven
# 2026-12-12 (a delivered click on a dialog button did nothing while an adb
# touch tap at the same coordinates worked). usb-tablet (native touchscreen)
# was rejected: button-drop on QEMU 11.1.0 Windows (SDL #5301) + slow boot.
#
# HOW it stays seamless (the key design): a WH_MOUSE_LL hook SWALLOWS every
# mouse-button event whose cursor is inside the QEMU window's client rect
# (returns 1, never CallNextHookEx for it). QEMU/SDL therefore NEVER sees a
# click, so it never engages its pointer grab (relative mode) and never
# warps the cursor to the window center - the root cause of the old
# "clicks collapse to center" behavior. The bridge reads the true cursor
# position from the hook, maps client px -> guest px (wm size), and injects
# an adb touch tap. Mouse MOVE events pass through, so the host cursor moves
# normally and the user aims freely. Result: click = tap at the right spot,
# no Ctrl+Alt+G, no grab, ever.
#
# GESTURES (press/release pairing lives in the pump):
#   tap    quick press+release in place        -> adb input tap (on release)
#   drag   press, move >= 8 px, release        -> adb input swipe start->end
#   hold   press, >= 400 ms in place, release  -> adb input swipe x y x y dur
#   wheel  scroll notches in window            -> adb input swipe fling; FGO's
#          Unity UI reads touches only (BTN_MOUSE proven ignored), so scroll
#          is replayed as a touch drag, never a mouse/scroll event. Wheel down
#          moves content up = finger up.
#
# ROBUSTNESS (2026-12-12): the window handle has ONE source of truth
# (Set-QemuWindow) shared by the hook, the pump and the coordinate mapper,
# so they can never disagree after a QEMU restart. The pump logs a 15 s
# heartbeat and re-installs the hook when the mouse moved but the hook saw
# no event, so a silently removed WH_MOUSE_LL hook can never leave an empty
# log again. A named mutex stops a second instance from shadowing this one
# in the hook chain, and the process is DPI-aware so hook (physical screen)
# and client coordinates agree at any display scaling.
#
# A one-time grab release is still attempted at startup (in case the window
# was grabbed before the bridge started); the swallow keeps it released
# afterwards. If the very first clicks still read center, press Ctrl+Alt+G
# once in the window to clear the pre-existing grab.
#
# Usage:
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts/mouse-bridge.ps1
#   ... -TitlePattern qemu -AdbSerial 127.0.0.1:5555

param(
    [string]$TitlePattern = "qemu",
    [string]$Adb = "$env:LOCALAPPDATA\Microsoft\WinGet\Packages\Google.PlatformTools_Microsoft.Winget.Source_8wekyb3d8bbwe\platform-tools\adb.exe",
    [string]$AdbSerial = "127.0.0.1:5555",
    [switch]$DryRun
)

$ErrorActionPreference = "Stop"

Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
using System.Collections.Concurrent;
using System.Text;
using System.Threading;
using System.Diagnostics;

public static class WinBridge {
    [StructLayout(LayoutKind.Sequential)]
    public struct POINT { public int X; public int Y; }
    [StructLayout(LayoutKind.Sequential)]
    public struct RECT { public int Left; public int Top; public int Right; public int Bottom; }
    [StructLayout(LayoutKind.Sequential)]
    public struct MSG { public IntPtr hwnd; public uint message; public IntPtr wParam; public IntPtr lParam; public uint time; public POINT pt; }
    [StructLayout(LayoutKind.Sequential)]
    public struct MSLLHOOKSTRUCT { public POINT pt; public uint mouseData; public uint flags; public uint time; public UIntPtr dwExtraInfo; }

    public delegate IntPtr HookProc(int nCode, IntPtr wParam, IntPtr lParam);

    [DllImport("user32.dll")] public static extern IntPtr SetWindowsHookExW(int idHook, HookProc lpfn, IntPtr hMod, uint dwThreadId);
    [DllImport("user32.dll")] public static extern IntPtr CallNextHookEx(IntPtr hhk, int nCode, IntPtr wParam, IntPtr lParam);
    [DllImport("user32.dll")] public static extern bool UnhookWindowsHookEx(IntPtr hhk);
    [DllImport("user32.dll")] public static extern bool PeekMessageW(out MSG msg, IntPtr hWnd, uint min, uint max, uint flags);
    [DllImport("user32.dll")] public static extern bool TranslateMessage(ref MSG msg);
    [DllImport("user32.dll")] public static extern IntPtr DispatchMessageW(ref MSG msg);
    [DllImport("user32.dll")] public static extern bool GetWindowRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool GetClientRect(IntPtr h, out RECT r);
    [DllImport("user32.dll")] public static extern bool ScreenToClient(IntPtr h, ref POINT p);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
    [DllImport("user32.dll")] public static extern bool SetForegroundWindow(IntPtr hWnd);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, IntPtr lpdwProcessId);
    [DllImport("user32.dll")] public static extern bool AttachThreadInput(uint idAttach, uint idAttachTo, bool fAttach);
    [DllImport("kernel32.dll")] public static extern uint GetCurrentThreadId();
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int EnumWindows(EnumWindowsProc proc, IntPtr lParam);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextW(IntPtr h, StringBuilder sb, int max);
    [DllImport("user32.dll")] public static extern void keybd_event(byte bVk, byte bScan, uint dwFlags, UIntPtr dwExtraInfo);
    [DllImport("user32.dll")] public static extern bool GetCursorPos(out POINT p);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr hWnd, out uint lpdwProcessId);
    [DllImport("user32.dll")] public static extern IntPtr SetThreadDpiAwarenessContext(IntPtr ctx);
    [DllImport("user32.dll")] public static extern bool SetProcessDPIAware();
    [DllImport("user32.dll")] public static extern uint GetDpiForWindow(IntPtr h);
    public delegate bool EnumWindowsProc(IntPtr hWnd, IntPtr lParam);

    public const int WH_MOUSE_LL = 14;
    public const int WM_LBUTTONDOWN = 0x0201;
    public const int WM_LBUTTONUP   = 0x0202;
    public const int WM_RBUTTONDOWN = 0x0204;
    public const int WM_RBUTTONUP   = 0x0205;
    public const int WM_MBUTTONDOWN = 0x0207;
    public const int WM_MBUTTONUP   = 0x0208;
    public const int WM_MOUSEWHEEL = 0x020A;
    public const int WM_LBUTTONDBLCLK = 0x0203;
    public const uint PM_REMOVE = 0x0001;

    public static readonly ConcurrentQueue<int[]> Clicks = new ConcurrentQueue<int[]>();
    public static IntPtr QemuHwnd = IntPtr.Zero;   // set by startup/pump; read by the hook
    public static long EventsSeen = 0;             // every mouse event the hook received (liveness probe)
    private static HookProc _proc;
    private static IntPtr _hook = IntPtr.Zero;

    public static bool IsInsideQemuClient(int x, int y) {
        IntPtr h = QemuHwnd;
        if (h == IntPtr.Zero) return false;
        POINT p = new POINT();
        p.X = x; p.Y = y;
        if (!ScreenToClient(h, ref p)) return false;
        RECT cli = new RECT();
        if (!GetClientRect(h, out cli)) return false;
        int cw = cli.Right - cli.Left;
        int ch = cli.Bottom - cli.Top;
        return p.X >= 0 && p.X < cw && p.Y >= 0 && p.Y < ch;
    }

    private static IntPtr HookCallback(int nCode, IntPtr wParam, IntPtr lParam) {
        if (nCode >= 0) {
            Interlocked.Increment(ref EventsSeen);
            int msg = (int)wParam;
            if (msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK || msg == WM_LBUTTONUP ||
                msg == WM_RBUTTONDOWN || msg == WM_RBUTTONUP ||
                msg == WM_MBUTTONDOWN || msg == WM_MBUTTONUP) {
                MSLLHOOKSTRUCT d = Marshal.PtrToStructure<MSLLHOOKSTRUCT>(lParam);
                if (IsInsideQemuClient(d.pt.X, d.pt.Y)) {
                    // kind: 0 = left press, 1 = left release; aux = tick time.
                    // The pump pairs press/release into tap/swipe/hold.
                    if (msg == WM_LBUTTONDOWN || msg == WM_LBUTTONDBLCLK) {
                        Clicks.Enqueue(new int[] { d.pt.X, d.pt.Y, (int)d.time, 0 });
                    } else if (msg == WM_LBUTTONUP) {
                        Clicks.Enqueue(new int[] { d.pt.X, d.pt.Y, (int)d.time, 1 });
                    }
                    // SWALLOW: QEMU/SDL must never see this click, or it
                    // engages its pointer grab (relative mode) and warps the
                    // cursor to the window center. Swallowed here, the bridge
                    // delivers the click as an adb touch tap and the grab
                    // never happens - no Ctrl+Alt+G, ever.
                    return (IntPtr)1;
                }
            }
            if (msg == WM_MOUSEWHEEL) {
                MSLLHOOKSTRUCT d = Marshal.PtrToStructure<MSLLHOOKSTRUCT>(lParam);
                if (IsInsideQemuClient(d.pt.X, d.pt.Y)) {
                    // SWALLOW too: SDL never forwards wheel without a grab
                    // anyway; the pump replays notches as a touch fling.
                    // aux = signed wheel delta (120 per notch). The signed
                    // delta lives in the HIGH word of mouseData; the low
                    // word is key state - reading it always yields 0.
                    short delta = (short)((d.mouseData >> 16) & 0xFFFF);
                    Clicks.Enqueue(new int[] { d.pt.X, d.pt.Y, delta, 2 });
                    return (IntPtr)1;
                }
            }
        }
        return CallNextHookEx(_hook, nCode, wParam, lParam);
    }

    public static IntPtr Install() {
        _proc = new HookProc(HookCallback);
        _hook = SetWindowsHookExW(WH_MOUSE_LL, _proc, IntPtr.Zero, 0);
        return _hook;
    }
    public static void Uninstall() {
        if (_hook != IntPtr.Zero) { UnhookWindowsHookEx(_hook); _hook = IntPtr.Zero; }
    }
    public static IntPtr Reinstall() {
        // Windows silently removes a WH_MOUSE_LL hook whose callback misses
        // LowLevelHooksTimeout (the pump thread stalled under memory pressure,
        // etc). There is no API to query a hook's liveness, so the pump's
        // watchdog calls this when the mouse moved but the hook saw nothing
        // since the last heartbeat. Install the new hook BEFORE unhooking the
        // old one: unhooking first leaves a gap where a click reaches QEMU
        // and can engage its pointer grab.
        IntPtr old = _hook;
        IntPtr fresh = Install();          // overwrites _hook
        if (fresh == IntPtr.Zero) { _hook = old; return IntPtr.Zero; }
        if (old != IntPtr.Zero) UnhookWindowsHookEx(old);
        return fresh;
    }
    public static bool EnableDpi() {
        // Hook coordinates are physical screen px, but an unaware
        // powershell.exe gets virtualized client metrics under display
        // scaling: taps drift toward the bottom-right and edge points fall
        // outside the rect and are dropped. PMv2 first, legacy fallback.
        try { return SetThreadDpiAwarenessContext(new IntPtr(-4)) != IntPtr.Zero; }
        catch { return SetProcessDPIAware(); }
    }
    public static void StartDetached(string file, string[] args) {
        // Fast, fire-and-forget child process. Keeps the pump thread (the one
        // that services the LL hook) out of PowerShell's Start-Process
        // overhead. The child inherits our std handles, so adb errors still
        // land in the bridge log.
        StringBuilder sb = new StringBuilder();
        foreach (string a in args) {
            if (sb.Length > 0) sb.Append(' ');
            if (a.IndexOf(' ') >= 0) sb.Append('"').Append(a.Replace("\"", "\\\"")).Append('"');
            else sb.Append(a);
        }
        ProcessStartInfo psi = new ProcessStartInfo(file, sb.ToString());
        psi.UseShellExecute = false;
        psi.CreateNoWindow = true;
        Process.Start(psi);
    }
}
"@

function Find-QemuWindow {
    $script:foundHwnd = $null
    $cb = [WinBridge+EnumWindowsProc]{
        param($hWnd, $lParam)
        $sb = New-Object System.Text.StringBuilder 256
        [void][WinBridge]::GetWindowTextW($hWnd, $sb, 256)
        $title = $sb.ToString()
        if ($title -and [WinBridge]::IsWindowVisible($hWnd) -and
            $title.StartsWith($script:TitlePattern, [StringComparison]::OrdinalIgnoreCase)) {
            # A title prefix can collide (e.g. a console titled "QEMU ..."):
            # only accept a window owned by a qemu-system-* process.
            $procId = [uint32]0
            [void][WinBridge]::GetWindowThreadProcessId($hWnd, [ref]$procId)
            $pname = ''
            try { $pname = (Get-Process -Id $procId -ErrorAction Stop).ProcessName } catch {}
            if ($pname -like 'qemu-system-*') {
                $script:foundHwnd = $hWnd
                return $false
            }
        }
        return $true
    }
    [void][WinBridge]::EnumWindows($cb, [IntPtr]::Zero)
    if ($script:foundHwnd) { return $script:foundHwnd }
    return [IntPtr]::Zero
}

function Set-QemuWindow {
    # Single source of truth for the QEMU window handle. The hook, the pump
    # and the coordinate mapper must never disagree: a stale handle here is
    # SILENT - the hook keeps swallowing clicks, Convert-ScreenToGuest returns
    # $null for every event and the pump skips them without logging. That is
    # exactly the "input dead, empty log" failure after a QEMU restart (the
    # window is recreated, the pump re-finds it for the hook, but the mapper
    # kept the startup snapshot).
    param([IntPtr]$h)
    $script:hwnd = $h
    [WinBridge]::QemuHwnd = $h
}

function Connect-Adb {
    # The hostfwd port only exists while QEMU runs, and adb does not
    # auto-connect a serial it has never seen. Kept separate from the size
    # poll so the 2 s retry loop does not spawn `adb connect` every tick.
    # Probes must never be fatal: under $ErrorActionPreference=Stop a native
    # command's stderr (e.g. "adb: device offline" while the guest still
    # boots, or a port that is not listening yet) raises a TERMINATING
    # NativeCommandError that kills the script - exactly what a pre-boot
    # auto-spawn hits on its first attempt (reproduced 2026-12-12: the
    # supervisor-spawned bridge died before its retry loop could retry).
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try { & $Adb connect $AdbSerial 2>$null | Out-Null } catch { } finally { $ErrorActionPreference = $prevEap }
}

function Get-GuestSize {
    # Caller connects first (Connect-Adb); this only queries the size.
    $prevEap = $ErrorActionPreference
    $ErrorActionPreference = 'Continue'
    try {
        $out = & $Adb -s $AdbSerial shell wm size 2>$null | Out-String
    } catch {
        $out = ''
    } finally {
        $ErrorActionPreference = $prevEap
    }
    # Prefer an active override (`wm size WxH`) over the physical panel: when
    # one is set the guest renders - and `input tap` interprets coordinates -
    # in the override's space, not the panel's. Mapping against Physical here
    # desyncs every tap when the resolution changes at runtime (live-reported
    # 2026-12-12 during a downscale test).
    if ($out -match "Override size:\s*(\d+)x(\d+)") {
        return @{ W = [int]$Matches[1]; H = [int]$Matches[2] }
    }
    if ($out -match "Physical size:\s*(\d+)x(\d+)") {
        return @{ W = [int]$Matches[1]; H = [int]$Matches[2] }
    }
    return $null
}

# Reusable interop structs (pump thread only - no concurrency): avoids two
# allocations per mapped gesture inside Convert-ScreenToGuest.
$script:ptScr = New-Object WinBridge+POINT
$script:cliRect = New-Object WinBridge+RECT

function Convert-ScreenToGuest {
    # Screen px -> client frac -> guest px (wm size space). $null when the
    # point is outside the client rect or the window is gone.
    param([int]$sx, [int]$sy)
    if ($script:hwnd -eq [IntPtr]::Zero) { return $null }
    $script:ptScr.X = $sx; $script:ptScr.Y = $sy
    [void][WinBridge]::ScreenToClient($script:hwnd, [ref]$script:ptScr)
    [void][WinBridge]::GetClientRect($script:hwnd, [ref]$script:cliRect)
    $cw = $script:cliRect.Right - $script:cliRect.Left
    $ch = $script:cliRect.Bottom - $script:cliRect.Top
    if ($cw -le 0 -or $ch -le 0) { return $null }
    # Clamp instead of dropping: a drag released outside the window must
    # land on the nearest edge, not collapse to a same-point swipe.
    $px = [Math]::Max(0, [Math]::Min($cw - 1, $script:ptScr.X))
    $py = [Math]::Max(0, [Math]::Min($ch - 1, $script:ptScr.Y))
    $fx = $px / $cw
    $fy = $py / $ch
    $gx = [Math]::Max(0, [Math]::Min($guest.W - 1, [int][Math]::Round($fx * $guest.W)))
    $gy = [Math]::Max(0, [Math]::Min($guest.H - 1, [int][Math]::Round($fy * $guest.H)))
    return @{ Gx = $gx; Gy = $gy }
}

if (-not (Test-Path $Adb)) {
    Write-Error "adb not found at $Adb (pass -Adb ...)"
}

# Single-instance guard: two bridges shadow each other in the LL hook chain
# (the newest swallows first), which shows up as "alive but silent" input
# plus the PID churn seen in earlier logs. Local\ needs no admin rights and
# is per-session. Taken BEFORE the 300 s adb wait so a duplicate exits early.
$mutexName = "Local\zero-sail-mouse-bridge"
$mutexOwned = $false
$mutex = New-Object System.Threading.Mutex($true, $mutexName, [ref]$mutexOwned)
if (-not $mutexOwned) {
    try { $mutexOwned = $mutex.WaitOne(0) }
    catch [System.Threading.AbandonedMutexException] { $mutexOwned = $true }  # previous instance died
    if (-not $mutexOwned) {
        Write-Host "mouse-bridge: another instance holds $mutexName - exiting"
        exit 0
    }
}
Write-Host "mouse-bridge: pid=$PID holds $mutexName"
# Patient startup: the bridge may be launched before the guest is up (or
# before a VM restart) - retry the size query, and the pump's window
# re-find handles a window that appears later. One resident bridge can
# therefore follow QEMU across restarts without manual relaunch.
$guest = $null
$guestWaitS = 0
$nextConnectS = 0
while (-not $guest -and $guestWaitS -lt 300) {
    if ($guestWaitS -ge $nextConnectS) { Connect-Adb; $nextConnectS = $guestWaitS + 10 }
    $guest = Get-GuestSize
    if (-not $guest) { Start-Sleep -Seconds 2; $guestWaitS += 2 }
}
if (-not $guest) {
    Write-Error "could not query guest screen size via adb ($AdbSerial) within 300s; is the VM up?"
}
if ($guestWaitS -gt 0) { Write-Host "mouse-bridge: guest size acquired after ${guestWaitS}s" }

function Test-Grabbed {
    if ($script:hwnd -eq [IntPtr]::Zero) { return $false }
    $sb = New-Object System.Text.StringBuilder 512
    [void][WinBridge]::GetWindowTextW($script:hwnd, $sb, 512)
    return $sb.ToString().Contains("Press Ctrl-Alt-G")
}

function Send-AltG {
    # One-time Ctrl+Alt+G (hardware scan codes) to clear a grab that predates
    # the bridge. After startup the hook's swallow keeps QEMU from ever
    # grabbing, so this is only a transition aid.
    [WinBridge]::keybd_event(0x11, 0x1D, 0, [UIntPtr]::Zero)   # LCTRL down
    [WinBridge]::keybd_event(0x12, 0x38, 0, [UIntPtr]::Zero)   # LALT  down
    [WinBridge]::keybd_event(0x47, 0x23, 0, [UIntPtr]::Zero)   # G     down
    [WinBridge]::keybd_event(0x47, 0x23, 2, [UIntPtr]::Zero)   # G     up
    [WinBridge]::keybd_event(0x12, 0x38, 2, [UIntPtr]::Zero)   # LALT  up
    [WinBridge]::keybd_event(0x11, 0x1D, 2, [UIntPtr]::Zero)   # LCTRL up
}

function Focus-Qemu {
    # Click-to-focus: the hook SWALLOWS in-window clicks so QEMU never grabs,
    # but that also means Windows never sees the click to activate the window
    # (live-reported 2026-12-12: user had to click the title bar to focus).
    # Re-create the expected behavior - focus QEMU when its client area is
    # clicked. Skip when already foreground, so this never yanks focus from
    # another app; it only fires on a click inside the QEMU window. A
    # A background process may not call SetForegroundWindow directly (Windows
    # foreground lock); a synthetic Alt keypress unlocks it. Empirically
    # proven 2026-12-12 - AttachThreadInput alone did NOT work here.
    if ($script:hwnd -eq [IntPtr]::Zero) { return }
    $fg = [WinBridge]::GetForegroundWindow()
    if ($fg -eq $script:hwnd) { return }
    try {
        [void][WinBridge]::keybd_event(0x12, 0x38, 0, [UIntPtr]::Zero)        # Alt down
        [void][WinBridge]::SetForegroundWindow($script:hwnd)
        [void][WinBridge]::keybd_event(0x12, 0x38, 0x0002, [UIntPtr]::Zero)   # Alt up
    } catch {
        Write-Host ("warn: focus failed: " + $_.Exception.Message)
    }
}

# Persistent `adb shell` for taps: one long-lived shell fed `input tap` lines
# avoids the per-tap CreateProcess cost (~50-150 ms) that StartDetached pays.
# Reconnected lazily if it dies; falls back to a detached process.
$script:AdbShell = $null
$script:AdbShellIn = $null
function Start-AdbShell {
    try {
        $psi = New-Object System.Diagnostics.ProcessStartInfo
        $psi.FileName = $Adb
        $psi.Arguments = "-s $AdbSerial shell"
        $psi.UseShellExecute = $false
        $psi.CreateNoWindow = $true
        $psi.RedirectStandardInput = $true
        $p = [System.Diagnostics.Process]::Start($psi)
        $script:AdbShell = $p
        $script:AdbShellIn = $p.StandardInput
        $script:AdbShellIn.AutoFlush = $true
        Write-Host ("mouse-bridge: persistent adb shell pid={0}" -f $p.Id)
    } catch {
        Write-Host ("warn: persistent adb shell failed: " + $_.Exception.Message)
        $script:AdbShell = $null
        $script:AdbShellIn = $null
    }
}
function Send-Tap([int]$gx, [int]$gy) {
    if ($script:AdbShell) {
        if ($script:AdbShell.HasExited) { Start-AdbShell }
        if ($script:AdbShell -and -not $script:AdbShell.HasExited) {
            try {
                # Bounded write: HasExited only detects a dead process - a
                # shell that is alive but no longer reading stdin would block
                # WriteLine forever and stall the pump that services the hook.
                $task = $script:AdbShellIn.WriteLineAsync("input tap $gx $gy")
                if ($task.Wait(50) -and -not $task.IsFaulted) { return }
                Write-Host "warn: adb shell write stalled - recycling"
            } catch { }
            try { $script:AdbShell.Kill() } catch {}
            $script:AdbShell = $null; $script:AdbShellIn = $null
        }
    }
    [WinBridge]::StartDetached($Adb, @("-s", $AdbSerial, "shell", "input", "tap", "$gx", "$gy"))
}

# adb is connected and the functions exist now: open the persistent tap shell.
# (This call MUST stay after Start-AdbShell's definition - PowerShell executes
# top-to-bottom, and an earlier call site caused a live CommandNotFoundException.)
Start-AdbShell

# Find the window and publish its hwnd to the hook BEFORE installing, so the
# very first swallowed click is evaluated against the right window.
Write-Host ("mouse-bridge: pid={0} started {1}" -f $PID, (Get-Date -Format "yyyy-MM-dd HH:mm:ss"))
# DPI awareness before any window metric is read: the LL hook reports
# physical pixels while an unaware process gets virtualized client rects.
[void][WinBridge]::EnableDpi()
$hwnd = Find-QemuWindow
Set-QemuWindow $hwnd
if ($hwnd -eq [IntPtr]::Zero) {
    Write-Host "mouse-bridge: WARNING - no QEMU window at startup; the pump will keep retrying"
} else {
    $sbT = New-Object System.Text.StringBuilder 512
    [void][WinBridge]::GetWindowTextW($hwnd, $sbT, 512)
    $dpi = 0
    try { $dpi = [WinBridge]::GetDpiForWindow($hwnd) } catch {}
    Write-Host ("mouse-bridge: target window hwnd={0} dpi={1} title='{2}'" -f $hwnd.ToInt64(), $dpi, $sbT.ToString())
}

$hook = [WinBridge]::Install()
if ($hook -eq [IntPtr]::Zero) {
    Write-Error "SetWindowsHookExW failed"
}
# One-time release of any grab that predates the bridge (best effort; only
# when QEMU is already foreground+grabbed - never force focus).
if ($hwnd -ne [IntPtr]::Zero -and [WinBridge]::GetForegroundWindow() -eq $hwnd -and (Test-Grabbed)) {
    Send-AltG
    Write-Host "mouse-bridge: initial grab release sent (window was foreground+grabbed)"
}
Write-Host "mouse-bridge: guest $($guest.W)x$($guest.H), window title ~ '$TitlePattern', adb serial $AdbSerial"
if ($DryRun) { Write-Host "mouse-bridge: DRY RUN (no taps will be sent)" }
Write-Host "mouse-bridge: running - click/drag/scroll inside the QEMU window (swallowed -> adb touch gestures); Ctrl+C to stop"

$taps = 0
$tapNo = 0
$swipeNo = 0
$holdNo = 0
$scrollNo = 0
$press = $null            # @{ X; Y; T } screen px + tick of the pending press
$scrollAccum = 0          # wheel delta units accumulated since last flush
$scrollDirty = $false
$lastFindTick = [int64]-1000   # throttle for the per-tick window re-find
# Monotonic ms clock. Environment.TickCount64 does NOT exist on .NET Framework
# (PS 5.1): the member access yields $null silently, so every diff gate built on
# it dies - wheel flush debounce (0 -ge 100 never true => scroll never flushed),
# the 15 s heartbeat, and the re-find throttle. Stopwatch ElapsedMilliseconds is
# monotonic, wrap-free, and identical on PS 5.1 and PS 7.
$script:MonoSw = [System.Diagnostics.Stopwatch]::StartNew()
function Get-NowMs { $script:MonoSw.ElapsedMilliseconds }
$scrollLastTick = 0       # Get-NowMs of the latest notch (idle debounce)
$scrollPos = @(0, 0)      # screen px of the latest wheel event
$msg = New-Object WinBridge+MSG
$lastHb = Get-NowMs
$lastEvents = [WinBridge]::EventsSeen
$lastCursor = New-Object WinBridge+POINT
[void][WinBridge]::GetCursorPos([ref]$lastCursor)
$lastCursorX = $lastCursor.X
$lastCursorY = $lastCursor.Y

try {
    while ($true) {
        try {
        # pump: PeekMessage drains the thread queue, which is what makes
        # WH_MOUSE_LL callbacks fire on this thread
        while ([WinBridge]::PeekMessageW([ref]$msg, [IntPtr]::Zero, 0, 0, [WinBridge]::PM_REMOVE)) {
            [void][WinBridge]::TranslateMessage([ref]$msg)
            [void][WinBridge]::DispatchMessageW([ref]$msg)
        }

        $ev = $null
        while ([WinBridge]::Clicks.TryDequeue([ref]$ev)) {
            $c = $ev
            if ($hwnd -eq [IntPtr]::Zero) { $hwnd = Find-QemuWindow; Set-QemuWindow $hwnd }
            if ($hwnd -eq [IntPtr]::Zero) { $press = $null; continue }
            if (-not [WinBridge]::IsWindowVisible($hwnd)) {
                $hwnd = Find-QemuWindow; Set-QemuWindow $hwnd
                if ($hwnd -eq [IntPtr]::Zero) { $press = $null; continue }
            }
            # The hook swallowed this event, so Windows never activated the
            # window; click-to-focus only matters for presses (a release or
            # wheel tick right after a press is already focused).
            $kind = $c[3]
            if ($kind -eq 0) {
                Focus-Qemu
                # left press: remember it; the gesture completes on release
                $press = @{ X = $c[0]; Y = $c[1]; T = $c[2] }
                continue
            }
            if ($kind -eq 2) {
                # wheel notch: accumulate; flush below as one touch fling
                $scrollAccum += $c[2]
                $scrollPos = @($c[0], $c[1])
                $scrollDirty = $true
                $scrollLastTick = Get-NowMs
                continue
            }
            # kind 1: left release -> complete the pending press's gesture
            $p = $press
            $press = $null
            if (-not $p) { continue }
            $a = Convert-ScreenToGuest $p.X $p.Y
            if (-not $a) {
                # The window may have been recreated since the last pump
                # check (QEMU restart): re-find and retry once before
                # dropping the gesture.
                $hwnd = Find-QemuWindow; Set-QemuWindow $hwnd
                $a = Convert-ScreenToGuest $p.X $p.Y
            }
            if (-not $a) { continue }
            $b = Convert-ScreenToGuest $c[0] $c[1]
            if (-not $b) { $b = $a }
            $movedHost = [Math]::Max([Math]::Abs($c[0] - $p.X), [Math]::Abs($c[1] - $p.Y))
            # d.time is ms-since-boot truncated to int: the raw difference can
            # go negative across the 49.7-day uint wrap.
            $durMs = [int64]$c[2] - [int64]$p.T
            if ($durMs -lt 0) { $durMs += 4294967296 }
            # A press that never paired (window loss, swallow gap) must not
            # consume the next unrelated release: hold gestures clamp at
            # 3000 ms, so anything beyond 5 s is stale.
            if ($durMs -lt 0 -or $durMs -gt 5000) { continue }
            if ($movedHost -ge 8) {
                # drag -> touch swipe (duration = hold time, clamped)
                $dur = [Math]::Max(30, [Math]::Min(2000, $durMs))
                $swipeNo++
                if ($DryRun) {
                    Write-Host ("[dry] swipe #{0} guest({1},{2})->({3},{4}) {5}ms" -f $swipeNo, $a.Gx, $a.Gy, $b.Gx, $b.Gy, $dur)
                } else {
                    # async adb: StartDetached returns immediately so the pump
                    # (and the LL hook it drives) is never stalled by the
                    # ~50-150 ms adb round trip.
                    [WinBridge]::StartDetached($Adb, @("-s", $AdbSerial, "shell", "input", "swipe", "$($a.Gx)", "$($a.Gy)", "$($b.Gx)", "$($b.Gy)", "$dur"))
                    Write-Host ("swipe #{0} guest({1},{2})->({3},{4}) {5}ms" -f $swipeNo, $a.Gx, $a.Gy, $b.Gx, $b.Gy, $dur)
                }
            } elseif ($durMs -ge 400) {
                # held without moving -> long-press (same-point swipe, timed)
                $dur = [Math]::Max(400, [Math]::Min(3000, $durMs))
                $holdNo++
                if ($DryRun) {
                    Write-Host ("[dry] hold #{0} guest({1},{2}) {3}ms" -f $holdNo, $a.Gx, $a.Gy, $dur)
                } else {
                    [WinBridge]::StartDetached($Adb, @("-s", $AdbSerial, "shell", "input", "swipe", "$($a.Gx)", "$($a.Gy)", "$($a.Gx)", "$($a.Gy)", "$dur"))
                    Write-Host ("hold #{0} guest({1},{2}) {3}ms" -f $holdNo, $a.Gx, $a.Gy, $dur)
                }
            } else {
                $tapNo++
                if ($DryRun) {
                    Write-Host ("[dry] tap #{0} guest({1},{2}) from screen({3},{4})" -f $tapNo, $a.Gx, $a.Gy, $c[0], $c[1])
                } else {
                    Send-Tap $a.Gx $a.Gy
                    Write-Host ("tap #{0} guest({1},{2}) screen({3},{4})" -f $tapNo, $a.Gx, $a.Gy, $c[0], $c[1])
                }
            }
        }

        # flush wheel accumulation: one touch fling per ~notch batch. Wheel
        # down (notches < 0) must move content up = finger up = gy decreases.
        # Idle debounce: wait ~100 ms after the last notch so a fast wheel
        # burst coalesces into ONE fling instead of overlapping swipes that
        # jitter the list.
        if ($scrollDirty -and [Math]::Abs($scrollAccum) -ge 120 -and
            (((Get-NowMs) - $scrollLastTick) -ge 100)) {
            $notches = $scrollAccum / 120.0
            $scrollAccum = 0
            $scrollDirty = $false
            $a = Convert-ScreenToGuest $scrollPos[0] $scrollPos[1]
            if ($a) {
                $gy2 = [Math]::Max(0, [Math]::Min($guest.H - 1, $a.Gy + [int][Math]::Round($notches * 240)))
                # Slower than the old 100 ms/notch fling: FGO ignored a
                # 120 px / 100 ms swipe as scroll (too fast/short for its
                # list physics). 250 ms/notch keeps velocity constant
                # (0.48 px/ms) while distance grows with the batch.
                $dur = [Math]::Max(250, [Math]::Min(600, [int][Math]::Abs($notches) * 250))
                $scrollNo++
                if ($DryRun) {
                    Write-Host ("[dry] scroll #{0} guest({1},{2})->({1},{3}) {4}ms" -f $scrollNo, $a.Gx, $a.Gy, $gy2, $dur)
                } else {
                    [WinBridge]::StartDetached($Adb, @("-s", $AdbSerial, "shell", "input", "swipe", "$($a.Gx)", "$($a.Gy)", "$($a.Gx)", "$gy2", "$dur"))
                    Write-Host ("scroll #{0} guest({1},{2})->({1},{3}) {4}ms" -f $scrollNo, $a.Gx, $a.Gy, $gy2, $dur)
                }
            }
        }

        # Keep the hook's window reference fresh independent of clicks: if the
        # window was not found at startup (or went away), re-find it so the
        # hook resumes swallowing. Otherwise QemuHwnd=Zero means every click
        # passes through to QEMU (grab) and is never enqueued, so the
        # click-triggered re-find inside the dequeue loop never runs - a
        # deadlock that made clicks do nothing.
        # Throttled to 1/s: this branch is the normal state before the VM is
        # up (or between restarts), and an unthrottled EnumWindows scan every
        # 5 ms tick starves the hook callbacks on this thread.
        if (($hwnd -eq [IntPtr]::Zero) -or (-not [WinBridge]::IsWindowVisible($hwnd))) {
            if (((Get-NowMs) - $lastFindTick) -ge 1000) {
                $lastFindTick = Get-NowMs
                $hwnd = Find-QemuWindow
                Set-QemuWindow $hwnd
            }
        }

        # Heartbeat + hook watchdog. A silently removed WH_MOUSE_LL hook used
        # to leave NO trace at all (empty log, dead input). Log liveness every
        # 15 s; if the session saw input activity but the hook saw no mouse
        # event since the last beat, re-install the hook (there is no API to
        # query a hook's liveness).
        if (((Get-NowMs) - $lastHb) -ge 15000) {
            $events = [WinBridge]::EventsSeen
            # Mouse activity only: GetLastInputInfo also counts KEYBOARD
            # input, which caused false re-installs while typing.
            $cur = New-Object WinBridge+POINT
            $curOk = [WinBridge]::GetCursorPos([ref]$cur)
            # Only cursor movement OVER the QEMU window counts: movement
            # elsewhere (or keyboard input) must not trigger a reinstall.
            $moved = $curOk -and (($cur.X -ne $lastCursorX) -or ($cur.Y -ne $lastCursorY)) -and
                     [WinBridge]::IsInsideQemuClient($cur.X, $cur.Y)
            if ($moved -and ($events -eq $lastEvents)) {
                $newHook = [WinBridge]::Reinstall()
                if ($newHook -eq [IntPtr]::Zero) {
                    Write-Host "mouse-bridge: WARN hook reinstall FAILED (SetWindowsHookExW)"
                } else {
                    $hook = $newHook
                    Write-Host "mouse-bridge: hook re-installed (input activity but no hook events)"
                }
            }
            Write-Host ("mouse-bridge: heartbeat hwnd={0} events={1} (+{2}) queue={3} taps={4} swipes={5} holds={6} scrolls={7}" -f $hwnd.ToInt64(), $events, ($events - $lastEvents), [WinBridge]::Clicks.Count, $tapNo, $swipeNo, $holdNo, $scrollNo)
            $lastHb = Get-NowMs
            $lastEvents = $events
            if ($curOk) { $lastCursorX = $cur.X; $lastCursorY = $cur.Y }
        }
        } catch {
            Write-Host ("warn: pump error: " + $_.Exception.Message)
        }
        Start-Sleep -Milliseconds 5
    }
}
finally {
    [WinBridge]::Uninstall()
    if ($mutexOwned) { try { $mutex.ReleaseMutex() } catch {} }
    if ($mutex) { $mutex.Dispose() }
}