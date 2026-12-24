# coffee

> [!WARNING]
> This project is vibecoded. Essentially all of its code, documentation and
> commit messages were written by AI coding agents (Claude Code) under the
> owner's direction. It is a personal hobby project, it has not been reviewed
> line by line by a human, and it comes with no guarantees of any kind. Read
> and test anything you take from it before relying on it.

Tracking coffee consumption at the co-working space, by talking BLE to the
Jura X300's "TT214H BlueFrog" dongle from an ESP32-C6 and pushing the brew
counters over WiFi. Protocol details and firmware-path research:
[docs/archive/RESEARCH.md](docs/archive/RESEARCH.md), and what each field means in
[docs/protocol-map.md](docs/protocol-map.md).

## Layout

Thirteen workspace members:

- **`jura-protocol/`** — pure-`core` `#![no_std]` crate: obfuscation codec,
  advertisement/About parsing, statistics framing and parsing, and a decoder
  for the live brew-progress characteristic (`progress.rs`). No ESP
  dependencies, host-testable: `cd jura-protocol && cargo test`.
- **`coffee-core/`** — pure-`core` `#![no_std]` crate: everything with an
  edge case worth a host test (`cd coffee-core && cargo test`).
  - Counting: `snapshot` (the machine's counters), `brew` and `care` (the
    trackers), `history/` (the aggregate and its boot replay), `event`,
    `record` (the flash codec), `anchors` and `layout` (dating records, the
    stats partition's rings), `time` and `clock`.
  - Delivery: `push/` (cursors, batches, signals, heartbeat,
    service percentages, HTTP and JSON),
    `status`, `log_ring` (the kept defmt frames).
  - Firmware decisions: `session` (the BLE session's schedule, alert trust and
    backoff), `config` (keys and value rules), `request` and `setup` (what the
    two HTTP servers are sent), `reader` (the NFC record), `ra`, `retained`.
  - Output: `render` (the `/metrics` body), `netinfo`, `text`, `label`.
- **`coffee-l10n/`** — `#![no_std]` + `alloc`: every date, clock, age and
  counter the panel draws, formatted by ICU4X 2.4 against baked single-locale
  (en-GB) CLDR data committed in `coffee-l10n/data/`. ~62 KiB of `.text` in
  the image, no heap allocation at runtime, and host-tested against exact
  strings (`cargo test -p coffee-l10n`). The civil-calendar and CET/CEST math
  stays in `coffee-core` — ICU4X ships no timezone transition rules.
- **`coffee-screens/`** — pure-`core` `#![no_std]` crate: the panel's screens
  themselves (`dashboard`, `status`, `nfc`, `provisioning`, `brewing`,
  `care`) and
  their view models (`view.rs`), moved out of `firmware/src/display/` once
  every module there stopped touching anything only the firmware knows. Every
  `draw` is generic over `D: DrawTarget, D::Color: ToneColor`, which is what
  lets `coffee-preview` (below) exercise the same code on a host. The display
  task's decisions are here too: which screen is up and when it is redrawn
  (`director.rs`), and which refresh each frame gets (`glass.rs`).
- **`coffee-preview/`** — host-only harness: renders every `coffee-screens`
  screen to PNG/GIF for review without hardware
  (`cargo run -p coffee-preview --bin gallery` → `target/screens/`) and
  asserts the pixels stayed sane, including a committed golden
  (`cargo test -p coffee-preview`). See DISPLAY.md, "Previewing on the host".
- **`firmware/`** — ESP32-C6 firmware (esp-hal 1.2 no_std + embassy +
  esp-radio + trouble-host, defmt logging). Generated with esp-generate 1.3.0
  (`unstable-hal alloc embassy wifi ble-trouble defmt esp-backtrace`). It
  owns the statics, tasks, I/O and log lines. An arrow below means "is used by
  the row below":

  ```text
   leaves     clock  config  storage  machine  boot  crypto  wdt  scratch  status  logs
                 ^       ^       ^        ^
   domain     brew   care   history   nfc   net   push   ota
                 ^       ^       ^        ^
   fan-out    observe  (what the machine, the BLE link and the rings report)
                 ^
   sources    ble   sim   net (status only)

   edges      display   exposition   http   provisioning   led   mdns
   wiring     bin/main.rs   bsp   restart
  ```

  Sources report to `observe`, never to a consumer, and `exposition` is the only
  module that reads every subsystem. `scripts/check-layers.py` holds the allowed
  dependencies of each module, here and in `coffee-core`, and CI runs it;
  [docs/architecture-plan.md](docs/architecture-plan.md) has the reasoning, and
  [docs/memory.md](docs/memory.md) the RAM budget.
- **`epd-ui/`** — the e-paper widget/theme toolkit the stats display is built
  from (imported from an earlier e-paper playground).
- **`drivers/epd3in7/`** — the Waveshare 3.7" e-paper panel driver.
- **`drivers/pn532-async/`**, **`drivers/nfc-cards/`** — an async PN532 NFC
  reader driver and card-format helpers, imported alongside `epd-ui`;
  `firmware/src/nfc.rs` drives the reader with them.
- **`tools/board-log/`** — host tool that decodes the board's log ring; see
  "Reading the log" below.
- **`tools/stats-dump/`** — host tool that prints the baselines and events of
  a raw dump of the `stats` partition as JSON lines. It needs the board on USB,
  not the network: `espflash read-flash 0x410000 0x200000 stats.bin`, then
  `espflash reset` (the read leaves the board halted), then
  `cargo run -p stats-dump -- stats.bin > records.jsonl`.
- **`tools/push-fixtures/`** — host tool that writes the requests the board
  sends to the backend, built by `coffee-core`'s push code, as fixtures for the
  tests of `backend/` and `dashboard/`; see "Wire fixtures" in
  [backend/README.md](backend/README.md).

## Firmware

```sh
cd firmware
cargo build                                  # riscv target set by .cargo/config.toml
OTA_TOKEN=... cargo run                      # flash + defmt monitor via espflash
```

The devkit (ESP32-C6-WROOM-1, 8 MB flash) enumerates as
`/dev/cu.usbmodem2101` (USB-Serial-JTAG). `cargo run` uses
`espflash flash --monitor --log-format defmt`; tooling lives in
`~/.local/bin` (espflash 4.5.0, esp-generate 1.3.0).

### Reading the log

```sh
OTA_TOKEN=... scripts/logs.sh                        # coffee.local
OTA_TOKEN=... HOST='[2001:db8::7]' scripts/logs.sh
OTA_TOKEN=... scripts/logs.sh --save log.bin         # keep the answer; --from reads it
```

The board keeps its last 15 KiB of `info`, `warn` and `error` lines in RTC
memory (`firmware/src/logs.rs`) and serves them, still encoded, at `GET /log`.
They survive every reset but a power-on, so after a crash the previous boot is
there too, with the panic's location and backtrace. Up to four boots are kept.
By an estimate from the size of each line, that is two to three days with the machine
off and two to four hours of a busy day with it on.

Decoding takes the ELF file of the build that logged. `ota.sh` keeps each one it
pushes in `elfs/` (35 MB apiece, gitignored: delete old ones by hand); a build
flashed over USB is found in `target/` until the next build replaces it.

The log holds the Wi-Fi network's name, IP and Bluetooth addresses, the
machine's serial number and the backend's host. No token or password is logged.
The endpoint takes the OTA token.

`debug` lines go to the serial port only, and only from the modules that
`DEFMT_LOG` names in `firmware/.cargo/config.toml`. The UIDs and contents of
cards held to the reader are logged that way, so `GET /log` never has them.

### Developing without the machine

The `sim` feature adds a task that fabricates plausible counter movements
(a scripted office day plus a random walk) through the real
`machine::publish` seam, whenever no BLE session is up — so the history
aggregates, the `/metrics` output and the e-paper display all have something
to render without the Jura in the room. It never claims a BLE connection
(`jura_ble_connected` stays 0), and it steps back the moment a real machine
answers.

```sh
cargo build --release --features sim
OTA_TOKEN=... cargo run --features sim
```

### Configuration

The hostname, the Wi-Fi credentials, the bearer token and the coffee-log
backend's URL and token (`push_url`, `push_token`; see `backend/README.md`)
live on the `nvs` flash partition at runtime, so one OTA image is generic across boards and
reconfiguring one does not mean rebuilding it — see [CONFIG.md](CONFIG.md).

**Wi-Fi credentials are not bakeable**: they come from the setup hotspot below
or from `POST /config`, never from the build. `OTA_TOKEN` (see `.envrc`) is the
one build-time value left, and only as a fallback — it gives a freshly flashed
image an authenticated `/update` before anything has been stored, and a value
stored on flash wins over it.

A board that cannot get onto a network — no credentials at all, or credentials
that have failed for five minutes — brings up a `coffee-setup` WPA2 hotspot,
shows two QR codes on the panel (one to join it, one to open the form) and
serves a bare HTML setup page on `http://10.67.31.1/`. See
[PROVISIONING.md](PROVISIONING.md).

```sh
OTA_TOKEN=... ./config.sh get
OTA_TOKEN=... ./config.sh set hostname coffee-2 wifi_ssid OtherNet wifi_password hunter2
OTA_TOKEN=... ./config.sh reboot     # stored values are read at boot, not live
```

Over-the-air updates are [OTA.md](OTA.md) and `./ota.sh`.

### Budgets and CI

`scripts/budgets.sh` builds the default-feature release firmware and prints a
table of the stack margin, `.bss`, the OTA image size, the RTC persistent
section, the RTC memory in use and the `/metrics` body headroom, exiting
non-zero when a limit (set at the top of the script) is exceeded. It needs
`espflash` 4.5.0 and `rustup component add llvm-tools`; `--no-build` measures
the existing ELF.

The `Firmware` workflow runs it on every pull request and push to `main`, puts
the table in the job summary, builds and clippies the `sim` and
`crypto-selftest` features, and runs rustdoc on the host crates. Deploys do not
wait for it.

Each run uploads `firmware.elf` and the OTA image `firmware.bin` as the artifact
`firmware-<commit sha>`. defmt logs and backtraces only decode against the exact
ELF an image was made from, so this ELF covers a board flashed from the same
artifact, not one flashed from a local build of the same commit. The CI image
has no `OTA_TOKEN` baked in: flash it only onto a board that has a token stored
(see [CONFIG.md](CONFIG.md)).

### Development notes

- Build and clippy the firmware from `firmware/` (the riscv target is in
  `firmware/.cargo/config.toml`); run host tests from the root with
  `cargo test --workspace --exclude firmware`.
- Do not add the `ector` crate: it pins older `embassy-executor` and
  `embassy-sync` than this tree, and two executor versions in one binary mean
  two incompatible `#[task]` macros.
- Tasks are spawned with `spawner.spawn(task(args).expect("..."))`, the
  embassy-executor 0.10 form.
- A dead BLE host runner cannot be restarted in place: trouble-host frees a
  connection slot only on a `DisconnectionComplete`, which a reset controller
  never sends. `ble::host_runner` calls `software_reset` after a grace period instead.
- Protocol invariants: two-phase 0x0E readiness poll, alternating
  lifetime/maintenance queries, length validation before parse, the sanity
  window in `machine::publish`, a heartbeat every ~6 s, and `wdt::stamp_ble()`
  right after the session's main `Timer::at(wake).await`.

Open items:

- Replace the 200 ms link-watcher poll in `ble::app::attempt` with
  trouble-host's `ConnectionEvent::Disconnected`: the poll also catches a
  host-requested disconnect before that event arrives, so the change shifts
  timing and needs a device test with the machine on.
- Enforce the validate-then-iterate order of `jura_protocol::stats::{validate_lifetime, counters}`
  with a `ValidatedBlob` type: it is only a convention in
  `firmware/src/ble/session/refresh.rs` today.
- Add a `cause` label to `jura_ble_rounds_total`: it changes the `/metrics`
  output and its golden test, and the in-session failures and `sim.rs` would
  need a cause too.

## Current milestone

1. **BLE**: scan for the BlueFrog, connect, read About, run the statistics
   handshake, log per-product lifetime counters via defmt.
   ✅ **working on hardware** (2026-07-30: read real counters off the machine)
2. **WiFi**: STA + DHCP, a setup hotspot for first-time provisioning
   (PROVISIONING.md), runtime configuration (CONFIG.md) and OTA updates
   (OTA.md) (`firmware/src/net.rs`). ✅ shipped
3. Metrics: a Prometheus `/metrics` endpoint on the device, scraped rather
   than pushed (see "Prometheus" below) — the design settled on pull instead
   of the originally planned push-to-a-server-and-ingest path. ✅ shipped
4. History + display: on-flash rings and aggregates (year heatmap, streaks,
   care countdowns — see docs/archive/STATS.md) feeding the on-device
   e-paper stats display (task in `firmware/src/display.rs`, screen selection,
   refresh policy and the screens themselves in `coffee-screens`; DISPLAY.md), each screen drawn
   in whichever of the panel's two modes suits it — full-flash 4-gray for
   the dashboard and status screen, fast B/W for the rest; anyone else
   consuming history does so off the same `/metrics` feed (see the
   Prometheus queries below) rather than a bespoke co-working website.
   ✅ shipped
5. Live brewing screen: status+progress polling (1 Hz idle, 2 Hz during a
   pour) drives a brew-phase
   tracker (`coffee-core/src/brew.rs`) off the decoded PROGRESS
   characteristic (`jura-protocol/src/progress.rs`), which feeds a
   windowed-partial-refresh animation (`coffee-screens/src/brewing.rs`,
   DISPLAY.md) and brewing metrics; holding the BOOT button brews a
   scripted demo instead, for reviewing this screen on the glass without
   making coffee. ✅ shipped

## Prometheus

The firmware serves Prometheus text format on port 80 at `/metrics` (and at `/`,
so a browser pointed at the board shows something). The same server also
answers, each gated behind the bearer token from [CONFIG.md](CONFIG.md) and
absent entirely (404) when it is unset: `POST /update`, `POST /update/revert`
and `GET /update`, which reports the slot size `ota.sh` checks an image against
(firmware updates, see [OTA.md](OTA.md)), and `GET /config`, `POST /config`
and `POST /reboot` (the runtime configuration store). Any other path 404s and
a known path with the wrong method 405s. Give the board a DHCP reservation,
then:

```yaml
scrape_configs:
  - job_name: jura
    scrape_interval: 30s        # alerts are ~1 s fresh, counters ~15 s after a brew
    static_configs:
      - targets: ["<esp32-ip>:80"]
```

For finding the board by name: it sends its configured hostname (`coffee`
unless [CONFIG.md](CONFIG.md) says otherwise) as DHCP option 12, so it shows up
as `coffee` in the router's client list and — depending on the router — in its
DNS; and it runs an mDNS responder, so
`http://coffee.local/metrics` works and the endpoint is discoverable as a
DNS-SD `_http._tcp` instance ("Jura coffee counter", TXT `path=/metrics`, try
`dns-sd -B _http._tcp`). Both are **same-LAN only** — mDNS multicast is not
routed — so scraping from another network still needs the reservation or the
raw IP in the target above.

### IPv6

The stack is dual-stack: DHCPv4 **and** IPv6 SLAAC (router solicitation, then
an EUI-64 address per advertised prefix, plus the advertised router as the
default route). IPv4 stays the primary path — it is what the reservation and
the scrape config are built on, and nothing waits on or degrades because of
IPv6 — but everything is reachable over both:

- The metrics server answers on both families from the same wildcard-bound
  listener, so `curl -6 'http://[2001:db8::…]/metrics'` works, as does
  `curl -g 'http://[fe80::…%en0]/metrics'` using the link-local address (no
  router required — useful for bringing a board up on a bare switch).
- mDNS publishes an `AAAA` record for `coffee.local` alongside the `A` one
  whenever SLAAC has produced a global address, so `curl -6
  http://coffee.local/metrics` resolves. The responder still runs on a single
  IPv4 multicast socket (`224.0.0.251`) and does not join `ff02::fb`; the
  `AAAA` answer travels over IPv4 multicast, which mDNSResponder and Avahi both
  handle. Only the global address is published, never the link-local one.

The defmt log at boot shows all of it:

```
net: IPv6 link-local fe80::xxxx:xxff:fexx:xxxx/64
net: got IPv6 2001:db8::xxxx:xxff:fexx:xxxx/64 (gateway Some(fe80::1))
net: got IP 192.168.1.42/24 (gateway Some(192.168.1.1))
mdns: advertising coffee.local as 192.168.1.42 / 2001:db8::xxxx:xxff:fexx:xxxx
http: metrics endpoint listening on port 80, IPv4 + IPv6 (3 workers, 8 queued sockets)
```

On a LAN with no router advertisements the two IPv6 lines become
`net: no global IPv6 address (no router advertisements?), IPv4 only` and the
mDNS line loses its second address; nothing else changes.

Without an IPv6 default route, hosts on other subnets cannot reach the board
over IPv6 even when it has a global address. `/metrics` tells the two causes
apart:

- A rising `jura_ipv6_router_advertisements_total{lifetime="zero"}` next to
  `jura_ipv6_default_route` 0: the router has withdrawn itself as the board's
  default gateway. The fix is in the router's advertisement settings, not on
  the board.
- `jura_ipv6_global_address` 1 and `jura_ipv6_default_route` 0 with no
  zero-lifetime advertisement: the stack did not install the route the router
  offered ([smoltcp#1191](https://github.com/smoltcp-rs/smoltcp/issues/1191),
  fixed in the patched copy under `vendor/smoltcp`). If it shows up anyway, a
  reboot restores the route; it is a bug to report. The exception is right
  after a Wi-Fi outage longer than the router lifetime: the route expired
  while the link was down, the board sends no router solicitation when it
  reassociates, and the route returns with the router's next unsolicited
  advertisement, a few minutes later.

What was negotiated is on `/metrics` too, as info series (value 1, the facts
in the labels):

```
jura_wifi_info{ssid="home",bssid="02:11:22:33:44:55",channel="6",mac="40:4c:ca:01:02:03",ipv6_link_local="fe80::424c:caff:fe01:203"} 1
jura_ipv4_info{address="192.168.1.42",prefix="24",gateway="192.168.1.1",dns="192.168.1.1"} 1
jura_ipv6_info{address="2001:db8::424c:caff:fe01:203",prefix="64",gateway="fe80::1",dns=""} 1
```

Each is absent while there is nothing to describe (no association, no DHCP
lease, no global IPv6 address), and all three go away the moment the link
drops; a missing gateway or resolver is an empty label value. The DHCP lease
time is not exposed: `embassy-net` does not surface it.

The server is `edge-http`'s socket-queue server (`firmware/src/http/server.rs`): eight
acceptor tasks stand in for the accept backlog smoltcp does not have, and three
worker tasks serve the queued connections. So a browser's parallel connections
(the page, a favicon, a retried tab) queue up behind the scraper instead of
getting RSTs, which is what the earlier pool of one-connection-at-a-time
listeners did once all three were busy.

The bridge **holds the BLE connection permanently** (heartbeat every 6 s; the
dongle drops an unattended link after ~20 s) and only reconnects when the
session dies. Inside a session it re-reads the alert bitfield every ~1 s, so
`jura_alert` is fresh enough to act on while somebody is still standing at the
machine — and that same bitfield **drives the counter refreshes**: the end of a
dispense (`enjoy_product`, the ready screen coming back) schedules a lifetime
refresh 10 s later, a rinse/clean state schedules a maintenance one, and
otherwise the lifetime counters are re-read every 5 min (maintenance every
~20 min). So `jura_brews_total` moves within ~15 s of a coffee instead of
within the old two-minute alternating cycle, while the link sits idle when the
machine does. The flip side of the
dongle's single-central limit: **the JURA phone app cannot connect while the
ESP is powered** — unplug it if you need the app.

Useful queries:

- Brews per day, per drink: `increase(jura_brews_total[1d])`
- All-time counter (website "total coffees" number): `jura_brews_total`
- Maintenance ops (cleanings, filter changes, descalings, rinses):
  `jura_care_total{kind=...}` — e.g. days since last descaling:
  `time() - max_over_time(timestamp(changes(jura_care_total{kind="descaling"}[1d]) > 0)[90d:1d])`
  (or simply graph the counter and eyeball the steps)
- How close the next clean or descale is, by the machine's own reckoning:
  `jura_care_wear_percent{kind="cleaning"|"descaling"}`, 100 = due, re-read
  about every 20 min
- Machine alerts (bitfield from the status characteristic), two families:
  `jura_alert{alert="fill_water"} == 1` for things a human should fix (empty
  water/beans, full grounds, missing tray, descale/clean/filter due, ...) and
  `jura_state{state="coffee_ready"}` for transient machine activity (ready
  screen, heating up, rinsing, energy save, ...). Every named bit is exposed
  on every scrape as 0 or 1 so alerting rules and graphs see transitions;
  unnamed bits appear as `jura_alert{alert="bit_NN"}` only while active
- Machine identity (`article`, `machine`, `serial` — the dongle's identity
  fields, semantics RE folklore — plus `address`, the dongle's BLE MAC) lives
  only on `jura_machine_info{article=..,machine=..,serial=..,address=..} 1`,
  not on every counter/gauge series (the info-metric pattern). Join it in to
  slice by machine, e.g.
  `jura_brews_total * on(instance) group_left(machine, serial) jura_machine_info`.
  The trade-off: a physical machine swap (loaner during repair) shows up as a
  counter reset on the existing series rather than starting a new one
- Freshness/alerting: `jura_ble_last_success_age_seconds > 600`
  (counter refreshes failing — machine off, dongle unplugged, or ESP wedged)
- BLE link state: `jura_ble_connected` (0/1, always present) is 0 while the
  bridge is between sessions — sustained 0 means the machine is off or the
  dongle is gone; `increase(jura_ble_disconnects_total[1h])` shows how often
  the session drops, and `jura_ble_rounds_total{result="failed"}` counts
  connection attempts that never got as far as reading counters
- Refresh scheduling: `jura_stats_refreshes_total{trigger="initial"|"interval"|"event"}`
  counts statistics refreshes as they start, by what put them on the schedule.
  `increase(jura_stats_refreshes_total{trigger="event"}[1d])` should track the
  day's brews and rinses; flat while `jura_brews_total` climbs means the alert
  edges stopped firing and only the 5-minute background cadence is left
- Data quality: `jura_stats_rejected_total{reason="length"|"timeout"|"sanity"}`
  counts statistics reads thrown away before publishing. A rising `length`
  series means the dongle is answering with the *previous* query's blob (see
  docs/archive/RESEARCH.md, "Stats handshake"); `sanity` means the counters moved in a way a
  coffee machine cannot
- IPv6 router advertisements: `jura_ipv6_router_advertisements_total{lifetime="zero"|"nonzero"}` counts the RAs the station received, by router lifetime
- IPv6 address: `jura_ipv6_global_address` (0/1, always present) is 1 while the station has a SLAAC global address
- IPv6 route: `jura_ipv6_default_route` (0/1, always present) is 1 while the station has an IPv6 default route; `jura_ipv6_global_address == 1 and jura_ipv6_default_route == 0` is a board other subnets cannot reach over IPv6, and the `lifetime="zero"` count says whether the router withdrew itself or the stack failed to install the route (see [IPv6](#ipv6))
- Network configuration: `jura_wifi_info{ssid,bssid,channel,mac,ipv6_link_local}`, `jura_ipv4_info{address,prefix,gateway,dns}` and `jura_ipv6_info{address,prefix,gateway,dns}` (always 1, absent while there is nothing to describe) say what the station associated with and negotiated; `count by (bssid, channel) (count_over_time(jura_wifi_info[1d]))` lists the access points it was on that day (see [IPv6](#ipv6))
- Wi-Fi signal: `jura_wifi_rssi_dbm` is the station link's RSSI in dBm, sampled every 5 s and absent while the link is down; `min_over_time(jura_wifi_rssi_dbm[1d])` shows how weak the link got that day
- Scrape-side liveness: `up{job="jura"} == 0` (ESP off/WiFi down)

Counter semantics do the right thing across machine resets and missed
refreshes; `increase()`/`rate()` never double-count. For multi-year history on
short-retention Prometheus, add a recording rule early, e.g.
`jura:brews:increase1d = increase(jura_brews_total[1d])`.

## Empirical findings (EF562M, 2026-07-30, ESP32-C6 + trouble-host)

- **Stats-ready marker**: decoded byte 0 of the command characteristic
  becomes `0x0E` once the data is ready (~5 s after the query; the query
  echoes back unchanged until then). protocol-bt-cpp's *code* was right,
  its README backwards.
- **ATT MTU: the dongle grants only 23.** The ~200-byte stats blob must be
  fetched with blob reads, which `read_characteristic` falls back to; a
  single ATT Read would truncate at 22 bytes.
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
