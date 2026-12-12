#!/bin/bash
# Guest-side shell helper: drives adb inside Android, where no Rust toolchain exists.
# Census battle capture: screencap bracket + head-ordered thread census + SF ring.
# Usage: bash target/census-cap.sh [prefix] [nfiles]
ADB="/c/Users/alyss/AppData/Local/Microsoft/WinGet/Packages/Google.PlatformTools_Microsoft.Winget.Source_8wekyb3d8bbwe/platform-tools/adb.exe"
A() { "$ADB" -s 127.0.0.1:5555 "$@"; }
PFX="${1:-e5}"
N="${2:-15}"
cd /e/zero-sail || exit 1

echo "=== pre-screencap ==="
A exec-out screencap -p > "target/sf-loop/${PFX}-pre.png" 2>/dev/null && echo "pre: $(wc -c < target/sf-loop/${PFX}-pre.png) bytes"

echo "=== census start (system-wide, busiest first) ==="
A shell "top -H -b -n 2 -d 3 2>/dev/null" | awk '/^Threads|^ *TID/{blank++} blank>=2' | head -40

L=$(A shell "dumpsys SurfaceFlinger --list" 2>/dev/null | grep -E 'SurfaceView.*fategrandorder.*BLAST' | head -1 | tr -d '\r')
[ -z "$L" ] && L=$(A shell "dumpsys SurfaceFlinger --list" 2>/dev/null | grep -i fate | grep -vi inputsink | head -1 | tr -d '\r')
echo "LAYER=$L"
rm -f "target/sf-loop/${PFX}"-*.txt
for i in $(seq 1 "$N"); do
  A shell "dumpsys SurfaceFlinger --latency '$L'" > "target/sf-loop/${PFX}-$(date +%H%M%S).txt" 2>&1
  sleep 6
done

echo "=== census end (system-wide, busiest first) ==="
A shell "top -H -b -n 2 -d 3 2>/dev/null" | awk '/^Threads|^ *TID/{blank++} blank>=2' | head -40

echo "=== post-screencap ==="
A exec-out screencap -p > "target/sf-loop/${PFX}-post.png" 2>/dev/null && echo "post: $(wc -c < target/sf-loop/${PFX}-post.png) bytes"
echo "GUEST-STATE"
A shell "head -3 /proc/meminfo; grep -E 'pswpin|pswpout' /proc/vmstat; getprop debug.sf.disable_hwc" 2>&1
echo CENSUS-CAP-DONE