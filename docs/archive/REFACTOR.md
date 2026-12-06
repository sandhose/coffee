> **Archived.** Historical record of the actor-model refactor backlog; almost
> all of it landed. The constraints and open items that still apply are in
> README.md, "Development notes".

# Actor-model refactor backlog

Handoff document for a future session. Written 2026-08-06 against commit
`82932dc` (all `file:line` references are to that commit — re-grep the named
symbols if the tree has moved). Derived from a full study of
`~/Documents/esp32c3-devkit-demo` (a well-structured Embassy actor-pattern
example on ESP32-C3) compared against this firmware. The stats-corruption fix,
watchdog, and status LED landed in `82932dc`; this file is the *structural*
work that was deliberately deferred.

**The one-sentence thesis** (demo `src/led.rs:150-164`): an actor loop never
returns on error — it logs and re-enters `select`. Where this firmware still
returns/tears down on error, availability suffers.

## Status (2026-08-09)

Items 1, 2, 3, 5, 6 and the cheap variant of 4 landed (commits
`npxlkvmv`..`rqzxowst`): `firmware::ble::{mod,scan,app,session}` exist,
main.rs is 329 lines of wiring, transient ATT errors survive the session,
rounds back off 10→120 s with `RoundFailure` classified at one site, the
adv parser lives in `jura_protocol::adv` with host tests. Item 7 was fixed
as part of a broader HTTP/watchdog hazard fix (see that commit's message).
Still open: item 4's full owner-task shape (the `cause` label on
`jura_ble_rounds_total` is now a one-liner in `ble::app`), `bsp.rs` from
item 3, and the `Rng`/`log_address` misc in item 8.

Two corrections learned the hard way:

- Item 2's claim that the runner can be supervised-restarted is **wrong**:
  a dead runner strands the sole connection slot in `Disconnecting`
  (trouble-host 0.6 frees slots only on a `DisconnectionComplete` the
  freshly reset controller will never send), so restart-in-place would look
  alive and never connect again. `software_reset` kept, reasoning on
  `ble::host_runner`.
- Item 2's "removes the need for the `large_stack_frames` allow" is also
  wrong: main's 8–12 KiB frame is the awaited boot sequence
  (storage/OTA/config/Wi-Fi), not the BLE stack — measured by threshold
  bisection, recorded above the `#[allow]`.

## Hard constraints (verified, do not re-litigate)

- **Do NOT add the `ector` crate.** It pins embassy-executor 0.7 / embassy-sync
  0.6; we're on embassy-executor **0.10** / embassy-sync **0.8**. Two executor
  versions in one binary = two incompatible `#[task]` macros. Hand-roll the
  pattern (~40 lines); copy the *shape* from the demo, not the crate.
- embassy-sync 0.8 has everything needed: `Channel`, `Signal`,
  `Watch<M, T, N>`, `Mutex`.
- `spawner.spawn(task(args)).expect(...)` is the correct idiom for
  embassy-executor 0.10 (the demo's `must_spawn` is 0.7-era; don't copy it).
- Build/verify from `firmware/` (NOT the workspace root — the riscv target
  lives in `firmware/.cargo/config.toml`): `cargo build --release`,
  `cargo clippy --release`. Host tests:
  `cargo test -p jura-protocol --target aarch64-apple-darwin` (from root is fine).
- `main.rs` has `#![deny(clippy::large_stack_frames)]` — currently suppressed
  by an `#[allow]` at `main.rs:256` precisely where the BLE stack is built.
  Step 2 removes the need for it; don't add new suppressions.

## Primitive selection rules (from the demo, adapted to our versions)

state wants an owner (task + channel) · resources want a mutex · levels want a
`Watch` · events want a `Channel` · "newest only, one reader" wants a `Signal`.

| Link | Primitive |
|---|---|
| adv report (sync `EventHandler` callback) → scan loop | `Signal<CriticalSectionRawMutex, Peer>` |
| metrics events → metrics owner task | `Channel<CriticalSectionRawMutex, MetricsEvent, 8>` |
| status level → LED bridge (exists: `firmware/src/status.rs`) | `Watch` (already done) |

---

## The backlog, in priority order

### 1. Session error containment (highest value/effort ratio)

**Problem:** every GATT call in the session (`main.rs` session region,
~`:500-960`) uses `?`, so one transient `read_characteristic` failure exits the
session → disconnect → `RETRY_INTERVAL` → 20 s scan → reconnect. Cost of one
flaky read: ~35 s of no data. The right instinct already exists in exactly one
place (status decode errors are logged and skipped — grep
`"keeping previous"`); generalize it.

**Shape:** extract a `Session` struct in a new `firmware/src/ble/session.rs`:

