#!/usr/bin/env bash
#
# Read the board's log ring over HTTP and decode it (tools/board-log).
#
#   OTA_TOKEN=... scripts/logs.sh
#   OTA_TOKEN=... HOST='[2001:db8::7]' scripts/logs.sh
#   OTA_TOKEN=... scripts/logs.sh --save log.bin   # keep the answer as well
#   scripts/logs.sh --from log.bin                 # decode a kept one
#
# The ring holds the last boots, the crashed one included, until the board loses
# power. Each boot is decoded with the ELF file of its build, which ota.sh keeps
# in elfs/. A build flashed over USB is found in target/ until the next build
# replaces it.
#
# The log names the Wi-Fi network, addresses and the machine's serial number.
# Look before you share it.

set -euo pipefail

from="$PWD"
cd "$(dirname "$0")/.."

HOST="${HOST:-coffee.local}"
ELF="target/riscv32imac-unknown-none-elf/release/firmware"

usage() {
    echo "usage: scripts/logs.sh [--save FILE | --from FILE]" >&2
    exit 2
}

answer=""
fetch=1
case "$#:${1:-}" in
0:) ;;
2:--save) answer="$2" ;;
2:--from) answer="$2" fetch=0 ;;
*) usage ;;
esac

case "$answer" in
"" | /*) ;;
*) answer="$from/$answer" ;;
esac

if [ "$fetch" = 1 ]; then
    if [ -z "${OTA_TOKEN:-}" ]; then
        echo "logs.sh: OTA_TOKEN is not set." >&2
        echo "         It is the bearer token the running firmware holds." >&2
        exit 2
    fi
    if [ -z "$answer" ]; then
        answer="$(mktemp)"
        trap 'rm -f "$answer"' EXIT
    fi
    # -g so that curl takes the brackets of an IPv6 literal as they are.
    curl -fg --no-progress-meter \
        -H "Authorization: Bearer $OTA_TOKEN" \
        -o "$answer" "http://$HOST/log"
fi

# Dates come from the time the answer was written, so --from shows the same ones.
cargo run --quiet -p board-log -- --elfs elfs --elf "$ELF" "$answer"
