#!/usr/bin/env bash
# See your keys and dials with no Stream Deck attached: builds the plugin and deckview, then serves
# a live deck at http://127.0.0.1:8642/ driven by the real plugin binary (demo telemetry by default).
#
#   ./deckview.sh                              # the Voidglass Touch Plus profile, or the last one viewed
#   ./deckview.sh --profile "Voidglass Touch Galleon"
#   ./deckview.sh --port 9000 --log debug
#
# The plugin is the release build: a debug build cannot draw a 75 ms tick in time, so animations
# play slower than on a real deck. Leave it running: `cargo build --release -p sc-streamdeck` in
# another terminal and it restarts the plugin.
set -euo pipefail
cd "$(dirname "$0")"
cargo xtask generate >/dev/null && cargo xtask placeholder-art >/dev/null && cargo xtask brand-art >/dev/null
cargo build --release -p sc-streamdeck
cargo build --manifest-path deckview/Cargo.toml
# --demo data explicitly: with no --demo the saved Telemetry choice
# decides (first run off, for the packaged deck); development wants
# demo data, and a forwarded --demo later on the line still wins.
exec deckview/target/debug/voidglass-touch --plugin "$PWD/target/release/sc-streamdeck" --demo data "$@"
