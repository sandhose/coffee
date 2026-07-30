# Jura X300 BLE coffee counter — research notes (2026-07-30)

Goal: ESP32-C6-WROOM-1 devboard connects to the Jura's "TT214H BlueFrog" BLE
dongle, polls the per-product brew counters, pushes them over WiFi to a server.
Later: history + display on the coworking-space website.

Sources: `~/Documents/jura.py` (working exploration script),
[Jutta-Proto/protocol-bt-cpp](https://github.com/Jutta-Proto/protocol-bt-cpp)
(canonical C++ reference), [AlexxIT/Jura](https://github.com/AlexxIT/Jura)
(Home Assistant integration, independently re-derived, ships the JURA app's
machine XML files in `custom_components/jura/core/resources.zip`).

## The machine

`jura.py` output: key `0x2a`, article **15154**, CM version `EF562M V01.09`.
Article 15154 maps to machine family **EF562 = Jura X6** in the JURA app's
`JOE_MACHINES.TXT` (the X300 is sold under different names/regions; firmware
identifies as the EF562 family). Product list from `documents/xml/EF562/1.0.xml`:

| Code | Drink                        | Count on 2026-07-30 |
|------|------------------------------|---------------------|
| 0x01 | Ristretto                    | 4037  |
| 0x02 | Espresso                     | 10798 |
| 0x03 | Coffee                       | 20970 |
| 0x0C | Pot                          | 46    |
| 0x0D | Hotwater Portion             | 2059  |
| 0x11 | 2 Ristretti                  | 2881  |
| 0x12 | 2 Espressi                   | 17122 |
| 0x13 | 2 Coffee                     | 4780  |
| 0x2D | Hotwater Portion (Green tea) | 1637  |
| 0x2F | 1 coffee special             | 5473  |
| 0x30 | Espresso Doppio              | 994   |
| 0x3F | 2 coffee special             | 240   |

Exact match: every code the XML defines is every slot that isn't `0xFFFF` in
the scan output. Slots reading 65535 (`0xFFFF`) are *unset*, not real counters
(the `jura.py` filter `count < 0xFFFF00` fails to exclude them — 3-byte read
of an unset 16-bit slot). Note "lifetime cups" block 0 read 5501, which is
inconsistent with the per-product sums — semantics of block 0 unverified.

## Protocol essentials (verified against both reference implementations)

- **Discovery**: advertises as `TT214H BlueFrog`. Manufacturer data
  (company ID `0x00AB` = 171) contains, *without connecting*:
  byte 0 = **the codec key**, bytes 4–5 = article number (LE),
  6–7 machine number, 8–9 serial, 10–11 production date
  (`year = ((v & 0xFE00) >> 9) + 1990`). No live stats in the advertisement.
  The key is also byte 0 of the (unencoded) About characteristic `5a401531`.
- **Codec**: involutive per-nibble shuffle keyed by one byte
  (`jura.py: enc_dec_bytes`, verified identical to both references).
  Outgoing: set `data[0] = key` before encoding; for *long* commands
  (5-byte stats cmd, 9/18-byte start-product) also set the *last* byte to
  the key. Incoming: after decode, `data[0] == key` or the read is garbage.
  About characteristic is the one thing not encoded.
- **Connection lifecycle**: dongle drops the connection after **~20 s**
  unless you write the heartbeat — encoded `00 7F 80` to P-Mode `5a401529`
  every ≤9 s (AlexxIT: "10 is too late, 9 is ok"). Graceful goodbye:
  `00 7F 81` to P-Mode before disconnecting. Single BLE central at a time —
  while connected, the JURA phone app can't connect.
- **Stats handshake**:
  1. Write encoded 5-byte cmd to `5a401533`: `00 00 01 FF FF` = lifetime
     per-product counters, all products. (`00 00 04 01 00` = maintenance
     counters, `00 00 08 01 00` = maintenance wear %.)
  2. Poll: re-read `5a401533` until ready. ⚠️ The three sources contradict
     each other on the ready check (README: byte0 ≠ 0x0E; C++ code:
     byte0 == 0x0E; AlexxIT: *raw* byte1 ≠ 0xE1). Robust approach: wait
     ≥1.2 s, poll every ~0.5–0.8 s with a ~15 s timeout until the value
     changes, verify empirically on our machine.
  3. Read `5a401534`: flat blob of **3-byte big-endian** counters
     (everything else in the protocol is LE). Index = product code,
     block 0 = total. `0xFFFF` = unset slot → treat as absent.
- **Daily counters**: the machine XML defines a separate daily-counter bank
  (`@TR:42`, resettable) but no public source has the BLE selector for it —
  the `00 00 10 FF FF` guess in `jura.py` is unverified. Irrelevant for us:
  poll lifetime counters periodically and diff server-side.
- **Notifications**: nobody has observed notify/indicate working; the
  protocol is poll-only as far as public RE goes.
- Unexplored: `5a401536`/`5a401537` (unknown), `5a401538` "P-Mode read".

## Architecture insight that de-risks everything

The duty cycle can be tiny: **connect → about/key check → stats handshake →
disconnect** is < 10 s of BLE activity per poll, then push over WiFi and
sleep for minutes. Consequences:

- No long-lived heartbeat session needed (heartbeat only matters while the
  ~5 s handshake runs; play safe and send one on connect).
- The JURA app stays usable between polls (single-central constraint).
- WiFi/BLE **coexistence pressure is minimal** — BLE and WiFi traffic can
  even be time-sliced sequentially, never truly concurrent.
- Counter diffs are computed server-side, so a missed poll loses resolution,
  not data. Firmware can be dumb and stateless.

## Path A — ESPHome (ESP-IDF, C6)

- C6 is supported (ESP-IDF framework only, Arduino unsupported on C6);
  historically lagged classic ESP32/S3 in polish, fine by mid-2026.
- Stock YAML `ble_client` has **no generic write-then-delayed-read action**;
  reads only exist via sensor polling / notify. The Jura handshake therefore
  needs a small **external component** (C++ subclass of `BLEClientNode`,
  which exposes `write` + `read_characteristic()` + `set_timeout()` —
  roughly 150–300 lines). Skeletons: myhomeiot/esphome-components,
  dvb6666/esphome-components.
- Codec + parsing trivial in C++. Push via `http_request.post` (JSON lambda)
  or `mqtt`. OTA, WiFi provisioning, logging, HA integration all free.
- Prior art: **nobody has done Jura-over-BLE in ESPHome** (existing ESPHome
  Jura components are UART/service-port for older machines;
  AlexxIT/Jura uses HA's Bluetooth stack, optionally through an ESPHome
  BLE *proxy*, with the logic in Python on the HA host).

## Path B — Rust no_std (esp-hal)

Stack as of mid-2026: **esp-hal 1.1.x** (1.0 stable since 2025-10) +
**esp-radio** (renamed from esp-wifi; BLE + coex features still `unstable`)
+ **esp-rtos** (new, now required to init the radio) + embassy +
**trouble-host 0.7** (BLE host; central + GATT client:
`characteristic_by_uuid`, `read_characteristic`, `write_characteristic`,
`subscribe` — covers the whole handshake) + embassy-net + **reqwless**
(HTTP; TLS via esp-mbedtls — embedded-tls is TLS1.3-only, no cert
verification in no_std) or **rust-mqtt**.

- bleps is peripheral-only/toy — TrouBLE is the way.
- **No public example combines WiFi + BLE central on any ESP32 in no_std.**
  Known-good halves: esp-hal `examples/wifi/embassy_coex` (WiFi + BLE
  *peripheral* concurrently on C6) and trouble `examples/esp32`
  (`ble_bas_central.rs`, no WiFi). Assembly required; C6 coex had bugs
  through 2025, actively fixed since.
- trouble-host open issues to watch: GattClient MTU-negotiation hang (#619),
  central connection-drop handling (#609).
- Batteries missing vs ESPHome: OTA (esp-hal-ota untested on C6), NVS
  (sequential-storage + esp-storage), provisioning, cert management.
  Watchdog + panic backtraces are fine.

## Path C — Rust std (esp-idf-svc) — the middle ground

esp-idf-hal/esp-idf-svc + **esp32-nimble** (BLE central works) +
`EspHttpConnection`/`EspMqttClient` (mature mbedTLS/esp-mqtt underneath) +
IDF's OTA/NVS for free. Rust ergonomics on proven C stacks. C6 friction:
pin IDF versions carefully (5.2.x/5.3.2+). Even esp-rs maintainers concede
std is the more confident choice for WiFi+BLE combos today.

## Verdict

- Want it *running this weekend*: **ESPHome** — but note the interesting
  part is still custom C++ (external component), it's not a pure-YAML job.
- Want the *fun*: **Rust no_std** is genuinely viable now and the
  short-duty-cycle design sidesteps the scariest unknown (sustained coex).
  Would likely be the first public WiFi+BLE-central esp-hal project.
- Hedge: **Rust std** keeps the language fun with boring-reliable radio
  stacks underneath.

Either way, step 1 is identical and firmware-independent: port the codec +
handshake (already proven in `jura.py`), decide the push format
(HTTP POST of raw counters + timestamp), stand up the ingest endpoint.

## Appendix: Tailscale-on-the-ESP32 feasibility (researched 2026-07-30)

Question: could the C6 join the tailnet directly, à la tsnet?

**tailscale-rs** (github.com/tailscale/tailscale-rs): official Tailscale
project (Apr 2026, BSD-3), a Rust tsnet-preview. Gated behind
`TS_RS_EXPERIMENT=this_is_unstable_software`. Full protocol suite: ts2021
Noise control client, netmap, own sans-io WireGuard (`ts_tunnel`, RustCrypto
based — no boringtun/ring), DERP client, smoltcp userspace netstack.
State: **DERP-relay-only data plane** (disco/NAT traversal incomplete),
no MagicDNS. no_std status: wire-format crates + netstack are deliberately
no_std-first (`std` optional), but `flume` (in netstack_core) breaks true
no_std today; `ts_control`/`ts_derp`/`ts_runtime` are tokio+reqwest-bound.
Zero embedded mentions in repo/issues.

Crypto on C6 @160 MHz (software only — the C6's AES/SHA/P-256 accelerators
don't help ChaCha20/BLAKE2s/X25519): X25519 ~21 ms/op → ~40-60 ms handshake;
ChaCha20-Poly1305 ~2 MB/s. Totally fine for metrics traffic.

Prior art: **MicroLink** (CamM2325/microlink, C/ESP-IDF) is a real Tailscale
client for ESP32 — ts2021 + WG + DERP + disco + STUN in **~100 KB SRAM** —
plus an ESPHome wrapper (Csontikka/esphome-tailscale). Proves the concept
fits this chip class. No Rust equivalent exists.
no_std WireGuard crates: wireguard-sans-io (ideal shape, 5 weeks old,
unaudited hand-rolled crypto), rustyguard (needs alloc), boringtun PR#448
(unmerged, buggy). Or port tailscale-rs's own `ts_tunnel` (sans-io, official).

Ladder of options:
1. **Subnet router** (zero firmware work): any tailnet node in the space
   advertises the coworking LAN; Prometheus scrapes the ESP over the tailnet
   today. Tailscale's own documented IoT pattern.
2. **Plain WireGuard to one tailnet peer** (companion pattern,
   esp32-tailbridge style): bounded few-weeks project; vendor a sans-io WG
   crate over embassy-net UDP. No control protocol on the device.
3. **Real tailnet node in no_std Rust**: port tailscale-rs guts to embassy —
   reuse the no_std crates (keys, control_serde, packet, tunnel-after-port,
   netstack minus flume), rewrite control/DERP I/O on embassy-net +
   esp-mbedtls. DERP-only upstream actually *simplifies* this (no NAT
   traversal; one TLS connection to a relay). Months-scale, would be a
   first anywhere. Upstream is a fast-moving experiment — expect churn.
