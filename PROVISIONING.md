# Wi-Fi provisioning fallback — as built

Status: **implemented** (2026-08-09). This file was the handoff spec; it is now
the design *and* the record of what the five open questions were answered with.
Every "verified seam" below has been walked through in the code that ships.

## Goal (user's ask, distilled)

When the board can't join Wi-Fi, it turns itself into a setup kiosk:

- brings up a **softAP** (station mode having failed, or never having been
  possible),
- shows a panel screen with **two QR codes**: one that joins a phone to the
  hotspot, one that opens the setup page,
- serves a **deliberately bare HTML form** that writes the Wi-Fi credentials,
  then reboots into station mode,
- and answers to `http://coffee.local/` on the hotspot as well as on the LAN.

## UX flow

```
boot ──► no credentials at all ─────────────► PROVISIONING immediately
     └─► credentials present ─► STA retries ─► failing ≥ 5 min ─► PROVISIONING
                                                                    │
   phone: scan QR #1 (join AP) ─► scan QR #2 (open form) ─► submit  │
                                                                    ▼
                              creds stored on nvs ─► reboot ─► STA connects
```

Two entry points, one exit, and the exit is always a boot.

## The five questions, answered

### 1. ApSta: yes, but only when there is no link to lose

`esp-radio` 1.0.0-beta.1 exposes `wifi::Config::{Station, AccessPoint,
AccessPointStation}` and hands out two independent `embassy-net` drivers
(`Interface::{station, access_point}`), so mixed mode is clean at the API
level. What is *not* clean is switching into it: `WifiController::set_config`
stops and restarts the Wi-Fi driver whenever the **mode** changes, which drops
any association. So the rule the firmware follows is:

> the access point is only ever brought up when there is no association to
> protect.

That leaves exactly two entry points, both in `firmware/src/net.rs`:

- **No credentials** — `net::start`'s `None` arm. Nothing to disturb, so the AP
  goes up at boot in plain `AccessPoint` mode. The `WifiController` is *parked*
  rather than dropped, which it already was: its `Drop` deinitialises the whole
  Wi-Fi driver, which is not something to do under a live BLE session. On this
  path the parked controller is also what keeps the hotspot beaconing.
- **Credentials that do not work** — `net::connection_task`. After the
  threshold below, one `set_config(AccessPointStation(sta, ap))` call, and then
  the same loop carries on retrying the station beside the hotspot. The
  stop/start that call performs dropped nothing that was alive.

**BLE keeps running.** `esp-radio`'s `coex` feature (already on) supports
BLE + AP + STA on the C6, so the machine-polling loop is not paused and the
panel has no "stats paused" line to print. In `AccessPointStation` mode the AP
follows the station's channel once it associates; that is how a single-radio
ApSta works and is not fought.

### 2. Entry threshold: five minutes of elapsed failure

`net::PROVISIONING_AFTER` = 5 min, measured as **elapsed time in one run of
consecutive connect failures**, not a failure count. A count is the wrong unit:
the 1 s → 30 s backoff means "ten failures" is anywhere between ten seconds and
five minutes. A coworking-space power blip or a rebooting router therefore
cannot flip the board into a hotspot.

The run is reset by **any successful association** — any `connect_async` that
returns `Ok`, however briefly the link then lasts — and *not* by the
`STABLE_LINK` (30 s) hold that resets the backoff. The two tests are separate
on purpose (**decided**):

- a board whose SSID has moved or whose passphrase is wrong never associates at
  all, so the hotspot still comes up for exactly the boards it exists for;
- the cost is that a network which accepts the association and drops it a
  second later, forever, never triggers provisioning. That is a network having
  a bad day, not credentials that do not work, and the setup form has nothing
  to offer it;
- keyed on `STABLE_LINK` instead, a marginal AP holding 20-29 s at a time would
  accumulate one unbroken failure run, latch the board into provisioning, and
  then reboot it the first time a link *did* hold 30 s — round and round.

