> **Archived.** Kept as the protocol's research record. The **protocol**
> sections (UUIDs, codec, handshake, alert bits, timings) remain verified
> ground truth and are cited from code comments. The **architecture**
> sections ("no long-lived session", "dumb stateless firmware", key-in-last-
> byte) were superseded by the shipped design — persistent session,
> heartbeats, on-flash history — see the code and README.md.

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
     byte0 == 0x0E; AlexxIT: *raw* byte1 ≠ 0xE1). Verified on the EF562M
     (2026-07-30): decoded byte0 == **0x0E** is "last command completed" —
     the C++ code is right, its README backwards.
     ⚠️⚠️ **0x0E is sticky** (found 2026-08-06): writing a new command does
     *not* clear it, so the marker still describes the **previous** command
     until the dongle picks the new one up (~5 s). Polling "until byte0 ==
     0x0E" therefore returns instantly with the previous query's answer still
     in `5a401534` — a one-command-lag pipeline. It cost us a week of
     `jura_brews_total` garbage: the maintenance blob parsed as product
     counters (1638429 ristretti = `19 00 1d` of the cleaning /
     filter-change fields). Wait for the dongle to *leave* the completed
     state before accepting an 0x0E, and validate the answer's **shape**
     (see 3) before believing it. Whether a completion response
     echoes the query's mode selector somewhere (which would give an exact,
     race-free ready check) is **unknown** — the firmware logs the candidate
     byte at `debug` for whoever captures it next.
     ⚠️ The "wait for a non-0x0E poll first" ack is **not** reliable: in the
     2026-08-06 capture the lifetime query saw it (`taken up after 1 poll`,
     complete after 10) but the maintenance query that followed never did —
     `[care] completion marker 0x0E after 7 poll(s) (ack seen: false)`, the
     sticky marker from the lifetime query outliving all six ack attempts.
     The "accept an 0x0E after `STATS_ACK_ATTEMPTS` anyway" fallback is
     therefore load-bearing, and the shape check in 3 is the real guard.
  3. Read `5a401534`. ⚠️ **It is a fixed 200-byte buffer for *both* modes**
     (EF562M, capture 2026-08-06) — the length does *not* tell the responses
     apart, only the content does. Older/shorter reads (exactly 192 / 14
     bytes) have also been seen, so both shapes must be accepted.
     - **Mode 1 (lifetime)**: the first **192 bytes** are 0x40 blocks of
       **3-byte big-endian** counters (everything else in the protocol is LE).
       Index = product code, block 0 = total. An unset slot reads `00 ff ff`
       (= 0x00FFFF = 65535, *not* `ff ff ff`) → treat as absent. The last real
       block in the capture is 0x3F `00 00 f0` = 240 "2 coffee special"; the
       8 bytes past 192 were all zero (they are not a whole block anyway —
       200 % 3 = 2 — so a parser must slice to 192 rather than chunk the lot).
     - **Mode 4 (maintenance)**: the first **12 bytes** are six 2-byte
       big-endian values, and **everything from byte 12 to 199 is 0x00**.
     That zero padding is the discriminator: maintenance ⇔ all-zero past
     byte 12; lifetime ⇔ ≥192 bytes and not that. Only an all-zero,
     never-used machine is ambiguous, and then both readings are zeroes.
- **Daily counters**: the machine XML defines a separate daily-counter bank
  (`@TR:42`, resettable) but no public source has the BLE selector for it —
  the `00 00 10 FF FF` guess in `jura.py` is unverified. Irrelevant for us:
  poll lifetime counters periodically and diff server-side.
- **Notifications**: nobody has observed notify/indicate working; the
  protocol is poll-only as far as public RE goes.
- Unexplored: `5a401536`/`5a401537` (unknown), `5a401538` "P-Mode read".

## Machine status / alerts (researched 2026-07-30, characteristic `5a401524`)

The Machine Status characteristic is a plain encoded read (no command handshake
needed, unlike stats): decode with the key, byte 0 echoes the key, bytes 1+ are
an alert **bitfield, MSB-first within each byte** — alert bit `i` lives at
byte `(i >> 3) + 1`, bit `7 - (i & 7)`. Both references (Jutta-Proto
`parse_machine_status`, AlexxIT `Device.read_alerts`) use identical logic, and
AlexxIT's test vectors confirm it (e.g. decoded byte1 `0x88` = bits 0+4 =
"insert tray" + "insert coffee bin"). ⚠️ `jura.py: decode_status` iterates
byte 1 **LSB-first** — its two labels are misassigned; fix before trusting.

