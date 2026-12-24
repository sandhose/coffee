# OTA feasibility notes (ESP32-C6, esp-hal 1.2.3)

Research notes on adding over-the-air updates, verified against pinned crate
sources (esp-bootloader-esp-idf 0.6.0, esp-storage 0.10.0, edge-http 0.9.0,
espflash 4.5.0, ESP-IDF v5.5 bootloader). **Shipped** — see `firmware/src/ota.rs`
and `./ota.sh`.

**Verdict: feasible.** The stock espflash bootloader gives image verification
and slot fallback for free, and — non-obvious, verified in ESP-IDF source — it
honours `ota_state == INVALID/ABORTED` even without rollback support compiled
in, so firmware-driven revert works with no custom bootloader.

## What the stock bootloader does (espflash's prebuilt, ESP-IDF v5.5 defaults)

- **Every boot fully verifies the selected image**: magic byte, segment sanity,
  checksum, and the appended SHA-256 (espflash always sets `append_digest = 1`).
- **Falls back on verification failure**: a corrupt/truncated image in the
  selected slot → it walks to the other slot. A botched upload cannot brick.
- **Honours `ota_state` INVALID/ABORTED** when picking among otadata entries
  (`bootloader_common_ota_select_invalid()` is not behind any `#ifdef`), so
  `set_current_ota_state(Invalid)` + reset = working explicit revert.
- **Missing** (needs `CONFIG_BOOTLOADER_APP_ROLLBACK_ENABLE=y`, default off):
  the automatic `NEW → PENDING_VERIFY → ABORTED` transitions, i.e. *automatic*
  rollback when the new app never runs.

### Fail-safe pattern that works with the stock bootloader

Invert the default — mark INVALID first, confirm later:

1. On a trial boot (state == New, booted slot == selected slot): first thing
   after `esp_hal::init`, `set_current_ota_state(Invalid)` (~50 ms).
2. Normal init.
3. Self-test task: Wi-Fi associated + DHCP + HTTP bound (+ BLE session) within
   300 s (`SELF_TEST_WINDOW`) → `set_current_ota_state(Valid)`; timeout →
   `software_reset()` (otadata already says Invalid → boots the old slot).

Any crash/hang/WDT reset after step 1 lands back on the previous slot.
Residual brick window: a SHA-valid image that hangs before step 1 — a few
hundred µs of init code. USB recovery always possible.

**API caveat (verified):** `Ota::current_app_partition()` picks by max
sequence and ignores `ota_state` — after a revert it reports the *bad* slot.
Use `PartitionTable::booted_partition()` (MMU-register based) for identity.

## Crates

- `esp-storage = { version = "0.10.0", features = ["defmt", "esp32c6"] }` —
  matches esp-hal 1.2.3, **zero new transitive deps** (esp-sync 0.3.0 and
  esp-rom-sys 0.1.5 already in the lock). `FlashStorage::new(peripherals.FLASH)`.
- `esp-bootloader-esp-idf` 0.6.0 is already a dependency; its `OtaUpdater`
  provides `next_partition()`, `activate_next_partition()`,
  `set_current_ota_state()`. Since 0.6 it takes a concrete
  `&mut esp_storage::FlashStorage` rather than being generic over
  `embedded_storage`. Its only image-verify helper is the synchronous
  `PartitionEntry::sha256`; the read-back SHA-256 that yields between chunks is
  rolled by hand via the C6's `esp_hal::sha` peripheral (~1 s).

## Partition table (8 MB flash; for the image size see docs/image-size.md)

```csv
# Name,   Type, SubType,   Offset,   Size,     Flags
nvs,      data, nvs,       0x9000,   0x4000,
otadata,  data, ota,       0xd000,   0x2000,
phy_init, data, phy,       0xf000,   0x1000,
ota_0,    app,  ota_0,     0x10000,  0x200000,
ota_1,    app,  ota_1,     0x210000, 0x200000,
stats,    data, undefined, 0x410000, 0x200000,
```

