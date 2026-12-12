#!/bin/bash
# Guest-side shell helper: drives adb inside Android, where no Rust toolchain exists.
# UnityMain RIP->DSO attribution during live gameplay.
# The houdini.md discriminator: is the 1-vCPU peg translator runtime
# (libhoudini/libtcb), JIT-translated game code (anon rwx arenas), or
# native guest libs (mesa/virgl GLES, libc, libart)?
# Usage: bash target/dso-attr.sh [pid] [samples] [delay_ms]
ADB="/c/Users/alyss/AppData/Local/Microsoft/WinGet/Packages/Google.PlatformTools_Microsoft.Winget.Source_8wekyb3d8bbwe/platform-tools/adb.exe"
A() { "$ADB" -s 127.0.0.1:5555 "$@"; }
cd /e/zero-sail || exit 1
PID="${1:-$(A shell pidof com.aniplex.fategrandorder 2>/dev/null | tr -d '\r\n')}"
N="${2:-400}"
D="${3:-25}"
if [ -z "$PID" ]; then echo "dso-attr: no FGO pid"; exit 1; fi
if ! A shell "test -x /data/local/tmp/stc/pcdump"; then
  echo "dso-attr: /data/local/tmp/stc/pcdump missing on device"; exit 1
fi
OUT="target/sf-loop/dso-${PID}-$(date +%H%M%S).txt"
echo "dso-attr: pid=$PID samples=$N delay=${D}ms -> $OUT"
A shell "/data/local/tmp/stc/pcdump $PID $N $D" > "$OUT" 2>&1
echo "dso-attr: captured $(grep -c '^SAMPLE ' "$OUT") samples, $(grep -cE '^[0-9a-f]+-[0-9a-f]+ ' "$OUT") map lines"
cargo run --quiet -- attribute-pcdump "$OUT"
