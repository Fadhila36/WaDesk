#!/bin/bash
# Leaves only compiled dependencies in target/, so the saved cache stays small.
set -euo pipefail
cd "$(dirname "$0")/../.."

cargo clean --locked --package wadesk
cargo clean --locked --package wadesk --release
rm -rf target/debug/incremental target/release/incremental