### 3. Second `embassy-net` stack: yes, always, sized 8

`net::start` builds a second stack over `interfaces.access_point` (which used
to be dropped on the floor) with its own `StackResources<8>` and its own runner
task. The eight slots are `net::SETUP_SOCKETS` (4) + DHCP + captive DNS
+ mDNS + 1 spare; there is no DHCP-client slot and no resolver slot because the
stack is statically addressed at **`10.67.31.1/24`**, gateway itself, no IPv6.

It is built on *every* boot, not lazily: an interface whose radio is not
beaconing hands its runner nothing to do, and paying for it unconditionally
keeps every AP-side task out of the business of being spawned from inside
another task.

### 4. A separate, deliberately open HTTP server

`firmware/src/provisioning.rs`, on the AP stack only. Two routes — `GET /`
(the form) and `POST /save` — plus a `302` back to `/` for every other `GET`,
which is what turns a captive-portal probe into an open portal sheet. **No
`/update`, no `/config`, no token.** The station-side `http::serve` is
untouched and keeps its bearer guard.

Physical proximity is the authorization model: the hotspot's passphrase is
printed on the board's own glass, the same argument the BOOT button rests on.
Anyone in radio range who can read the panel can re-point the board — and on a
board that is already on a network, none of this exists.

### 5. QR encoder: `qrcodegen-no-heap` 1.8.1

MIT, no allocation, encodes into caller-provided buffers and returns
`Result<QrCode, DataTooLong>` rather than panicking. Sized at `Version::new(10)`
= 408 bytes per buffer, three of them (temp + two outputs) in `.bss`, encoded
**once** on the first render of the setup screen.

One sharp edge, worked around by not calling it:
`QrCode::error_correction_level()` decodes the format bits through a permuted
table and reports the wrong level. The drawn code is correct.

## The softAP, as configured

| | |
|---|---|
| SSID | `<hostname>-setup` (default `coffee-setup`); the *suffix* survives truncation at `Ssid`'s 32 bytes, because a truncated `coffee-setu` reads as a typo and a truncated hostname reads as a name |
| Security | WPA2-Personal, passphrase `pour-me-a-cup` (compile-time, `[a-z0-9-]` only, printed on the glass) |
| Channel | 6 while AP-only; inherited from the station in ApSta mode |
| Max stations | 4 |
| Address | `10.67.31.1/24`, gateway and resolver both itself |
| Lease | 10 minutes, pool `.50`–`.200`, 8 tracked at once |

## The three AP-side servers

All of them park in `net::provisioning_active()` before they bind anything.
That gate is load-bearing rather than tidy: the AP stack is *statically*
addressed, so it is "up" from the moment `embassy-net` starts, and anything
keyed on having an address would be answering on an interface whose radio is
not beaconing.

- **DHCP** (`edge-dhcp` 0.8, `provisioning::lease`). Not optional and not
  replaceable by link-local addressing — Android gives up on a network with no
  DHCP server within seconds and takes the association down with it. The reply
  carries the address, a default route, a resolver (both the board) and DHCP
  **option 114**, the captive-portal URL, which is what lets a modern phone
  open the portal before making any HTTP request at all.
- **Captive DNS** (`edge-captive` 0.8, `provisioning::hijack_dns`). Answers
  every `A` query with `10.67.31.1`, TTL 60 s. **Kept**, not dropped: it cost
  one task and it is what makes the form open itself on both iOS and Android.
  Deleting it would leave a setup page that has to be opened by hand from the
  panel's QR code, which is the flow the QR exists for anyway.
