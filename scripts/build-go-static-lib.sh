#!/usr/bin/env bash
# Build the marketdata-uniffi static library for one Go platform and stage it
# for scripts/assemble-go-module.sh.
#
# Usage:
#   scripts/build-go-static-lib.sh <rust-target> <goos_goarch>[_musl] <out-root>
#
# Example:
#   scripts/build-go-static-lib.sh aarch64-apple-darwin darwin_arm64 go-static/
#
# Produces:
#   <out-root>/<goos_goarch>/libmarketdata_uniffi.a   (debug info stripped for
#                                                      Linux targets; kept for
#                                                      Darwin and Windows
#                                                      targets, see below)
#   <out-root>/<goos_goarch>/native-static-libs.txt   (system libs rustc says the
#                                                      final link needs)
#   <out-root>/<goos_goarch>/lib<name>.a              (any non-system import
#                                                      library named in that list,
#                                                      e.g. libwindows.0.53.0.a)
#
# Environment:
#   STRIP    Command used to drop debug info. The default depends on the
#            build host: `strip -S` on a macOS host, `strip --strip-debug`
#            elsewhere. Darwin and Windows targets are not stripped by
#            default, whatever the host; set STRIP explicitly to strip them.
#   NO_STRIP Set to 1 to keep debug info.
#   MACOSX_DEPLOYMENT_TARGET  Defaults to 11.0 for Apple targets.
#   GLIBC_VERSION             Defaults to 2.17 for Linux targets, which are
#                             built with cargo-zigbuild (pip install
#                             cargo-zigbuild ziglang).
#   CARGO_TARGET_DIR          Defaults to target/go-static.
#   CARGO_PROFILE_RELEASE_LTO / CARGO_PROFILE_RELEASE_CODEGEN_UNITS
#                             Default to fat / 1 to keep the archive small.
set -euo pipefail

if [[ $# -ne 3 ]]; then
  echo "usage: $0 <rust-target> <goos_goarch> <out-root>" >&2
  exit 2
fi

TARGET="$1"
PLATFORM="$2"
OUT="$3/$PLATFORM"
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
# Separate target dir: the LTO profile below would otherwise invalidate the
# regular release artifacts used by the cdylib builds and local development.
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$ROOT/target/go-static}"
TARGET_DIR="$CARGO_TARGET_DIR"

# Fat LTO + a single codegen unit drops unreachable code from the archive.
# Measured on linux/amd64: 63 MB -> 18 MB before strip, 12 MB after.
export CARGO_PROFILE_RELEASE_LTO="${CARGO_PROFILE_RELEASE_LTO:-fat}"
export CARGO_PROFILE_RELEASE_CODEGEN_UNITS="${CARGO_PROFILE_RELEASE_CODEGEN_UNITS:-1}"

case "$PLATFORM" in
  darwin_arm64|darwin_amd64|linux_amd64|linux_arm64|linux_amd64_musl|linux_arm64_musl|windows_amd64) ;;
  *) echo "error: unsupported platform '$PLATFORM'" >&2; exit 2 ;;
esac

# Pin the macOS deployment target so C objects from build scripts (aws-lc-sys) match
# the Rust objects and do not inherit the build host's SDK version. Go 1.23+
# itself requires macOS 11.
if [[ "$TARGET" == *-apple-darwin ]]; then
  export MACOSX_DEPLOYMENT_TARGET="${MACOSX_DEPLOYMENT_TARGET:-11.0}"
fi

if [[ "$TARGET" == *-windows-* && -z "${STRIP:-}" ]]; then
  # The windows-gnu archive embeds raw-dylib import members (e.g. ntdll.dll)
  # and section-less .dwo members that both GNU strip and llvm-objcopy reject.
  # With LTO it is already ~14 MB, so ship it unstripped.
  NO_STRIP=1
fi
if [[ "$TARGET" == *-apple-darwin && -z "${STRIP:-}" ]]; then
  # Apple `strip -S` corrupts the relocations of aws-lc's assembly objects
  # (p256/p384/p521 scalar multiplication, bignum_kmul, ...): strip exits 0,
  # but the consumer's `go build` then fails in ld with "address=0x... not in
  # any section". Ship the archive unstripped (about +6 MB: 9.2 MB -> 15.4 MB
  # on darwin_arm64). build-uniffi.yml links a Go consumer against the
  # archive, so this kind of breakage fails the build rather than users.
  NO_STRIP=1
fi
if [[ -z "${STRIP:-}" ]]; then
  if [[ "$(uname -s)" == "Darwin" ]]; then STRIP="strip -S"; else STRIP="strip --strip-debug"; fi
fi

mkdir -p "$OUT"
LOG="$(mktemp)"
trap 'rm -f "$LOG"' EXIT