```rust
struct Session<'a, C> {
    client: &'a GattClient<'a, C, MAX_SERVICES>,
    key: u8,
    p_mode: Characteristic<[u8]>, status: Characteristic<[u8]>,
    stats_cmd: Characteristic<[u8]>, stats_data: Characteristic<[u8]>,
    last_heartbeat: Instant,
}
enum SessionError { Link(..), Protocol(..), Decode(..) }
impl SessionError { fn is_fatal(&self) -> bool /* only Link */ }
```

with methods `heartbeat_if_due()`, `read_status()`, `refresh_stats()`,
`refresh_care()`. The driving loop becomes ~30 lines: on `Err(e)` where
`!e.is_fatal()`, warn + count + continue to the next tick; only `Link` errors
break the session. This also collapses the heartbeat write, which is
duplicated at four sites (grep `last_heartbeat = Instant::now()` — 4 hits in
the session besides init).

**Note:** do NOT build a GATT request/response actor — the three cadences share
one non-`Sync` `&GattClient`, and request/response plumbing in no_std is what
`ector::Request` was for. The `Session` struct + one loop is the right size.

### 2. BLE stack into statics; host runner becomes a supervised task

**Problem:** `main.rs:345-347` — `HostResources`/`Stack` live on `main`'s
stack. This forces the app loop to be an `async {}` block (it borrows locals),
which is why the whole thing sits under one `select` at `main.rs:1006` and why
the `#[allow(clippy::large_stack_frames)]` at `:256` exists. Runner death is
now handled by software-reset (better than the old park-forever), but a reset
costs ~30 s of downtime when a supervised restart would cost ~1 s.

**Shape** (mirror demo `src/ble.rs:66-99`):

```rust
pub fn start(controller: BleController, spawner: Spawner)
    -> (&'static Stack<'static, ..>, Central<'static, ..>, &'static AdvSink)
{
    static RESOURCES: StaticCell<HostResources<..>> = StaticCell::new();
    static STACK: StaticCell<Stack<'static, ..>> = StaticCell::new();
    static SINK: StaticCell<AdvSink> = StaticCell::new();
    // trouble_host::new(controller, RESOURCES.init(..)), stack.build(),
    // spawner.spawn(host_runner(runner, sink)) — runner restarts in a loop
    // with warn! + status::set(BleDown) + 1 s delay, instead of dying.
}
```

Then the app loop becomes a real `#[embassy_executor::task] async fn
ble_supervisor(stack, central, sink) -> !`. Delete the `#[allow]` at `:256`
and the `select` at `:1006`.

### 3. Extract modules: `bsp.rs` + `ble/{mod,scan,session}.rs`

**Problem:** `main.rs` is ~1000 lines doing HAL init, radio bring-up, scan,
connect, session, teardown. None of it is reachable from tests or examples
(`firmware/src/lib.rs` exports only http/led/mdns/metrics/net/status/wdt).

- `bsp.rs`: everything from `esp_hal::init` through radio/RMT/watchdog
  construction into `struct Board { ble_controller, wifi, rng, led_channel,
  mwdt }` + `Board::init()`. One place that knows GPIO numbers and heap sizes.
  (Demo: `src/bsp.rs:56-127`; note its `&'static I2cBus` StaticCell idiom for
  shared buses.)
- `ble/mod.rs`: the consts, `type BleController`, `fn uuid`, `struct Peer`,
  `log_machine_info`.
- `ble/scan.rs`: `AdvSink` (`main.rs:119`) + the scan loop as
  `async fn find_dongle(central, sink) -> Option<Peer>`.
- `ble/session.rs`: item 1's `Session`.

`main.rs` drops to ~150 lines of wiring. Do this *with* items 1-2 (they define
the seams) but land each as its own compiling commit.

### 4. Metrics gets an owner task (or the cheap 80% variant)

**Problem:** `metrics.rs` is ambient global state mutated via free functions.
`record_round(false)` is called from 7 sites (`main.rs:417,454,460,481,488,
829,940,984`) collapsing ≥4 distinct failure causes into one `result="failed"`
label; the `set_connected(true)`/`(false)` pairing (`main.rs:496`/`:986`) is an
invariant enforced only by reading the whole file.

**Full shape:** `enum MetricsEvent { Counters{..}, Care(..), Alerts(u64),
RoundOk, RoundFailed(RoundFailure), SessionEstablished, SessionEnded, .. }`
+ `enum RoundFailure { NoDongle, ConnectFailed, ConnectTimeout, GattSetup,
SessionDied }` through a `Channel<_, MetricsEvent, 8>` into an owner task
whose `fn apply(&mut Snapshot, MetricsEvent)` is pure → move it into the lib
and unit-test it on the host. Render keeps reading the
`critical_section::Mutex` snapshot the owner republishes.

