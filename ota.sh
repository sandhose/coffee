#!/usr/bin/env bash
#
# Build the firmware, turn it into a flashable image, and push it to the board
# over HTTP — OTA.md's "one command" wrapper. No tool ships this: espflash's
# whole OTA story is `save-image` (every one of its subcommands is
# serial-port-based), and the ecosystem's push tools are all tied to other
# runtimes. So the device hosts the endpoint (`firmware::ota`) and this is the
# client.
#
#   OTA_TOKEN=... ./ota.sh                 # build, image, push to coffee.local
#   OTA_TOKEN=... HOST=192.0.2.7 ./ota.sh  # ... to a specific address
#   OTA_TOKEN=... ./ota.sh --revert        # roll back to the other slot
#
# The board reboots into the new image, and then has ~120 s to reach Wi-Fi,
# DHCP and its HTTP server. If it does not, it reboots itself back onto the
# slot you just came from — so a broken build costs a couple of minutes, not a
# trip to wherever the board is. Watch `jura_ota_state` on /metrics: 2 is
# confirmed, a 3 that stays 3 means it rolled back.
#
# The same OTA_TOKEN is used twice on purpose: it is compiled into the image
# being built *and* presented to the image being replaced. Change it and the
# update after this one needs the new value.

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

# The image is about to become the only firmware on the board, and the
# self-test that decides whether it stays requires Wi-Fi and a DHCP lease. An
# image built without credentials cannot get either, so it would install,
# fail, and roll back — two minutes to find out something checkable here.
if [ -z "${WIFI_SSID:-}" ] && [ -z "${OTA_ALLOW_NO_WIFI:-}" ]; then
    echo "ota.sh: WIFI_SSID is not set, so the image would be built with the" >&2
    echo "        placeholder credentials, fail its self-test and roll back." >&2
    echo "        Set WIFI_SSID/WIFI_PASSWORD, or OTA_ALLOW_NO_WIFI=1 if you" >&2
    echo "        really mean it." >&2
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

if [ "${1:-}" = "--revert" ]; then
    echo "ota.sh: asking http://$HOST to roll back to the other slot"
    curl_update -X POST "http://$HOST/update/revert"
    exit 0
fi

# From firmware/, because that is where .cargo/config.toml sets the riscv32
# target and build-std; from the repo root cargo would build for the host.
#
# The `touch` is load-bearing, not hygiene. None of the compile-time secrets
# (OTA_TOKEN, HISTORY_TOKEN, WIFI_*) is wired to a `cargo:rerun-if-env-changed`,
# so cargo happily reuses an object file built with a *different* token. Push
# that and the board comes up with a token nobody knows — which, for OTA_TOKEN
# specifically, means the next update has to be done over USB. Half a minute of
# rebuild is the cheap side of that trade.
echo "ota.sh: building"
touch firmware/src/http.rs firmware/src/net.rs
(cd firmware && cargo build --release)

# `save-image` without --merge writes just the app image, which is exactly what
# a slot holds. Run from the repo root so espflash finds espflash.toml (and,
# through it, partitions.csv) — that is what makes it report the real 2 MiB
# partition size instead of its built-in single-app default, i.e. what makes
# "does this fit?" mean anything here. --flash-size is passed explicitly
# anyway, and spelled lowercase: the CLI's value enum is `8mb` while the TOML
# key wants `8MB`, and neither accepts the other's spelling.
#
# No --partition-table: an app image contains no partition table, and only
# --merge (a whole-flash image) would need one.
echo "ota.sh: imaging"
espflash save-image --chip esp32c6 --flash-size 8mb "$ELF" "$IMAGE"

SIZE=$(wc -c <"$IMAGE" | tr -d ' ')
echo "ota.sh: pushing $SIZE bytes to http://$HOST/update"

# --data-binary, not --data: the latter mangles newlines and strips nothing
# useful from a binary. @ reads the file, so curl sets Content-Length, which
# the device requires — it will not start writing a slot it cannot size first.
curl_update --data-binary "@$IMAGE" "http://$HOST/update"

echo "ota.sh: the board is rebooting into the new image; give the self-test"
echo "        ~2 minutes, then check jura_ota_state on http://$HOST/metrics"
