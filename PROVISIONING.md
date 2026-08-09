# Wi-Fi provisioning fallback — design notes

Status: **speced, not started** (2026-08-09). This file is the handoff for the
implementing agent. Everything under "Verified seams" was checked against the
code the night of 2026-08-09; re-verify anything else before relying on it.

## Goal (user's ask, distilled)

When the board can't join Wi-Fi, it should turn itself into a setup kiosk:

- bring up a **softAP** (station mode having failed),
- show a panel screen with **two QR codes**: one that joins a phone to the
  hotspot, one that opens the setup page,
- serve a **deliberately bare HTML form** ("really really basic and ugly is
  fine") that writes the Wi-Fi credentials, then reboot into station mode.
- `http://coffee.local/` "should work" as the setup URL — mDNS over link-local
  addressing, even with no DHCP server on the network. (See "URL QR" below for
  why the QR should carry a literal-IP URL anyway and keep `coffee.local` as
  the human-readable fallback.)

Priority per the user: low. Correctness bar: same as everything else in this
repo (clippy `-D warnings`, no new `#[allow]`, load-bearing comments, host
tests where logic allows).

## UX flow

```
boot ──► no credentials at all ─────────────► PROVISIONING immediately
     └─► credentials present ─► STA retries ─► failing ~5 min ─► PROVISIONING
                                                                    │
   phone: scan QR #1 (join AP) ─► scan QR #2 (open form) ─► submit  │
                                                                    ▼
                              creds stored on nvs ─► reboot ─► STA connects
```

- **Enter immediately** when `config::wifi_configured()` is false (fresh board,
  or nvs wiped and image built without baked creds — both real states now that
  boot warns about placeholder creds).
- **Enter after a grace period** (~5 min of failed STA attempts) when
  credentials exist but don't work. Do NOT enter on the first failure: a
  coworking-space power blip must not flip the board into a hotspot. The net
  backoff already distinguishes "held ≥ STABLE_LINK then dropped" from
  "never associated" (`firmware/src/net.rs::connection_task`) — count
  consecutive failed attempts there and signal provisioning past a threshold.
- **Keep trying STA while provisioning if the radio allows it** (see ApSta
  question below). If mixed mode is painful, plain AP-only with a periodic
  "retry STA every 10 min" fallback is acceptable for v1.
- **Exit** when STA associates and holds (or on reboot after the form saves).
  The screen returns to the normal Dashboard flow.

## The softAP

- SSID: `coffee-setup` (or derived from `config::hostname()` for uniqueness:
  `coffee-setup` when hostname is the default `coffee`).
- WPA2 with a passphrase. The passphrase does NOT need to be secret in any
  strong sense — it's printed on the glass as a QR that anyone standing at the
  machine can scan; physical proximity is the authorization model, same as the
  BOOT button. A fixed compile-time passphrase is fine and keeps the QR static
  (cacheable/pre-rendered). Open network is the fallback if WPA2-AP has issues
  in esp-radio, but WPA2 avoids the "your phone warns about open networks"
  friction.
- AP static IP: pick something collision-unlikely, e.g. `10.67.31.1/24`.
- **DHCP server on the AP** — do not rely on link-local alone. Android in
  particular gives up quickly on networks with no DHCP. `edge-dhcp` (same
  `edge-net` family as the `edge-http` server already in use) is the obvious
  crate. Hand out a tiny pool, router + DNS pointing at the board itself.
- Optional nice-to-have, NOT required for v1: a catch-all DNS responder
  (answer every A query with 10.67.31.1) triggers phones' captive-portal
  detection and auto-opens the form. Skip unless it falls out easily.

## The two QR codes

1. **Join QR** — standard Wi-Fi network config payload, understood natively by
   iOS and Android cameras:

   ```
   WIFI:T:WPA;S:coffee-setup;P:<passphrase>;;
   ```

   Escaping rules (`\`, `;`, `,`, `:` need backslash-escaping) — irrelevant if
   SSID/passphrase avoid those characters; choose them so.

2. **URL QR** — carry the **literal-IP URL**: `http://10.67.31.1/`. Android
   Chrome's `.local` resolution is unreliable; the literal IP works on
   everything, always, with zero services running. Print
   `or http://coffee.local` in small text under the code for humans —
   the existing mDNS responder (`firmware/src/mdns.rs`) should also join the
   AP interface so that name genuinely works for Apple devices.

QR geometry on the 280×480 panel: the URL payload (~20 chars) fits QR
version 2 (25×25 modules); the WIFI payload (~45 chars) fits version 3
(29×29) at ECC level M. At 4 px/module plus the mandatory 4-module quiet zone,
that's ≤ 148 px per code — two codes side by side fit comfortably in
landscape with captions. Render modules as filled rectangles through the
existing epd-ui drawing path; full-refresh once on entry (this screen never
changes, so it costs one refresh, period — respects the refresh-budget
discipline in DISPLAY.md).

QR encoder crate: needs no_std. Candidates, in preference order —
`qrcodegen-no-heap` (embedded-targeted port of Nayuki's generator, no alloc),
`qrcodegen` (Nayuki port, uses alloc — acceptable, heap exists), `qrcode`
(check its no_std feature state). **Verify on crates.io before picking**; none
of these were compiled during speccing. Whichever is chosen: encode once into
a buffer at provisioning entry, not per redraw.

## The setup page

Bare HTML is a feature. One `GET /` on the AP interface returns a static form;
one `POST` writes the config store and reboots:

```html
<form method="post" action="/save">
  SSID <input name="wifi_ssid" maxlength="32"><br>
  Password <input name="wifi_password" type="password" maxlength="64"><br>
  <button>Save & reboot</button>
</form>
```

- Backend is the existing runtime config store — `config::Key::from_name`,
  `check()`, `set()` (`firmware/src/config.rs`, semantics in CONFIG.md). The
  store already validates lengths (32/64) and handles the open-network case
  (`wifi_password` unset = open network — the form leaving it empty should
  `clear()` rather than store an empty string; check CONFIG.md's exact rule).
- Optionally also expose `hostname` and `ota_token` fields on the same form —
  the store supports all four keys and it makes first-boot setup complete.
  Keep `ota_token`/`wifi_password` as `type="password"`; never echo stored
  secrets back into the form (the store's `describe()` already redacts —
  follow its lead).
- Percent-decoding of `application/x-www-form-urlencoded` is the only parsing
  needed; do it with a small hand-rolled decoder into `heapless::String`,
  consistent with house style. Reject oversize bodies outright.
- On success: respond with a "rebooting, reconnect to your normal Wi-Fi"
  page, delay a beat so the response flushes, then reuse the existing reboot
  path (`http.rs` has `REBOOT_PATH` plumbing).
- The normal token guard on `/update`/`/config` applies to the *station*
  server. The provisioning server is a separate, deliberately open, tiny
  route set — it exists only while provisioning and only on the AP interface.
  Do not mount `/update` there.

## Display integration

- `Screen` enum lives in `firmware/src/display.rs` (`Dashboard`, `Status`,
  `Nfc`). Provisioning wants a **forced** screen, not a member of the BOOT
  button cycle: when provisioning is active the panel shows it regardless of
  button presses (or: button still cycles, but the 2-min auto-return returns
  to Provisioning instead of Dashboard — implementor's choice, document it in
  DISPLAY.md either way).
- Content: title, the two QRs with captions ("1 · join coffee-setup",
  "2 · open setup page"), the SSID/passphrase and URL in plain text for
  humans without cameras, and the honesty line for *why* provisioning is
  active ("no Wi-Fi credentials" vs "can't reach <ssid>" — the latter shows
  which network it's failing against, from `config::wifi_ssid()`).
- Publish provisioning state the same way other subsystems do: a
  `Watch`/`Signal` the display task selects on (see how `SystemStatus` flows
  into the status screen).

## Verified seams (checked 2026-08-09, cite-able)

| Seam | Where | Notes |
|---|---|---|
| Config store | `firmware/src/config.rs` | `Key::from_name`, `check`, `set`, `clear`, `wifi_ssid()`, `wifi_password()`, `wifi_configured()`, `source(key)`, `using_default_credentials()`. Keys/limits table in CONFIG.md (hostname 32, ssid 32, password 64, token 64). |
| STA lifecycle + backoff | `firmware/src/net.rs::connection_task` | Fixed-cap exponential backoff 1→30 s; backoff resets only after link held ≥ `STABLE_LINK` (30 s). This is where "N consecutive failures" is countable. |
| HTTP server | `firmware/src/http.rs` | edge-http; routes `/metrics`, `/`, `/update`, `/update/revert`, `/config`, `/reboot`. Watchdog-stamping acceptor wrapper — the AP-side server must stamp too or run under the same task. |
| mDNS responder | `firmware/src/mdns.rs` | Advertises `coffee.local` on the STA interface today; uses `net::wait_ipv4`. |
| Screen framework | `firmware/src/display.rs` | `Screen` enum, BOOT-button channel, 2-min auto-return, per-screen `Stamp` hash gating, full-refresh-on-entry pattern. |
| Watchdog | TIMG0 MWDT, per-subsystem stamps | Provisioning mode must keep stamping `net`/`http` facets or widen their grace deliberately (documented, not accidental). |
| Heap | 128 KiB via `esp_alloc` | A second embassy-net stack + DHCP server + QR buffers must fit; current steady-state usage is ~89 KiB of 131 — budget carefully, measure with `jura_heap_bytes`. |

## Open questions for the implementor (decide, then document)

1. **ApSta mixed mode**: does the pinned esp-radio (0.18.x, esp-hal 1.1.2)
   expose simultaneous AP+STA with two embassy-net stacks cleanly? If yes,
   provisioning can keep retrying STA in the background. If no, AP-only with
   periodic STA retry. This is the first thing to spike — it shapes the task
   layout. Also check esp-radio's coex constraints: BLE + AP + STA
   simultaneously may be too much; it is acceptable to pause BLE scanning
   during provisioning (no Wi-Fi means no metrics push anyway — but note the
   machine-polling BLE loop is independent of Wi-Fi, so pausing it IS a
   behavior change; surface it on the provisioning screen: "stats paused
   during setup" — honesty rules).
2. **Second embassy-net stack resources**: `StackResources<N>` sizing for the
   AP interface (sockets: DHCP server + HTTP + optional DNS + mDNS).
3. **Where the provisioning HTTP server lives**: separate minimal server task
   on the AP stack (preferred — tiny route set, no token plumbing) vs
   generalizing `http.rs` over two stacks.
4. **Exact entry threshold**: N failures vs elapsed-time (~5 min) vs
   "backoff reached its 30 s cap M times". Pick one, comment why.
5. **QR crate choice** (see candidates above) — compile for riscv32imac first,
   ask questions later.

## House rules reminder (same as every wave)

jj colocated repo — commit per logical step, don't move `main` without
verification. Build from `firmware/` with `.envrc` sourced. Host tests:
`cargo test -p coffee-core -p jura-protocol -p coffee-l10n` (bare root
`cargo test` does not work). clippy `--release -- -D warnings` clean, no new
suppressions. Comments state constraints. Honesty on glass: never fake a
value, name the reason a screen is showing itself.
