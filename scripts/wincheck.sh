#!/usr/bin/env bash
#
# Typechecks the Windows backend from a non-Windows machine.
#
# `cargo check --target x86_64-pc-windows-msvc` on the real crate does not work here:
# `aws-lc-sys` compiles C with the host toolchain and fails long before reaching any of
# this project's code. This builds a throwaway crate that includes the real sources by
# path, with the real `windows` and `wmi` crates, and only Tauri replaced by a shim
# covering the handful of items `platform/windows/notify.rs` uses.
#
# It is not a substitute for the Windows CI build — it does not link, and it does not
# compile the frontend. It is a fast check that catches the mistakes that matter when
# editing `src-tauri/src/platform/windows/` without a Windows box to hand.
#
# Usage: scripts/wincheck.sh
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SRC="$REPO_ROOT/src-tauri"
BUILD_DIR="${TMPDIR:-/tmp}/better-dns-jumper-wincheck"
TARGET="x86_64-pc-windows-msvc"

if ! rustup target list --installed | grep -qx "$TARGET"; then
    echo "Installing the $TARGET standard library..."
    rustup target add "$TARGET"
fi

mkdir -p "$BUILD_DIR/src" "$BUILD_DIR/tauri-shim/src"

cat > "$BUILD_DIR/tauri-shim/Cargo.toml" <<'EOF'
[package]
name = "tauri"
version = "2.0.0"
edition = "2021"

[dependencies]
serde = { version = "1", features = ["derive"] }
EOF

cat > "$BUILD_DIR/tauri-shim/src/lib.rs" <<'EOF'
//! The smallest slice of Tauri's surface that platform/windows/notify.rs touches.
#[derive(Clone)]
pub struct AppHandle;

#[derive(Debug)]
pub struct Error;

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "tauri shim error")
    }
}

pub trait Emitter {
    fn emit<S: serde::Serialize + Clone>(&self, event: &str, payload: S) -> Result<(), Error>;
}

impl Emitter for AppHandle {
    fn emit<S: serde::Serialize + Clone>(&self, _event: &str, _payload: S) -> Result<(), Error> {
        Ok(())
    }
}
EOF

# The `windows` feature list must stay in step with src-tauri/Cargo.toml, or this checks
# a different API surface than the real build compiles against.
cat > "$BUILD_DIR/Cargo.toml" <<'EOF'
[package]
name = "wincheck"
version = "0.0.0"
edition = "2021"

[lib]
path = "src/lib.rs"

[dependencies]
log = "0.4"
serde = { version = "1", features = ["derive"] }
serde_json = "1"
thiserror = "2"
tauri = { path = "tauri-shim" }

[target.'cfg(windows)'.dependencies]
wmi = "0.17.3"
windows = { version = "0.62", features = [
    "Win32_Devices_DeviceAndDriverInstallation",
    "Win32_Foundation",
    "Win32_NetworkManagement_IpHelper",
    "Win32_NetworkManagement_Ndis",
    "Win32_Networking_WinSock",
    "Win32_System_LibraryLoader",
    "Win32_System_Registry",
] }

[workspace]
EOF

cat > "$BUILD_DIR/src/lib.rs" <<EOF
#[path = "$SRC/src/error.rs"]
pub mod error;

#[path = "$SRC/src/platform/mod.rs"]
pub mod platform;

#[path = "$SRC/src/utils/mod.rs"]
pub mod utils;
EOF

echo "Checking $SRC/src/platform/windows against $TARGET..."
cd "$BUILD_DIR"
cargo check --target "$TARGET" "$@"