- **HTTP** (`edge-http`, `provisioning::serve`). Four queued sockets, two
  workers, a 2 KiB request-head buffer (a phone browser's head runs 600-750 B
  and an overflow closes the connection silently), a 2 KiB body cap and a
  required `Content-Length`. The body cap is sized so that *any* submission
  whose decoded fields could still pass `coffee_core::config::check` reaches the parser —
  the four fields at their limits are 622 B once every byte is percent-encoded
  — because a 413 is an error the sender cannot comply with. `HEAD` is routed
  like the `GET` it asks about and answered with that response's head and none
  of its body. It reuses `http::toolkit::Heartbeat` — the acceptor wrapper that stamps
  the watchdog on every completed `accept()`, client or no client — with its
  **own** facet
  (`wdt::stamp_provisioning`, 90 s grace), because the two servers are on
  different stacks and either can wedge without the other.

  The DHCP and DNS tasks are deliberately *unmonitored*: both sit in a `recv`
  that a board nobody has walked up to never leaves, so the only heartbeat they
  could offer would be one on a timer, which proves nothing the acceptor's does
  not already prove.

`firmware::mdns` also gets a second responder on the AP interface
(`mdns::respond_setup`), with its own buffers and its own DNS-SD instance
(`Jura coffee setup`, `path=/`) — because the panel prints `coffee.local` under
its literal-IP QR code, and a name that only resolved on the network the board
*cannot reach* would be worse than not printing it.

## The setup page

Bare HTML: no CSS, no scripts, no second request. It has to render inside
whatever mini-browser a captive-portal sheet happens to be, on a board with no
route to the internet.

One field per key it may set (`Key::settable_in_setup`), all writing the same
store `POST /config` writes (CONFIG.md). `push_url` and `push_token` are ignored,
and so is `ota_token` on a board that has one: whoever joins the hotspot must
not be able to take over firmware updates or the device token.

| field | prefilled | empty means |
|---|---|---|
| `wifi_ssid` | yes | **rejected** — 400, there is nothing to join |
| `wifi_password` | never (`(set)`/`(unset)` hint only) | `clear()` — i.e. *open network*, said so beside the field |
| `hostname` | yes | unchanged |
| `ota_token` | shown only while none is set | still unset |

Validation is `coffee_core::config::check`'s, so the page and `POST /config` can never
disagree about what a hostname is. The body is decoded and validated in full
*before* anything touches flash, so a bad hostname cannot leave a half-applied
network configuration behind. Prefilled values go through
`coffee_core::setup::write_html_escaped` — an SSID is allowed to contain `<`.

On success: a "reconnect to your normal Wi-Fi" page and
`restart::request_reset("provisioning saved")`, because stored values only take
effect at boot. That reboot is also what takes the access point down.

The percent-decoder, the form splitter, the `WIFI:` payload builder and the
HTML escaper all live in `coffee_core::setup` with host tests — the firmware
crate cannot host-test anything.

## The panel

