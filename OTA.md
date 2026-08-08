# OTA feasibility notes (ESP32-C6, esp-hal 1.1.1)

Research notes on adding over-the-air updates, verified against pinned crate
sources (esp-bootloader-esp-idf 0.5.0, esp-storage 0.9.0, edge-http 0.8.0,
espflash 4.5.0, ESP-IDF v5.5 bootloader). Not implemented yet.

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
   ~120 s → `set_current_ota_state(Valid)`; timeout → `software_reset()`
   (otadata already says Invalid → boots the old slot).

Any crash/hang/WDT reset after step 1 lands back on the previous slot.
Residual brick window: a SHA-valid image that hangs before step 1 — a few
hundred µs of init code. USB recovery always possible.

**API caveat (verified):** `Ota::current_app_partition()` picks by max
sequence and ignores `ota_state` — after a revert it reports the *bad* slot.
Use `PartitionTable::booted_partition()` (MMU-register based) for identity.

## Crates

- `esp-storage = { version = "0.9.0", features = ["defmt", "esp32c6"] }` —
  matches esp-hal 1.1.1, **zero new transitive deps** (esp-sync 0.2.1 and
  esp-rom-sys 0.1.4 already in the lock). `FlashStorage::new(peripherals.FLASH)`.
- `esp-bootloader-esp-idf` 0.5.0 is already a dependency; its `OtaUpdater`
  provides `next_partition()`, `activate_next_partition()`,
  `set_current_ota_state()`. It's generic over `embedded_storage` — no
  hard dep on esp-storage. It has **no image-verify helper** in 0.5.0; roll
  your own read-back SHA-256 via the C6's `esp_hal::sha` peripheral (~1 s).

## Partition table (8 MB flash, release image is 0.93 MiB)

```csv
# Name,   Type, SubType, Offset,   Size,     Flags
nvs,      data, nvs,     0x9000,   0x4000,
otadata,  data, ota,     0xd000,   0x2000,
phy_init, data, phy,     0xf000,   0x1000,
ota_0,    app,  ota_0,   0x10000,  0x200000,
ota_1,    app,  ota_1,   0x210000, 0x200000,
```

- Table at 0x8000 (default offset esp-bootloader-esp-idf compiles in — don't move).
- otadata must be exactly 0x2000 (`Ota::new` rejects otherwise).
- No `factory` slot; espflash then targets the first app partition → USB
  flashes land in ota_0. ~3.9 MB spare for a future storage partition.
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
cargo build --release -p firmware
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

## HTTP upload path (edge-http 0.8.0)

- `Connection` implements `embedded_io_async::Read` for the request body
  (Content-Length and chunked both handled) — streaming into the 4 KiB staging
  buffer works with the existing handler structure.
- Gotcha: `initiate_response()` drains the remaining request body through a
  64-byte buffer before sending the status — an early 401/413 on a 1 MB upload
  still reads the whole megabyte. Reject before body, or return `Err` to just
  close the socket.
- RX_BUF_LEN=1024 caps transfer at ~330 KB/s on LAN → ~3 s, negligible vs flash.
- **Auth is mandatory**: the server binds 0.0.0.0:80 on the co-working LAN
  (tailnet reaches it via subnet router — see TAILNET.md), so `/update` is
  LAN-exposed. Compiled-in bearer token via `option_env!("OTA_TOKEN")`
  (constant-time compare); refuse to register the route if unset.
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
5. *(Optional)* custom bootloader with `ROLLBACK_ENABLE=y` — must also set
   `CONFIG_ESPTOOLPY_FLASHSIZE_64MB=y` (esp-hal uses 64 KiB MMU pages; mismatch
   → `MMU page size mismatch` boot failure). Only worth it if the device
   becomes physically hard to reach.
