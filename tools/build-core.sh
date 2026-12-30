#!/bin/sh
# Builds the Rust half for a target: aarch64-apple-ios (iPhone) or aarch64-apple-ios-sim (simulator).
set -eu
cd "$(dirname "$0")/../core"
target=${1:-aarch64-apple-ios}
rustup target add "$target"
IPHONEOS_DEPLOYMENT_TARGET=26.0 cargo build --release --lib --target "$target"