**Cheap variant if the full one feels heavy:** make the connect-attempt path a
single `async fn attempt(..) -> Result<u32, RoundFailure>` and translate to
metrics at exactly one call site. Fixes the scattered-sites problem without a
new task; the pairing invariant stays manual.

`RoundFailure` should become a Prometheus label:
`jura_ble_rounds_total{result="failed", cause="connect_timeout"}`.

### 5. `Signal` for advertisement reports

**Problem:** `AdvSink` (`main.rs:119-`) latches into a `RefCell<Option<Peer>>`
from the host-runner's *synchronous* callback while the scan loop polls
`peek()` every 100 ms (up to 200 wakeups/scan), with a hand-rolled
`MERGE_WINDOW` debounce (`main.rs:40,389`). The RefCell is safe only because
both sides run on one executor and no borrow crosses an await — an invariant
enforced by nothing.

**Shape:** keep the merge logic callback-local, but commit via
`Signal<CriticalSectionRawMutex, Peer>`; the scan loop becomes
`with_timeout(SCAN_TIMEOUT, sink.wait()).await` (+ one `Timer::after
(MERGE_WINDOW)` race once the first half arrives, if both halves are wanted).

### 6. Exponential backoff for BLE retry

Six flat `Timer::after(RETRY_INTERVAL)` sites (`main.rs:418,455,461,482,489,
1002`). Copy the pattern from `net::connection_task` (`net.rs` — 1 s → 30 s
cap, reset on success): initial 10 s → cap 120 s, reset after a session that
produced ≥1 successful refresh. Folds naturally into item 4's single
`attempt()` if that lands first.

### 7. HTTP: shorten the body-mutex hold — **done**

**Problem:** the single `BODY` buffer is locked in `serve_metrics` across
`initiate_response().await` *and* `write_all().await`. Body (~9.4 KiB measured)
> TX buffer (2 KiB), so `write_all` blocks on the TCP window; and `WithTimeout`
is *per operation*, so a client that drains a few bytes per window renews it
forever and holds the lock against the other two workers indefinitely — not
just for `IO_TIMEOUT_MS`.

**Resolved** by option (b): the shared buffer stays (per-worker buffers are
24 KiB of `.bss` for a 9.4 KiB body) and the whole response phase runs under a
`RESPONSE_TIMEOUT` = 10 s `with_timeout`, after which the lock is released and
the connection dropped with `IncompleteBody`.

The same change moved `wdt::stamp_http` off the request path: it is stamped by
a `Heartbeat` acceptor wrapper on every completed `accept()`, timeouts
included, so "the server is up and accepting" is what the watchdog watches
rather than "somebody scraped us in the last 90 s".

### 8. Misc (fold into whichever step touches the file)

- `Rng::new()` constructed in 3 places (`main.rs`, `mdns.rs`, `net.rs`) →
  construct once in `bsp.rs`, pass handles.
- Link watcher polls connection state every 200 ms (grep `from_millis(200)` in
  main.rs) → check whether trouble-host 0.6 exposes an awaitable disconnect
  event; else 1 s is plenty.
- `stats::counters()` is validate-then-iterate by convention
  (`jura-protocol/src/stats.rs`) — if step 1 rearranges callers, consider a
  `ValidatedBlob` newtype so the type system enforces the order.
- Move `log_address` (main.rs, near the top) into `net.rs`.

---

## Suggested landing order

Each step must compile + pass clippy/tests on its own; flash and soak-test
(watch `jura_stats_rejected_total`, `jura_ble_rounds_total`, LED behavior)
after steps 1-2 before continuing.

| order | item | size | risk |
|---|---|---|---|
| 1 | #1 session error containment | M | low — pure restructuring of one region |
| 2 | #2 statics + supervised runner | S | medium — touches lifetimes; demo is the map |
| 3 | #3 module extraction | M | low — mechanical moves |
| 4 | #6 backoff | S | low |
| 5 | #4 metrics owner (or cheap variant) | M | low |
| 6 | #5 adv Signal | S | low |
| 7 | #7 http mutex | S | low |

## Reference material

- Demo repo: `~/Documents/esp32c3-devkit-demo` — read `src/led.rs` (actor
  loop + scheduler), `src/ble.rs` (statics + runner task), `src/bsp.rs`,
  `src/main.rs` (37-line main, `select3` composition).
- `docs/archive/RESEARCH.md` — protocol ground truth; `OTA.md` — OTA feasibility notes
  (candidate follow-on after this refactor).
- Protocol invariants the refactor must not break: two-phase 0x0E readiness
  poll, alternating lifetime/maintenance queries, length validation before
  parse, sanity window in `metrics::publish`, heartbeat cadence (~6 s), and
  the `wdt::stamp_ble()` placement right after the session's main
  `Timer::at(wake).await`.
