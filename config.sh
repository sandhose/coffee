#!/usr/bin/env bash
#
# Read and write the board's runtime configuration over HTTP — CONFIG.md's
# client, and the sibling of ota.sh. The values it deals in (hostname, Wi-Fi
# credentials, the bearer token, the MQTT broker and topic) used to be compiled
# into the image or not exist at all; they now live on the `nvs` flash
# partition, which is what makes one OTA image generic across boards.
#
#   OTA_TOKEN=... ./config.sh get
#   OTA_TOKEN=... ./config.sh set wifi_ssid MyNetwork wifi_password secret
#   OTA_TOKEN=... ./config.sh set hostname ""            # clear it
#   OTA_TOKEN=... ./config.sh set mqtt_broker mqtt.lan:1883
#   OTA_TOKEN=... ./config.sh reboot
#   OTA_TOKEN=... HOST=192.0.2.7 ./config.sh get
#
# Stored values take effect on the **next boot** — the firmware reads them once,
# before Wi-Fi comes up, and never re-reads them. So `set` and then `reboot`.
#
# Two ways to lock yourself out, both worth saying out loud:
#
# - Changing `ota_token` changes the token every one of these routes (and
#   /update) will want *after the reboot*. Write the new one down first.
# - Changing `wifi_ssid`/`wifi_password` to something wrong costs a USB cable:
#   there is no AP-mode fallback yet. The compile-time credentials are still
#   the bootstrap path, not a safety net — flash config wins over them.

set -euo pipefail

cd "$(dirname "$0")"

HOST="${HOST:-coffee.local}"

usage() {
    cat >&2 <<'EOF'
usage: config.sh get
       config.sh set <key> <value> [<key> <value> ...]
       config.sh reboot

keys: hostname, wifi_ssid, wifi_password, ota_token,
      mqtt_broker, mqtt_topic
      (an empty value clears the key, so the value compiled into the
       image shows through again — for mqtt_broker that means MQTT
       off, and for mqtt_topic the coffee/<hostname> default)

env:  OTA_TOKEN  required — the bearer token the running firmware holds
      HOST       default coffee.local
EOF
    exit 2
}

if [ -z "${OTA_TOKEN:-}" ]; then
    echo "config.sh: OTA_TOKEN is not set." >&2
    echo "           It is the bearer token the running firmware holds;" >&2
    echo "           without it that firmware has no /config route at all." >&2
    exit 2
fi

# Same flags as ota.sh's: -f so a 4xx/5xx is a non-zero exit rather than a
# printed body, and the status line always visible.
curl_config() {
    curl -f --no-progress-meter \
        -H "Authorization: Bearer $OTA_TOKEN" \
        -H "Expect:" \
        -w '\nconfig.sh: HTTP %{http_code} in %{time_total}s\n' \
        "$@"
}

case "${1:-}" in
get)
    [ $# -eq 1 ] || usage
    curl_config "http://$HOST/config"
    ;;

set)
    shift
    [ $# -ge 2 ] || usage
    # Pairs, so an odd number of arguments is a typo rather than a key with an
    # empty value — `config.sh set hostname ""` is how you mean that.
    [ $(($# % 2)) -eq 0 ] || usage

    # The body is `key=value` lines, so a value may not contain a newline; the
    # device rejects one anyway (along with every other control character).
    body=""
    while [ $# -gt 0 ]; do
        case "$2" in
        *$'\n'*)
            echo "config.sh: values cannot contain newlines ($1)" >&2
            exit 2
            ;;
        esac
        body+="$1=$2"$'\n'
        shift 2
    done

    # --data-binary, not --data: the latter strips newlines, which are the
    # entire framing here. @- reads the body from stdin, so curl sets a
    # Content-Length — which the device requires.
    printf '%s' "$body" | curl_config --data-binary @- "http://$HOST/config"
    echo "config.sh: stored; run './config.sh reboot' to put it into effect"
    ;;

reboot)
    [ $# -eq 1 ] || usage
    echo "config.sh: asking http://$HOST to restart"
    # The board answers first and resets half a second later, so this returns
    # normally; the connection is simply gone afterwards.
    curl_config -X POST "http://$HOST/reboot"
    ;;

*)
    usage
    ;;
esac