cd "$ROOT"
# rustc only prints native-static-libs when it actually links the staticlib.
# Cleaning just this crate forces that without rebuilding its dependencies.
cargo clean --release --target "$TARGET" -p marketdata-uniffi >/dev/null 2>&1 || true
# --color never: CI sets CARGO_TERM_COLOR=always, and colour codes inside the
# `note:` line would defeat the parsing below.
CARGO_RUSTC=(cargo rustc)
BUILD_TARGET="$TARGET"
if [[ "$TARGET" == *-linux-gnu ]]; then
  # The user's own linker resolves the archive's glibc symbols, so aws-lc's C
  # code must be compiled against the headers of the oldest supported glibc.
  # With those of glibc 2.38 or later it refers to __isoc23_strtol and
  # __isoc23_sscanf, and `go build` fails on any older distribution.
  CARGO_RUSTC=(cargo-zigbuild rustc)
  BUILD_TARGET="$TARGET.${GLIBC_VERSION:-2.17}"
elif [[ "$TARGET" == *-linux-musl ]]; then
  # zig supplies the musl headers for aws-lc's C code. musl targets take no
  # version suffix.
  CARGO_RUSTC=(cargo-zigbuild rustc)
fi
"${CARGO_RUSTC[@]}" --color never -p marketdata-uniffi --release --lib --crate-type staticlib \
  --target "$BUILD_TARGET" -- --print native-static-libs 2>&1 | tee "$LOG"

# Strip any ANSI escapes anyway, in case colour is forced another way.
# $'...' makes the escape byte literal so BSD sed (macOS) and GNU sed agree.
NATIVE_LIBS="$(sed -e $'s/\x1b\\[[0-9;]*m//g' "$LOG" | sed -n 's/.*note: native-static-libs: //p' | head -1 | tr -d '\r')"
if [[ -z "$NATIVE_LIBS" ]]; then
  echo "error: rustc did not report native-static-libs for $TARGET" >&2
  exit 1
fi

if [[ "$TARGET" == *-linux-musl ]]; then
  # rustc names libgcc_s or libunwind for stack unwinding. Alpine's gcc has no
  # libunwind, and a program linked to libgcc_s needs the libgcc package at
  # runtime. gcc's static libgcc_eh has the same symbols, so the program runs
  # on a bare Alpine image and can also be linked with -static.
  NATIVE_LIBS="$(printf '%s\n' "$NATIVE_LIBS" | sed -E 's/-l(gcc_s|unwind)( |$)/-lgcc_eh\2/g')"
  if [[ " $NATIVE_LIBS " != *" -lgcc_eh "* ]]; then
    echo "error: expected -lgcc_s or -lunwind in native-static-libs for $TARGET, got: $NATIVE_LIBS" >&2
    exit 1
  fi
fi

LIB="$TARGET_DIR/$TARGET/release/libmarketdata_uniffi.a"
if [[ ! -f "$LIB" ]]; then
  echo "error: expected static library not found: $LIB" >&2
  exit 1
fi

cp "$LIB" "$OUT/libmarketdata_uniffi.a"
BEFORE=$(wc -c < "$OUT/libmarketdata_uniffi.a" | tr -d ' ')
if [[ "${NO_STRIP:-0}" != "1" ]]; then
  # macOS strip prints one "already stripped" warning per object; keep the
  # output only when the command actually fails.
  STRIP_LOG="$(mktemp)"
  # shellcheck disable=SC2086
  if ! $STRIP "$OUT/libmarketdata_uniffi.a" > "$STRIP_LOG" 2>&1; then
    cat "$STRIP_LOG" >&2
    echo "error: '$STRIP' failed on $OUT/libmarketdata_uniffi.a" >&2
    rm -f "$STRIP_LOG"
    exit 1
  fi
  rm -f "$STRIP_LOG"
fi
AFTER=$(wc -c < "$OUT/libmarketdata_uniffi.a" | tr -d ' ')
printf '%s\n' "$NATIVE_LIBS" > "$OUT/native-static-libs.txt"

# Some -l entries are import libraries shipped inside crates (windows-targets),
# not system libraries. Copy those next to the archive so consumers can link.
SEARCH_DIRS=()
while IFS= read -r dir; do
  [[ -d "$dir" ]] && SEARCH_DIRS+=("$dir")
done < <(cat "$TARGET_DIR/$TARGET"/release/build/*/output 2>/dev/null \
         | sed -n -E 's/^cargo::?rustc-link-search=(native=|all=)?//p' | sort -u)

for token in $NATIVE_LIBS; do
  [[ "$token" == -l* ]] || continue
  name="${token#-l}"
  for dir in "${SEARCH_DIRS[@]+"${SEARCH_DIRS[@]}"}"; do
    if [[ -f "$dir/lib$name.a" ]]; then
      cp "$dir/lib$name.a" "$OUT/"
      echo "bundled import library: lib$name.a (from $dir)"
      break
    fi
  done
done

echo "platform:           $PLATFORM ($TARGET)"
echo "native-static-libs: $NATIVE_LIBS"
echo "archive size:       $BEFORE -> $AFTER bytes"
