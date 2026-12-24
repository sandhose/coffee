#!/usr/bin/env bash
# Prints the firmware's size budgets for the default feature set and exits
# non-zero if one is exceeded.
#
#   scripts/budgets.sh              build the release firmware, then measure it
#   scripts/budgets.sh --no-build   measure the ELF already in target/
#
# Needs espflash and the llvm-tools rustup component. With OTA_IMAGE set, the
# OTA image is kept at that path. With GITHUB_STEP_SUMMARY set, the table is
# appended to it.
set -euo pipefail

STACK_FLOOR=$((48 * 1024))     # STACK_FLOOR in firmware/build.rs
STACK_MARGIN_MIN=2000
OTA_IMAGE_MAX=2070000          # the OTA slot is 2,097,152 B
RTC_PERSISTENT_EXPECTED=20     # RETAINED_SIZE in firmware/build.rs
RTC_MAX=$((16 * 1024))         # the chip's RTC memory
BODY_SPARE=1024                # what the_body_fits_the_firmware_buffer keeps free

cd "$(dirname "$0")/.."
elf=target/riscv32imac-unknown-none-elf/release/firmware

case "${1:-}" in
  "") (cd firmware && cargo build --release --locked) ;;
  --no-build) ;;
  *) echo "usage: $0 [--no-build]" >&2; exit 2 ;;
esac
[ -f "$elf" ] || { echo "no ELF at $elf" >&2; exit 2; }
command -v espflash >/dev/null || { echo "espflash not found" >&2; exit 2; }

llvm_size=$(find "$(rustc --print sysroot)/lib/rustlib" -name llvm-size -type f | head -n 1)
[ -n "$llvm_size" ] || { echo "llvm-size not found: rustup component add llvm-tools" >&2; exit 2; }

tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

sections=$("$llvm_size" -A "$elf")
section() {
  local size
  size=$(awk -v name="$1" '$1 == name { print $2 }' <<<"$sections")
  [ -n "$size" ] || { echo "no $1 section in $elf" >&2; exit 2; }
  echo "$size"
}
stack=$(section .stack)
bss=$(section .bss)
rtc=$(section .rtc_fast.persistent)
rtc_log=$(section .rtc_log)

# espflash reads the flash size and partition table from espflash.toml here.
image=${OTA_IMAGE:-$tmp/ota.bin}
espflash save-image --chip esp32c6 --flash-size 8mb "$elf" "$image" >&2
ota=$(wc -c <"$image" | tr -d ' ')

if ! test_log=$(cargo test --locked -p coffee-core --lib the_body_fits_the_firmware_buffer -- --nocapture 2>&1); then
  echo "$test_log" >&2
  body_failed=1
fi
body=$(sed -n 's/^worst case, 24 products: \([0-9]*\) bytes.*/\1/p' <<<"$test_log")
body_len=$(sed -n 's/^pub const BODY_LEN: usize = \([0-9_]*\);.*/\1/p' coffee-core/src/render.rs | tr -d _)
[ -n "$body" ] && [ -n "$body_len" ] || { echo "cannot read the /metrics body size" >&2; exit 2; }
body_headroom=$((body_len - BODY_SPARE - body))

failed=0
rows=""
row() { # name value limit ok
  local status=ok
  if [ "$4" -ne 1 ]; then status=FAIL; failed=1; fi
  rows+="| $1 | $2 | $3 | $status |"$'\n'
}
margin=$((stack - STACK_FLOOR))
row "stack margin over 48 KiB (.stack $stack B)" "$margin B" ">= $STACK_MARGIN_MIN B" $((margin >= STACK_MARGIN_MIN))
row ".bss" "$bss B" "-" 1
row "OTA image" "$ota B" "<= $OTA_IMAGE_MAX B" $((ota <= OTA_IMAGE_MAX))
row ".rtc_fast.persistent" "$rtc B" "= $RTC_PERSISTENT_EXPECTED B" $((rtc == RTC_PERSISTENT_EXPECTED))
row "RTC memory (log ring $rtc_log B)" "$((rtc + rtc_log)) B" "<= $RTC_MAX B" $((rtc + rtc_log <= RTC_MAX))
row "/metrics worst-case body headroom (body $body B)" "$body_headroom B" ">= 0 B" $((body_headroom >= 0 && ${body_failed:-0} == 0))

table="| budget | value | limit | status |"$'\n'"|---|---|---|---|"$'\n'"$rows"
printf '%s' "$table"
if [ -n "${GITHUB_STEP_SUMMARY:-}" ]; then
  printf '### Firmware budgets\n\n%s' "$table" >>"$GITHUB_STEP_SUMMARY"
fi
exit "$failed"
