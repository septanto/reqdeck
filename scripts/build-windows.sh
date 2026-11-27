#!/usr/bin/env bash
# Cross-build an x64 Windows executable from Linux or WSL.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

target=x86_64-pc-windows-gnu
linker=${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}

for tool in cargo rustup "$linker" x86_64-w64-mingw32-dlltool; do
    if ! command -v "$tool" >/dev/null 2>&1; then
        echo "Missing build tool: $tool" >&2
        echo "Install Rust and MinGW-w64; see README.md for setup instructions." >&2
        exit 1
    fi
done

if ! rustup target list --installed | grep -Fxq "$target"; then
    echo "Missing Rust target. Run: rustup target add $target" >&2
    exit 1
fi

export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="$linker"
cargo build --locked --release --target "$target" "$@"
echo "Windows executable: target/$target/release/posterman.exe"
