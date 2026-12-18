#!/bin/sh
# Release build of the macOS app: target/release/bundle/macos/DisplaySwitch.app
#
# The compiler writes the paths of third-party sources into the program, and
# those sit under the home folder, so they would carry the name of whoever
# built it. Here the home folder is written as /build instead. Everyday
# `cargo build` and `cargo test` are not affected.
set -eu
cd "$(dirname "$0")/../.."
RUSTFLAGS="${RUSTFLAGS:-} --remap-path-prefix=$HOME=/build" cargo tauri build --bundles app
