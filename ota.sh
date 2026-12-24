#!/usr/bin/env bash
#
# Build the firmware, turn it into a flashable image, and push it to the board
# over HTTP (OTA.md). The device hosts the endpoint (`firmware::ota`); this is
# the client.
#
#   OTA_TOKEN=... ./ota.sh                 # build, image, push to coffee.local
#   OTA_TOKEN=... HOST=192.0.2.7 ./ota.sh  # ... to a specific address
#   OTA_TOKEN=... ./ota.sh --revert        # roll back to the other slot
#
# The board reboots into the new image, and then has 300 s (SELF_TEST_WINDOW)
# to reach Wi-Fi, DHCP and its HTTP server. If it does not, it reboots itself
# back onto the slot you just came from. Watch `jura_ota_state` on /metrics: 2
# is confirmed, a 3 that stays 3 means it rolled back.
#
# OTA_TOKEN here is what is presented to the image being replaced. It is also
# compiled into the image being built as a fallback: the firmware prefers a
# token stored on the `nvs` partition (`./config.sh set ota_token ...`), and
# only on a board without one does a changed OTA_TOKEN change what the next
# update needs.

set -euo pipefail

cd "$(dirname "$0")"

HOST="${HOST:-coffee.local}"
IMAGE="${IMAGE:-target/firmware-ota.bin}"
ELF="target/riscv32imac-unknown-none-elf/release/firmware"

if [ -z "${OTA_TOKEN:-}" ]; then
    echo "ota.sh: OTA_TOKEN is not set." >&2
    echo "        It is the bearer token compiled into the running firmware;" >&2
    echo "        without it that firmware has no /update route at all." >&2
    exit 2
fi

curl_update() {
    # -f            so a 4xx/5xx is a non-zero exit rather than a printed body
    # -H 'Expect:'  curl adds `Expect: 100-continue` for bodies over 1 KiB and
    #               then waits a second for a response edge-http never sends;
    #               the upload works either way, this just skips the stall
    # --no-progress-meter, but keep -w so the status is always visible
    curl -f --no-progress-meter \
        -H "Authorization: Bearer $OTA_TOKEN" \
        -H "Expect:" \
        -w '\nota.sh: HTTP %{http_code} in %{time_total}s\n' \
        "$@"
}

# The size of the app slots in the partition table on the board, which may differ
# from partitions.csv: OTA never changes the table. Firmware that answers 405
# here only runs on boards with 2 MiB slots.
board_slot_size() {
    local response status size
    response=$(curl --no-progress-meter -H "Authorization: Bearer $OTA_TOKEN" \
        -w '\n%{http_code}' "http://$HOST/update")
    status=${response##*$'\n'}
    case "$status" in
    200) size=$(sed -n 's/^slot_bytes=\([0-9][0-9]*\)$/\1/p' <<<"$response") ;;
    405) size=2097152 ;;
    *) size= ;;
    esac
    if [ -z "$size" ]; then
        echo "ota.sh: cannot read the slot size from http://$HOST/update (HTTP $status)" >&2
        return 1
    fi
    echo "$size"
}

if [ "${1:-}" = "--revert" ]; then
    echo "ota.sh: asking http://$HOST to roll back to the other slot"
    curl_update -X POST "http://$HOST/update/revert"
    exit 0
fi

# From firmware/, because that is where .cargo/config.toml sets the riscv32
# target and rustflags; from the repo root cargo would build for the host.
# firmware/build.rs rebuilds when OTA_TOKEN changes.
echo "ota.sh: building"
(cd firmware && cargo build --release)

# `save-image` without --merge writes just the app image, which is exactly what
# a slot holds. Run from the repo root so espflash finds espflash.toml (and,
# through it, partitions.csv), so its size check is against that table's slots
# rather than its built-in single-app default. --flash-size is
# lowercase: the CLI's value enum is `8mb` while the TOML key wants `8MB`, and
# neither accepts the other's spelling.
#
# No --partition-table: an app image contains no partition table, and only
# --merge (a whole-flash image) would need one.
echo "ota.sh: imaging"
espflash save-image --chip esp32c6 --flash-size 8mb "$ELF" "$IMAGE"

SIZE=$(wc -c <"$IMAGE" | tr -d ' ')
SLOT_SIZE=$(board_slot_size)
if [ "$SIZE" -gt "$SLOT_SIZE" ]; then
    echo "ota.sh: the image is $SIZE bytes but the board's slots are $SLOT_SIZE; not pushing" >&2
    exit 1
fi
# The board's log is encoded against this ELF file (scripts/logs.sh). espflash
# puts the hash in the image, so the file is found by it: two builds of an
# uncommitted tree share a build id.
BUILD_ID=$(cd firmware && git describe --always --dirty 2>/dev/null || echo unknown)
ELF_HASH=$(shasum -a 256 "$ELF" | cut -c 1-16)
mkdir -p elfs
cp "$ELF" "elfs/$BUILD_ID-$ELF_HASH.elf"
echo "ota.sh: kept elfs/$BUILD_ID-$ELF_HASH.elf ($(du -sh elfs | cut -f 1) in elfs/)"

echo "ota.sh: pushing $SIZE bytes (of $SLOT_SIZE) to http://$HOST/update"

# --data-binary, not --data: the latter mangles newlines. @ reads the file, so
# curl sets Content-Length, which the device requires to size the slot write.
curl_update --data-binary "@$IMAGE" "http://$HOST/update"

echo "ota.sh: the board is rebooting into the new image; the self-test has up to"
echo "        5 minutes from boot, then check jura_ota_state on http://$HOST/metrics"