Bit → meaning is defined per machine in the JURA app XML (`<ALERTS>` in
`documents/xml/EF562/1.0.xml`, from AlexxIT's `resources.zip`). Full EF562
table (48 bits; `Type=block` = machine refuses to brew, `info` = advisory):

| Bit | Name | Type | | Bit | Name | Type |
|-----|------|------|-|-----|------|------|
| 0 | insert tray | block | | 24 | remove water tank | — |
| 1 | fill water | block | | 25 | press rinse | — |
| 2 | empty grounds | block | | 26 | goodbye (shutdown) | — |
| 3 | empty tray | block | | 27 | periphery alert | info |
| 4 | insert coffee bin | block | | 28 | powder product | info |
| 5 | outlet missing | block | | 29 | program-mode status | block |
| 6 | rear cover missing | block | | 30 | error status | block |
| 7 | milk alert (empty) | — | | 31 | enjoy product | — |
| 8 | fill system | block | | 32 | filter alert (change) | info |
| 9 | system filling | — | | 33 | decalc alert (descale) | info |
| 10 | no beans | info | | 34 | cleaning alert | info |
| 11 | welcome | — | | 35 | cappu rinse alert | info |
| 12 | heating up | — | | 36 | energy save | — |
| 13 | coffee ready | — | | 37 | active RF filter | — |
| 14 | no milk (milk sensor) | info | | 38 | RemoteScreen | — |
| 15 | error milk (sensor) | info | | 39 | LockedKeys | — |
| 16 | no signal (sensor) | info | | 40 | close tab (hot-water tap) | block |
| 17 | please wait | block | | 41 | cappu clean alert | info |
| 18 | coffee rinsing | — | | 42 | Info: cappu clean | — |
| 19 | ventilation closed | — | | 43 | Info: coffee clean | — |
| 20 | close powder cover | block | | 44 | Info: decalc | — |
| 21 | fill powder | block | | 45 | Info: filter used up | — |
| 22 | system emptying | — | | 46 | steam ready | — |
| 23 | not enough powder | info | | 47 | SwitchOff delay active | block |

The interesting ones for us: **1 fill water, 10 no beans, 2 empty grounds,
3 empty tray, 0/4 tray/bin missing, 33 descale, 34 clean, 32 filter** — plus
12/13/18/46 give a coarse "machine is doing something" signal. AlexxIT polls
this every 60 s alongside stats and exposes ~8 of these as HA binary sensors;
"machine off / unreachable" is just a failed connect (state goes stale, not
cleared — remember to handle that distinctly in metrics).

**Verified live on our EF562M (2026-07-30**, probe: `~/Documents/probe_status.py`):
pulling the cup tray sets bits 0+4 (`insert_tray` + `insert_coffee_bin` — the
grounds bin rides in the tray), the water reservoir sets bit 1, all clear on
reinsert. Bit 13 "coffee ready" = *showing the ready screen*, not just
post-brew. Two caveats:

- ⚠️ **The dongle serves a stale status snapshot for the first ~5-10 s of a
  BLE connection** (observed: all-zeros at t+0 s with three alerts physically
  active, truth appeared at t+7 s with no physical change). A one-shot
  read-right-after-connect is worthless; hold the connection and poll — which
  is why Jutta-Proto's heartbeat thread reads status every 1 s. Presumably the
  machine pushes updates to the dongle only while a session is up.
- The EF562M answers 20 bytes (the XML defines bits 0-47 only). Bit 149 is
  always set; bit 150 turned on alongside real alerts and stayed latched after
  they cleared. AlexxIT hardcodes bits 148-151 as to-be-ignored noise.
  `status'` (5a401532) / `status''` (5a401535) read all-zero throughout,
  including with alerts active; progress (5a401527) idles at byte15=0x01.

Also in the XML but **not** readable via any publicly-RE'd path: a
`<PROGRESS_STATE_INTAKE>` single-byte state enum (~70 states: Startup,
Heating Up, Rinse process, Decalcify/Cleaning/Filter sequences step-by-step,
Coffee Ready…). Likely lives behind the Product Progress characteristic
`5a401527` — Jutta-Proto decodes but discards its payload, AlexxIT never reads
it. Would need empirical poking; the alert bitfield covers most needs anyway.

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
