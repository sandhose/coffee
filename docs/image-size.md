# Firmware image size

The OTA image has to fit a 2,097,152 B slot, and the slots can only grow with a USB reflash ([`partitions.csv`](../partitions.csv)). CI fails above 2,000,000 B, a limit set in [`scripts/budgets.sh`](../scripts/budgets.sh), which runs the same check locally.

Measured on 2026-12-24 with Rust 1.100.0 and espflash 4.5.0, default features. A few tens of bytes vary with the build id.

| Step | OTA image | Change | `.stack` |
|---|---|---|---|
| Before | 2,049,904 B | | 54,768 B |
| Linker relaxation | 1,938,224 B | -111,680 | 54,936 B |
| ASCII cuts of the three largest fonts | 1,924,672 B | -13,552 | 54,936 B |
| Short paths in panic locations | 1,908,864 B | -15,808 | 54,928 B |
| **Total** | | **-141,040** | +160 B |

That leaves 188,288 B in the slot. The stack floor is 49,152 B. With `--features sim` the image is 1,912,096 B, with `--features crypto-selftest` 1,928,288 B.

## Where the bytes go

| Section | Bytes | Contents |
|---|---|---|
| `.text` and the blobs' `.adv_fast_execute_code_iram1.*` | 1,542,816 | code run from flash |
| `.rodata`, `.rodata.wifi`, app descriptor | about 258,700 | constants |
| `.trap`, `.rwtext`, `.rwtext.wifi` | 82,844 | code copied to RAM, nearly all Wi-Fi blob |
| `.data`, `.data.wifi` | 24,348 | initialised RAM |

The gap the linker leaves between `.rodata` and `.text` costs nothing: espflash fills it with the RAM segments. defmt's format strings live in `.defmt`, which is not loaded; only the logging calls themselves are in the image.

### Espressif's closed libraries: about 655 KB

From the linker map. None of it can be recompiled, and the linker already drops unreferenced functions.

| Library | Bytes |
|---|---|
| `ble_app` (BLE controller) | 226,642 |
| `net80211` (Wi-Fi MAC management) | 216,730 |
| `pp` (Wi-Fi packet processing) | 113,779 |
| `wpa_supplicant` | 50,484 |
| `phy` | 29,825 |
| `coexist`, `btbb`, `printf`, others | 17,822 |

### Rust: about 1.2 MB

From symbol sizes in the final ELF. LTO inlines across crates, so a crate's row is what kept its name; generic code counts for the first crate named in the symbol.

| Consumer | Bytes | Notes |
|---|---|---|
| `firmware` | 244,718 | the task state machines, with much of their callees inlined |
| TLS: `rustls`, `webpki`, `p384`, `p256`, `primeorder`, `der`, `ghash`, ... | about 215,000 | `rustls` 94,278; `p384` 68,392; `webpki` 23,396; `p256` 11,040 |
| `smoltcp`, `embassy_net` | 75,516 | both IP families |
| `coffee_screens` | 54,964 | layouts and sprites |
| ICU4X and `coffee_l10n` | about 45,000 | en-GB dates, ages and numbers |
| `trouble_host` | 37,432 | BLE host |
| `esp_hal` | 33,080 | |
| Panic `Location` structs | 33,040 | 2,065 of them, plus their source paths |
| `sequential_storage` | 26,408 | |
| Fonts | 23,223 | six u8g2 faces |
| `edge_http`, `edge_mdns`, `domain`, `httparse`, `edge_dhcp` | about 35,000 | |
| Functions outlined by LLVM | 22,722 | already deduplicated code |
| `core::fmt` | 11,096 | |
| Metrics `HELP`/`TYPE` text | 8,667 | |
| Pinned roots | 5,061 | six certificates |
| Setup and status HTML | 1,535 | |

`demo.rs` stays in the default build because holding the BOOT button plays it. `sim.rs` and the crypto self-test are behind features already.

## What the implemented steps rely on

**Linker relaxation.** `-C target-feature=+relax` in [`firmware/.cargo/config.toml`](../firmware/.cargo/config.toml) marks the code so that the linker can turn an 8-byte `auipc`+`jalr` call into a 4-byte `jal` when the callee is within 1 MiB. rustc calls the feature unstable, prints a warning per crate and announces a future hard error. When bumping the toolchain, rerun the size check: losing the flag costs about 110 KB.

**ASCII font cuts.** The title and metric faces have no glyph above `~`. A character outside ASCII drawn in one of them is skipped. The subtitle, label and caption faces keep Latin-1.

**Short paths.** [`scripts/rustc-remap.sh`](../scripts/rustc-remap.sh) is the firmware's rustc wrapper. A `RUSTC_WRAPPER` in the environment replaces it, and the image is then larger. Cargo does not rebuild objects when only the wrapper changes. `scripts/logs.sh` resolves a backtrace to a dependency as `/esp-hal-1.2.3/src/lib.rs`, and to this repository by its full path.

## Options left

Savings are measured on top of the steps above unless marked as an estimate. Ranked by bytes for the risk and effort involved.

| # | Option | Saves | Risk | Effort |
|---|---|---|---|---|
| 1 | `-Zlocation-detail=none` | 60,976 B | Panics print no file or line; the backtrace addresses remain. Needs `RUSTC_BOOTSTRAP=1` on the stable toolchain | Low |
| 2 | Build `core` and `alloc` from source at `opt-level = "z"` | 18,288 B | Needs `RUSTC_BOOTSTRAP=1` and `-Zbuild-std=core,alloc` | Low |
| 3 | 1 and 2 with `-Zfmt-debug=none` | 124,320 B in all | As above, and every `{:?}` in a log or panic prints nothing | Low |
| 4 | `-C llvm-args=-inline-threshold=15` | 11,312 B | Applies to the elliptic-curve code too, so compare `jura_push_tls_handshake_ms` (112 ms) after an OTA | Low |
| 5 | Drop `force-frame-pointers` | 48,992 B | Panics lose their backtrace | Low |
| 6 | Hand-written en-GB formatting in place of ICU4X | about 40 KB, estimate | The wording on the panel could change; `coffee-l10n`'s tests pin much of it | Medium |
| 7 | One generic Montgomery implementation for P-384 | about 45 KB, estimate | New cryptographic code on the certificate path, and slower | High |
| 8 | `-C link-arg=--icf=all` | 3,488 B | Merged functions share an address, which breaks code that compares function pointers | Low |
| 9 | `opt-level = "z"` for the P-256 crates | 1,936 B | Slower handshake | Low |

Tried without effect: `--icf=safe` and `-O2` at link time (32 B or less), `--relax-gp` (832 B) and a second machine-outliner pass (576 B). An inline threshold of 0 makes the image larger. LLVM's `save-restore` feature needs prologue routines that `compiler_builtins` does not provide.

## Measuring again

- Image: `scripts/budgets.sh`.
- Symbols: `llvm-nm --size-sort --print-size -C <elf>`. The LLVM tools are in `$(rustc --print sysroot)/lib/rustlib/<host>/bin` once `rustup component add llvm-tools` has run.
- Closed libraries: `cargo rustc --release --bin firmware -- -C link-arg=-Map=<file>` from `firmware/`.
- When comparing flags, give each set its own empty `CARGO_TARGET_DIR`.
