#!/usr/bin/env bash
# Windows x64, Git Bash. Используем тот же GNU toolchain, что и для проверенной TinyASR DLL.
set -euo pipefail
root=$(cd -- "$(dirname -- "$0")" && pwd)
export PATH="$HOME/.cargo/bin:$PATH"
export RUSTUP_TOOLCHAIN=1.101.0-x86_64-pc-windows-gnu
sysroot=$(cygpath -u "$(rustc --print sysroot | tr -d '\r')")
bin="$sysroot/lib/rustlib/x86_64-pc-windows-gnu/bin/self-contained"
# windows-link generates import libraries for Windows APIs.
if [[ -d /c/tmp/zcode-w64devkit/extract/w64devkit/bin ]]; then
    export PATH="/c/tmp/zcode-w64devkit/extract/w64devkit/bin:$PATH"
fi
dlltool=$(command -v dlltool.exe || command -v x86_64-w64-mingw32-dlltool.exe || true)
export PATH="$bin:$PATH"
export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$(cygpath -w "$bin/x86_64-w64-mingw32-gcc.exe")"
export RUSTFLAGS="-C link-self-contained=yes -C link-arg=-Wl,--no-insert-timestamp"
if [[ -n "$dlltool" ]]; then export RUSTFLAGS="$RUSTFLAGS -C dlltool=$(cygpath -m "$dlltool")"; fi
cd "$root"
exec cargo "$@"
