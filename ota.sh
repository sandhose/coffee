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
# The board reboots into the new image, and then has 300 s (SELF_TEST_WINDOW)
# to reach Wi-Fi, DHCP and its HTTP server. If it does not, it reboots itself
# back onto the slot you just came from — so a broken build costs a couple of
# minutes, not a trip to wherever the board is. Watch `jura_ota_state` on
# /metrics: 2 is confirmed, a 3 that stays 3 means it rolled back.
#
# OTA_TOKEN here is what is presented to the image being replaced. It is also
# compiled into the image being built, but only as a *fallback*: since CONFIG.md
# the running firmware prefers whatever is stored on the `nvs` partition, so on
# a board that has been configured with `./config.sh set ota_token ...` the
# value baked in below is never consulted. On a board that has not, it is —
# change it and the update after this one needs the new value.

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

# There used to be a Wi-Fi guard here, back when an image could carry baked-in
# credentials and this script could tell from the environment whether it would.
# It cannot any more: credentials live on the `nvs` partition and nowhere else
# (CONFIG.md), so every image is credential-less and the only board that would
# fail the self-test is one whose *stored* credentials are wrong — which is not
# a question the build environment can answer. `./config.sh get` is, and a board
# that has fallen off the network puts up its setup hotspot anyway
# (PROVISIONING.md), so the failure mode this guarded against now self-rescues.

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
# A plain build, and it is safe to be one. This used to `touch
# firmware/src/config.rs` first, to force a rebuild whenever OTA_TOKEN changed —
# cargo cannot see through `option_env!` on its own, and reusing an object file
# built against a *different* token would push an image the board answers to
# with a token nobody knows, leaving USB as the only way back in. That is now
# `cargo:rerun-if-env-changed=OTA_TOKEN` in firmware/build.rs, where it belongs:
# it protects every `cargo build`, not just the ones that go through this
# script, and it costs a rebuild only when the token actually changed rather
# than on every push.
echo "ota.sh: building"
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
