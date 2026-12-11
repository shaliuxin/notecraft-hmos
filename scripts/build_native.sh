#!/usr/bin/env bash
# Build the NoteCraft Rust static library (every ABI in NOTECRAFT_NATIVE_TARGETS) before
# hvigor/CMake. Runs on Windows (Git Bash) or macOS/Linux.
#
# Windows cross-compile rule (do NOT break this): the OHOS NDK ships <triple>-clang as a Unix
# shell script on Windows (fails with "not a valid Win32 application"). The C compiler, archiver
# and linker MUST be the PE binaries clang.exe / llvm-ar.exe, which carry their own OHOS sysroot.
#
# Toolchain: the upstream rust-toolchain.toml pins 1.100.1, which is not installed on this
# machine. The workspace declares rust-version = 1.95 / edition 2024, so the local stable
# (1.99.x, with both OHOS targets) builds it fine — same decision the anicraft port made.
# RUSTUP_TOOLCHAIN=stable overrides the pin without deleting the file (provenance kept).
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
if [[ -f "$ROOT/scripts/dev.local.env" ]]; then source "$ROOT/scripts/dev.local.env"; fi
export RUSTUP_TOOLCHAIN="${RUSTUP_TOOLCHAIN:-stable}"

# Locate the HarmonyOS native SDK (Windows DevEco Studio layout, or a macOS one).
SDK="${NOTECRAFT_NATIVE_SDK:-}"
if [[ -z "$SDK" ]]; then
  for candidate in \
    "/c/Program Files/Huawei/DevEco Studio/sdk/default/openharmony/native" \
    "/c/Program Files/Huawei/DevEco-Studio/sdk/default/openharmony/native" \
    "/Applications/DevEco-Studio.app/Contents/sdk/default/openharmony/native" \
    "${DEVECO_SDK_HOME:-}/default/openharmony/native" \
    "${HOS_SDK_HOME:-}"; do
    if [[ -n "$candidate" && -d "$candidate/llvm" && -d "$candidate/sysroot" ]]; then SDK="$candidate"; break; fi
  done
fi
[[ -n "$SDK" && -d "$SDK/llvm/bin" ]] || { echo "HarmonyOS native SDK not found (set NOTECRAFT_NATIVE_SDK)" >&2; exit 1; }

# Pick the PE binaries on Windows; the bare names elsewhere.
if [[ -x "$SDK/llvm/bin/clang.exe" ]]; then
  CC_BIN="$SDK/llvm/bin/clang.exe"
  AR_BIN="$SDK/llvm/bin/llvm-ar.exe"
else
  CC_BIN="$SDK/llvm/bin/clang"
  AR_BIN="$SDK/llvm/bin/llvm-ar"
fi
[[ -x "$CC_BIN" ]] || { echo "OHOS clang not usable: $CC_BIN" >&2; exit 1; }

# NoteCraft bundles its Noto faces (incl. the 16 MB CJK face) as bytes inside the
# notecraft-text crate, so there is no CRAFT_FONTS_DIR mechanism to feed here.

# Both ABIs ship so one HAP runs on ARM devices and the x86_64 phone/PC emulator images.
TARGETS="${NOTECRAFT_NATIVE_TARGETS:-aarch64-unknown-linux-ohos x86_64-unknown-linux-ohos}"
PROFILE="${NOTECRAFT_RUST_PROFILE:-release}"
case "$PROFILE" in
  release) ARGS+=(--release);;
  debug) ARGS+=(--profile dev);;
  *) echo 'NOTECRAFT_RUST_PROFILE must be release or debug' >&2; exit 2;;
esac

# cargo 只从「当前工作目录」向上查找 .cargo/config.toml——必须站在 native/rust 里跑，
# 否则 native/rust/.cargo/config.toml 的 OHOS target 配置（-fuse-ld=lld、--sysroot 等）
# 全部不生效（cargo 不会读子目录的 config；notecraft 实撞：Strawberry ld 抢链接器）。
cd "$ROOT/native/rust"

for target in $TARGETS; do
  case "$target" in
    aarch64-unknown-linux-ohos|x86_64-unknown-linux-ohos|armv7-unknown-linux-ohos) ;;
    *) echo "Unsupported target: $target" >&2; exit 2;;
  esac
  [[ -d "$(rustup run "$RUSTUP_TOOLCHAIN" rustc --print sysroot)/lib/rustlib/$target" ]] || { echo "Install target: rustup target add $target" >&2; exit 1; }
  suffix="${target//-/_}"
  upper="$(printf '%s' "$suffix" | tr '[:lower:]' '[:upper:]')"
  echo "=== building $target ($PROFILE, toolchain $RUSTUP_TOOLCHAIN) ===" >&2
  # No --locked: the hmos workspace manifest is edited on purpose (adds the notecraft-hmos
  # crate), which legitimately changes Cargo.lock.
  env "CC_${suffix}=$CC_BIN" "AR_${suffix}=$AR_BIN" \
      "CARGO_TARGET_${upper}_AR=$AR_BIN" "CARGO_TARGET_${upper}_CC=$CC_BIN" \
      "CARGO_TARGET_${upper}_LINKER=$CC_BIN" \
      cargo build -p notecraft-hmos --target "$target" "${ARGS[@]}"
done

echo "=== native libraries ready ===" >&2
for target in $TARGETS; do
  lib="$ROOT/native/rust/target/$target/$PROFILE/libnotecraft_hmos.a"
  if [[ -f "$lib" ]]; then
    echo "  $target: $(du -h "$lib" | cut -f1)  $lib" >&2
  else
    echo "  $target: MISSING $lib" >&2
  fi
done