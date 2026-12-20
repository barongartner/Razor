#!/bin/bash
# Builds Razor.exe and assembles the portable folder: Razor.exe, the DLLs it
# actually imports (walked from the import tables, so only the FFmpeg libraries
# in use get copied) and the install scripts.
#
#   bash packaging/build-release.sh                 release build into F:\Space\Razor\Release\Razor
#   bash packaging/build-release.sh --out DIR       somewhere else
#   bash packaging/build-release.sh --profile dev   debug build (fast, reuses the prebuilt deps)
#   bash packaging/build-release.sh --skip-build    just reassemble from the last build
#
# Then install from the folder it prints (per-user, no admin):
#   powershell -NoProfile -ExecutionPolicy Bypass -File <folder>\install.ps1
set -euo pipefail

REPO="$(cd "$(dirname "$0")/.." && pwd)"
OUT='/f/Space/Razor/Release/Razor'
PROFILE=release
BUILD=1
while [ $# -gt 0 ]; do
    case "$1" in
        --out) OUT="$2"; shift 2 ;;
        --profile) PROFILE="$2"; shift 2 ;;
        --skip-build) BUILD=0; shift ;;
        *) echo "unknown option: $1"; exit 2 ;;
    esac
done
case "$PROFILE" in
    release) SUBDIR=release ;;
    dev) SUBDIR=debug ;;
    *) echo "--profile is release or dev"; exit 2 ;;
esac

. /f/Space/Razor/Toolchain/env.sh
export CARGO_TARGET_DIR="${RAZOR_RELEASE_TARGET:-F:\\Space\\Razor\\Build\\release}"
TARGET_DIR="$(cygpath -u "$CARGO_TARGET_DIR")"
FFBIN='/f/Space/Razor/Toolchain/FFmpeg/bin'
MINGWBIN='/f/Space/WinLibs/mingw64/bin'

if [ "$BUILD" = 1 ]; then
    echo "Building Razor.exe ($PROFILE) into $CARGO_TARGET_DIR"
    # lowcargo.sh runs cargo through `cmd start /wait`, which always exits 0, so a failed
    # build would otherwise ship the last good exe. Judge it by cargo's own output.
    LOG="$TARGET_DIR/build-release.log"
    mkdir -p "$TARGET_DIR"
    (cd "$REPO" && bash /f/Space/Razor/Toolchain/lowcargo.sh build -p razor-app --profile "$PROFILE" -j 2) 2>&1 | tee "$LOG"
    if grep -q '^error' "$LOG" || ! grep -q 'Finished' "$LOG"; then
        echo "Build failed (see $(cygpath -w "$LOG")). Nothing was packaged."
        exit 1
    fi
fi
EXE="$TARGET_DIR/$SUBDIR/Razor.exe"
[ -f "$EXE" ] || { echo "No $EXE. The build failed or was never run."; exit 1; }

# An exe without the .rsrc section was built without windres: no icon, no version info. Don't ship it.
objdump -h "$EXE" | grep -q '\.rsrc' || { echo "Razor.exe has no resources (icon, version). Is windres on PATH?"; exit 1; }

mkdir -p "$OUT"
# Clear only what this script puts there, so anything else in the folder survives.
rm -f "$OUT/Razor.exe" "$OUT/ffmpeg.exe" "$OUT"/*.dll "$OUT/install.ps1" "$OUT/uninstall.ps1"
cp "$EXE" "$OUT/Razor.exe"
# The import window's quick previews of iCloud clips run ffmpeg.exe from beside Razor.exe.
cp "$FFBIN/ffmpeg.exe" "$OUT/ffmpeg.exe"
cp "$REPO/packaging/install.ps1" "$REPO/packaging/uninstall.ps1" "$OUT/"

# Walk the import tables. A DLL found in the FFmpeg or MinGW bin folders gets copied
# and walked in turn; anything in System32 or an api-ms-win API set is Windows' own.
declare -A seen=()
queue=("Razor.exe" "ffmpeg.exe")
missing=()
while [ ${#queue[@]} -gt 0 ]; do
    f="${queue[0]}"; queue=("${queue[@]:1}")
    while read -r dll; do
        [ -n "$dll" ] || continue
        key="${dll,,}"
        [ -n "${seen[$key]:-}" ] && continue
        seen[$key]=1
        case "$key" in api-ms-win-*|ext-ms-*) continue ;; esac
        if [ -f "$FFBIN/$dll" ]; then
            cp "$FFBIN/$dll" "$OUT/"; queue+=("$dll")
        elif [ -f "$MINGWBIN/$dll" ]; then
            cp "$MINGWBIN/$dll" "$OUT/"; queue+=("$dll")
        elif [ -f "/c/Windows/System32/$dll" ]; then
            continue
        else
            missing+=("$dll (needed by $f)")
        fi
    done < <(objdump -p "$OUT/$f" | sed -n 's/^[[:space:]]*DLL Name: //p' | tr -d '\r')
done

echo
echo "Portable folder: $(cygpath -w "$OUT")"
( cd "$OUT" && ls -l Razor.exe *.dll install.ps1 uninstall.ps1 2>/dev/null | awk '{printf "  %-24s %8.1f MB\n", $NF, $5/1048576}' )
echo "  total $(du -sh "$OUT" | cut -f1)"
if [ ${#missing[@]} -gt 0 ]; then
    echo
    echo "Not found anywhere (the exe won't start without these):"
    printf '  %s\n' "${missing[@]}"
    exit 1
fi
