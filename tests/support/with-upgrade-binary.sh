#!/usr/bin/env bash
# Build a second, independently versioned server without editing the checkout.
set -euo pipefail
scratch=$(mktemp -d)
trap 'rm -rf "$scratch"' EXIT
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-$PWD/target}"
mkdir -p "$scratch/frontend/src/lib"
cp -R Cargo.toml Cargo.lock build.rs src migrations "$scratch/"
cp -R frontend/src/lib/is.json frontend/src/lib/locales "$scratch/frontend/src/lib/"
sed -i '/^name = "hrrdarr"$/,/^edition = /s/^version = .*/version = "1.2.3"/' "$scratch/Cargo.toml"
sed -i '/^name = "hrrdarr"$/ { n; s/^version = .*/version = "1.2.3"/; }' "$scratch/Cargo.lock"
cargo build --locked --manifest-path "$scratch/Cargo.toml" --bin hrrdarr
export HRRDARR_TEST_UPGRADE_BINARY="$scratch/hrrdarr"
cp "$CARGO_TARGET_DIR/debug/hrrdarr" "$HRRDARR_TEST_UPGRADE_BINARY"
test "$("$HRRDARR_TEST_UPGRADE_BINARY" --version)" = "hrrdarr 1.2.3"
cargo test --locked --test system_suite signed_upgrade_commits_once_and_survives_a_cold_start -- --ignored