- Table at 0x8000 (default offset esp-bootloader-esp-idf compiles in — don't move).
- otadata must be exactly 0x2000 (`Ota::new` rejects otherwise).
- `nvs` was dead space when this was written and now holds the runtime
  configuration store — the hostname, Wi-Fi credentials and the bearer token
  (see CONFIG.md). That is what makes an OTA image generic across boards.
- No `factory` slot; espflash then targets the first app partition → USB
  flashes land in ota_0. `stats` (2 MiB, the on-flash brew history rings —
  see docs/archive/STATS.md) now occupies what used to be spare here; ~1.9 MB is still
  spare past it.
- **No linker/memory.x changes**: the image is bootloader-MMU-mapped, the same
  binary works in either slot. `esp_app_desc!()` is already invoked.

Workflow changes: `espflash.toml` at workspace root with
`[idf_format_args] partition_table = "partitions.csv"`, and add
`--erase-parts otadata` to the runner in `firmware/.cargo/config.toml` —
**without it, `cargo run` over USB can silently boot the old slot** because
otadata still selects ota_1. OTA payload: `espflash save-image --chip esp32c6
-s 8mb <elf> firmware.bin`.

**Pushing the update: no standard tooling exists, and that's fine.**
Checked against espflash 4.5.0's full command set: every subcommand is
serial-port-based — `save-image` (payload generation) is its entire OTA
story; there is no network-push command. The ecosystem's push tools all
live elsewhere (Arduino's espota.py is Arduino-runtime-only; ESP-IDF's
esp_https_ota is device-side *pull*, needs IDF). For bare-metal Rust the
standard pattern is exactly what this plan builds: a device-hosted upload
endpoint, pushed to with any HTTP client. Ship a small wrapper so it's one
command (script or cargo alias):

```sh
# ota.sh — build, image, push
(cd firmware && cargo build --release)
espflash save-image --chip esp32c6 -s 8mb target/riscv32imac-unknown-none-elf/release/firmware firmware.bin
curl -f -H "Authorization: Bearer $OTA_TOKEN" --data-binary @firmware.bin http://coffee.local/update
```

## Flash writes vs. the radio (THE open risk)

esp-storage wraps each ROM flash op in a **global interrupt-disable** critical
section (unlike ESP-IDF, which keeps IRAM Wi-Fi/BT ISRs running). Per 4 KiB
sector: erase ~30–45 ms (max 300+) + program ~10 ms. A 0.93 MiB image ≈ 239
sectors ≈ 10–13 s cumulative interrupts-off.

- Write one 4 KiB sector per call, yield ~10 ms between sectors (~25–40 s total).
- Never use `NorFlash::erase` across a 64 KiB block boundary (150 ms–2 s in one
  critical section). `Storage::write` erases per-sector internally.
- Feed the MWDT from the OTA loop directly (the feeder task is starved during
  each window).
- Consider deliberately tearing down the BLE session for the duration.
- `FlashStorage::write` has a 4 KiB stack frame (in-crate, invisible to our
  `large_stack_frames` lint) — keep our staging buffer in a `static`.
- **Unverified: whether an active BLE link + Wi-Fi survive repeated ~50 ms
  interrupt-off windows on C6.** No known issue either way (the historical
  esp-storage hangs were dual-core ESP32/S3 problems). Measure first with a
  debug endpoint writing N sectors of the inactive slot.

## HTTP upload path (edge-http 0.9.0)

- `Connection` implements `embedded_io_async::Read` for the request body
  (Content-Length and chunked both handled) — streaming into the 4 KiB staging
  buffer works with the existing handler structure.
- Gotcha: `initiate_response()` drains the remaining request body through a
  64-byte buffer before sending the status — an early 401/413 on a 1 MB upload
  still reads the whole megabyte. Reject before body, or return `Err` to just
  close the socket.
- RX_BUF_LEN=1024 caps transfer at ~330 KB/s on LAN → ~3 s, negligible vs flash.
- **Auth is mandatory**: the server binds 0.0.0.0:80 on the co-working LAN
  (tailnet reaches it via subnet router — see docs/archive/TAILNET.md), so `/update` is
  LAN-exposed. Bearer token (constant-time compare); refuse to register the
  route if unset. *(Since CONFIG.md the token is read from the `nvs`
  partition at boot, with `option_env!("OTA_TOKEN")` as the fallback — the
  compile-time value is now the bootstrap path rather than the only one. The
  same token also guards `/config` and `/reboot`.)*
- Pre-checks before writing: magic 0xE9, chip_id 13 (esp32c6),
  `append_digest == 1`, length ≤ slot. After writing: read-back SHA-256 vs the
  trailing 32 bytes, only then `activate_next_partition()` + state `New`.

## Incremental plan (~500–700 LoC total)

1. **Repartition + slot-aware boot logging** (~1 h, reversible, no OTA code):
   partitions.csv, espflash.toml, `--erase-parts otadata`, esp-storage; log
   partition table, `booted_partition()`, ota state; export as metrics.
2. **Measure radio impact** (~1 h): debug endpoint erasing/writing the inactive
   slot with configurable yields, watch BLE/Wi-Fi. Gate everything on this.
3. **`POST /update`** (~1 day): streaming handler, token, chunked writes with
   yield + WDT feed, SHA read-back, activate + reset. Manual
   `POST /update/revert` escape hatch (works today per the INVALID finding).
4. **Self-test + auto-revert** (~half day): the invert-the-default pattern
   above; export `jura_ota_state` for alerting.
   *(Steps 3 and 4 are implemented — see "What steps 3–4 actually found" below.)*
5. *(Optional)* custom bootloader with `ROLLBACK_ENABLE=y` — must also set
   `CONFIG_ESPTOOLPY_FLASHSIZE_64MB=y` (esp-hal uses 64 KiB MMU pages; mismatch
   → `MMU page size mismatch` boot failure). Only worth it if the device
   becomes physically hard to reach.

## What steps 3–4 actually found

Implemented in `firmware/src/ota.rs` (engine + fail-safe), `http/update.rs` (routes)
and `ota.sh` (build → image → push). Everything above held up; these are the
corrections, all verified against the esp-bootloader-esp-idf sources (0.5.0, rechecked on 0.6.0) rather than paraphrased.

- **`OtaUpdater` is not usable for activation, and not only because of
  `current_app_partition`.** `next_ota_part()` derives the target from the
  *selected* slot and then guards "don't pick the booted one" — but on the
  blank otadata a `cargo run` leaves behind, the selected slot is `Factory`,
  whose `ota_app_number()` is `0u8 - 0x10`. That underflows (a panic in a debug
  build, 240 in release) and the guard lands back on the **booted** slot. The
  implementation picks the target from `booted_partition().other()` and calls
  `Ota::set_current_app_partition` itself.
- **`set_current_app_partition(Ota1)` from a blank otadata writes sequence 0.**
  Its increment is `((app_number + 1) + count) % count`, i.e. `(1+1+2) % 2 == 0`
  for two slots, so `new_seq` becomes `inc` = 0 — and sequence 0 makes both the
  crate's own reader and ESP-IDF's bootloader evaluate `(0 - 1) % 2` on
  unsigned. Fix: select `Ota0` first (sequence 1), then the real target
  (sequence 2). Both steps are well defined in both implementations.
- **`Ota` works on a `FlashRegion` that borrows the `&mut FlashStorage`
  itself** (the *synchronous* flash), and `embassy-embedded-hal`'s
  `BlockingAsync`/`YieldingAsync` do not expose what they wrap — so a
  `MutexGuard` over the storage singleton could not reach it.
  `storage::Flash` is now a ~40-line hand-rolled equivalent of those two
  adapters (identical yields) that keeps the sync handle reachable inside the
  module. The alternative was hand-rolling otadata's 32-byte entry format and
  its CRC, which is not a trade worth making for 40 lines.
- **`initiate_response` is worse than described**: returning `Err` from the
  handler does not avoid the drain either, because `edge-http` then calls
  `complete_err`, which drains the body on its way to a 500. The only way out
  is `Connection::unbind()` — release the raw socket, write the status line and
  body by hand, return `Ok`. `http::refuse` does exactly that, and the
  connection is closed afterwards because `needs_close()` is true for anything
  unbound.
- **`espflash save-image -s 8mb`** (lowercase, unlike `espflash.toml`'s `8MB`)
  works from the repo root and reports the real partition size from
  `espflash.toml` + `partitions.csv` (`App/part. size: 1,188,384/2,097,152`).
  `--merge` is *not* wanted (that is a whole-flash image) and `--partition-table`
  is irrelevant without it. The output was verified to be exactly what the
  device's pre-checks expect: magic `0xE9`, `chip_id` 13, `hash_appended` 1,
  length a multiple of 4, and `sha256(image[..len-32]) == image[len-32..]`.
- **The self-test excludes BLE**, deliberately — see docs/archive/STATS.md's
  "machine-out-of-range is a first-class state". Criteria: link up + DHCPv4
  lease + HTTP listening, within 300 s **of boot** (`SELF_TEST_WINDOW`).