`firmware/src/display/provisioning.rs`, and DISPLAY.md has the screen's own
entry. In short: title band, one honesty line saying **why** ("No Wi-Fi
credentials are stored." vs "Cannot reach `<ssid>` - still trying."), two
numbered QR codes, and the same four facts in text for a reader with no camera.

Screen semantics (**decided**): entering provisioning forces the screen to
`Provisioning` at once; one BOOT press goes to **`Status`** (the link
diagnostics are exactly what somebody debugging a board that will not join
wants next), and from there the cycle is the ordinary
`Status → Nfc → Dashboard → Status`; and the two-minute auto-return goes back
to `Provisioning` rather than to the dashboard for as long as provisioning is
active. `Screen::Provisioning` is therefore not a member of the button cycle —
it is selected by the board.

## One-way until reboot

`net::PROVISIONING` is an `embassy_sync::watch::Watch` sized for its five
waiters — the setup server, the DHCP server, the captive DNS responder, the
AP-side mDNS responder and the panel. It is **not** an
`embassy_sync::once_lock::OnceLock`, which is what it was: `OnceLock::get` is a
busy-poll in embassy-sync 0.8, so those five always-spawned tasks would have
pinned the executor at 100 % on every board that never provisions. The one-way
rule the `OnceLock` carried in its type is now an invariant instead:
`net::entered_provisioning` is the only writer, it is the only place a sender
is taken, and it refuses a second value. Two exits, both boots:

- the form saves → `restart::request_reset("provisioning saved")`;
- the station comes back and **holds** for `STABLE_LINK` while provisioning →
  `restart::request_reset("wifi recovered during provisioning")`. Measured while
  the link is up (`net::hold_link`) rather than after it drops, because a link
  that recovers and then stays up never reaches the "held" branch at all.

There is no AP teardown via `set_config`: that would be a third mode change
under a live BLE session for no gain.

## Budget, measured

Against the commit this branched from, `cargo build --release`:

| section | before | after | delta |
|---|---|---|---|
| `.text` | 1 133 788 | 1 192 934 | +57.8 KiB |
| `.rodata` | 141 112 | 147 712 | +6.4 KiB |
| `.bss` | 192 168 | 241 312 | +48.0 KiB |
| `.data` | 36 324 | 36 924 | +0.6 KiB |

The `.bss` growth is almost all buffers that are `static` on purpose (12 KiB of
AP TCP buffers, ~6 KiB for the second mDNS responder, ~3 KiB each for DHCP and
DNS, 2 KiB for the rendered page, 1.2 KiB of QR buffers) plus esp-radio's
AP-mode statics. Nothing new goes on the heap: `esp-radio` allocates internally
for AP mode through `esp-alloc`, and the 128 KiB heap was measured at ~89 KiB
steady state before this.

Worth watching: the two `heap_allocator!` blocks in `bsp.rs` are linked
sections, so the 48 KiB of new `.bss` comes straight out of HP SRAM headroom.
The link still succeeds with room; the next feature that wants 48 KiB of `.bss`
should measure before assuming.

**Followed up, 2026-08-10.** That headroom has a name, and it is the stack:
esp-hal's `stack.x` gives `.stack` whatever RWDATA is left over after `.bss`,
with no floor and no warning. Doubling the second `heap_allocator!` to 128 KiB
for the display's new 4-gray buffer took the stack from 82.6 KiB to 18.6 KiB
and the firmware corrupted itself inside the Wi-Fi blob on its trial boot. The
heap is 96 + 64 = 160 KiB now (stack 50.6 KiB), and `build.rs` asserts the
floor at link time — the ~89 KiB figure above is still the number to size the
next change against.

**Followed up, 2026-12-24.** The setup buffers and the two large setup futures
come from the heap when the access point comes up, about 39 KiB held until the
reboot, and the heap is 132 + 64 = 196 KiB. A failed allocation is retried
every 5 s rather than panicking (`memory::claim`). Current figures are in
[docs/memory.md](docs/memory.md).

## Seams (as built)

| Seam | Where |
|---|---|
| Mode switch, thresholds, AP parameters, AP stack | `firmware/src/net.rs` |
| Setup form, DHCP, captive DNS | `firmware/src/provisioning.rs` |
| Watchdog facet | `firmware/src/wdt.rs` (`stamp_provisioning`, 90 s) |
| Screen + QR rendering | `firmware/src/display/provisioning.rs` |
| Second mDNS responder | `firmware/src/mdns.rs` (`respond_setup`) |
| QR payload, form decoding, HTML escaping (host-tested) | `coffee-core/src/setup.rs` |
| Config store | `firmware/src/config.rs`, CONFIG.md |

## Known limitations

- **The form is open.** By design; see question 4. It exists only while the
  board is broadcasting a passphrase printed on its own glass.
- **No name-conflict probing on the AP mDNS responder**, same as the station's.
- **A phone that keeps a lease** for `10.67.31.0/24` after the board reboots
  has a stale route for up to ten minutes. That is why the lease is ten
  minutes and not the crate's default two hours.
- **The reboot on recovery costs 30 s.** A station that comes back has to hold
  `STABLE_LINK` before the board restarts out of setup mode; that is
  deliberate (it is the same test that decides a link was real) but it does
  mean the hotspot lingers for half a minute after the network returns.
