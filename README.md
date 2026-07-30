# coffee

Tracking coffee consumption at the co-working space, by talking BLE to the
Jura X300's "TT214H BlueFrog" dongle from an ESP32-C6 and pushing the brew
counters over WiFi. Protocol details and firmware-path research: [RESEARCH.md](RESEARCH.md).

## Layout

- **`jura-protocol/`** — pure-`core` `#![no_std]` crate: obfuscation codec,
  advertisement/About parsing, statistics framing and parsing. No ESP
  dependencies, host-testable: `cd jura-protocol && cargo test`.
- **`firmware/`** — ESP32-C6 firmware (esp-hal 1.1 no_std + embassy +
  esp-radio + trouble-host, defmt logging). Generated with esp-generate 1.3.0
  (`unstable-hal alloc embassy wifi ble-trouble defmt esp-backtrace`).
- *(later)* server-side ingest + website display.

## Firmware

```sh
cd firmware
cargo build                                  # riscv target set by .cargo/config.toml
WIFI_SSID=... WIFI_PASSWORD=... cargo run    # flash + defmt monitor via espflash
```

The devkit (ESP32-C6-WROOM-1, 8 MB flash) enumerates as
`/dev/cu.usbmodem2101` (USB-Serial-JTAG). `cargo run` uses
`espflash flash --monitor --log-format defmt`; tooling lives in
`~/.local/bin` (espflash 4.5.0, esp-generate 1.3.0).

## Current milestone

1. **BLE**: scan for the BlueFrog, connect, read About, run the statistics
   handshake, log per-product lifetime counters via defmt.
   ✅ **working on hardware** (2026-07-30: read real counters off the machine)
2. **WiFi**: STA + DHCP module ready to wire (`firmware/src/net.rs`). ✅ scaffolded
3. HTTP push of counters + server ingest. ⏳
4. History + display on the co-working website. ⏳

## Prometheus

The firmware serves Prometheus text format on port 80 (`/metrics`, though any
GET path answers). Give the board a DHCP reservation, then:

```yaml
scrape_configs:
  - job_name: jura
    scrape_interval: 60s        # firmware polls the machine every 60 s anyway
    static_configs:
      - targets: ["<esp32-ip>:80"]
```

Useful queries:

- Brews per day, per drink: `increase(jura_brews_total[1d])`
- All-time counter (website "total coffees" number): `jura_brews_total`
- Maintenance ops (cleanings, filter changes, descalings, rinses):
  `jura_care_total{kind=...}` — e.g. days since last descaling:
  `time() - max_over_time(timestamp(changes(jura_care_total{kind="descaling"}[1d]) > 0)[90d:1d])`
  (or simply graph the counter and eyeball the steps)
- Counter series carry `machine` and `serial` labels (the dongle's two
  16-bit identity fields — semantics are RE folklore, neither alone is a
  guaranteed discriminator) so a machine swap starts new series instead of
  corrupting history
- Freshness/alerting: `jura_ble_last_success_age_seconds > 600`
  (BLE rounds failing — machine off, dongle unplugged, or ESP wedged)
- Scrape-side liveness: `up{job="jura"} == 0` (ESP off/WiFi down)

Counter semantics do the right thing across machine resets and missed
rounds; `increase()`/`rate()` never double-count. For multi-year history on
short-retention Prometheus, add a recording rule early, e.g.
`jura:brews:increase1d = increase(jura_brews_total[1d])`.

## Empirical findings (EF562M, 2026-07-30, ESP32-C6 + trouble-host)

- **Stats-ready marker**: decoded byte 0 of the command characteristic
  becomes `0x0E` once the data is ready (~5 s after the query; the query
  echoes back unchanged until then). protocol-bt-cpp's *code* was right,
  its README backwards.
- **ATT MTU: the dongle grants only 23.** The ~200-byte stats blob must be
  fetched with blob reads (`read_characteristic_long`); a plain read would
  truncate at 22 bytes.
- **Manufacturer data did not show up in scan reports** (name matched only),
  even with active scanning — the About characteristic is the practical key
  source on this stack.
- **Connection establishment fails transiently** (HCI 0x3E) roughly every
  other attempt; a retry loop is mandatory. Also: if the link dies during
  `GattClient::new`'s MTU exchange, that future never resolves — it needs
  its own timeout.
- Counter block 0 ("total") advanced by exactly the number of brews between
  two observations (5501 → 5503 across one Coffee + one 2-Coffee), so it
  does track brew events even though it doesn't equal the per-product sum.
- **Maintenance (mode-4) response layout pinned** (was undocumented): six
  2-byte big-endian values in order cleaning, filter change, descaling,
  cappuccino rinse, coffee rinse, cappuccino clean; no total block (the
  app's "total" is the sum); zeroes are real counts.
- **Do not put the key in the stats query's last byte.** protocol-bt-cpp
  overrides both first and last byte with the key for long commands, but
  bytes 3-4 of the stats query are the product-selection mask — sending
  `.. FF 2A` instead of `.. FF FF` made the machine return 0 for products
  0x30/0x3F. Key in byte 0 only (as `jura.py` does) returns everything.
