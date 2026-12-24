# Firmware architecture plan

How to make the firmware's subsystems more independent without changing what the board does. It maps today's couplings, sets the target shape, and lists work packages that can run in parallel.

**The plan has been carried out.** Sections 1 to 4 are the plan as written against commit `35a47aa7`: the paths and names in them are those of that tree. [Section 5](#5-as-built) records what was built, where it differs and the final numbers.

## Baseline

Measured on `35a47aa7`, default features unless stated.

| | Value | Limit |
|---|---|---|
| Host tests | 648 passed | |
| App image | 2,015,648 B | 2,097,152 B slot, 81,504 B free |
| Stack | 52,464 B | 49,152 B floor in `firmware/build.rs`, **3,312 B margin** |
| Stack, `sim` build | 51,528 B | Same floor, 2,376 B margin |
| `.bss` | 293,880 B | every byte added comes out of the stack |

## In short

- `coffee-core` is in good shape. Its problem is two oversized files, `history.rs` (3,638 lines of code and 4,250 of tests) and `render.rs`, plus three edges pointing the wrong way.
- The firmware crate holds the real coupling. `metrics` is a hub that both stores state and reads every subsystem. `status::set` silently calls the push. `ble/session/poll.rs` names each of its consumers. `ota` owns the board's restart. The TLS client owns the crypto hardware.
- The largest untested logic is the display's screen selection, a 700-line `select` loop. The BLE refresh schedule comes second.
- The plan is 14 packages in three parallel waves (7, 4, 3), then a closing pass by one agent. No new tasks and no event bus.

## 1. Before

### Subsystems and their couplings

"Calls" means a direct function call. "Watch" and the like are embassy-sync statics.

| Subsystem | Files | Uses, and through what | Used by |
|---|---|---|---|
| BLE session | `firmware/src/ble/**` | Calls `metrics::publish*`/`record_*`, `status::set`, `push::observe_alerts`, `brew::observe`, `care::observe`, `care::take_finished`, `brew::reset`/`care::reset`, `wdt` | Nobody |
| Protocol decode | `jura-protocol` | Nothing | BLE, trackers, screens |
| Brew tracker | `coffee-core/src/brew.rs`, `firmware/src/brew.rs` | `clock` | BLE and `demo`/`sim` feed it. `BREW` Watch: display. `EVENTS` channel: history |
| Care tracker | `coffee-core/src/care.rs`, `firmware/src/care.rs` | `clock`, and `brew::START_CONFIRM_POLLS` (core `care.rs`) | `CARE` Watch: display. `snapshot()`: push. `ENDS`: history. `FINISHED`: BLE |
| Machine counters | `coffee-core/src/snapshot.rs`, `firmware/src/metrics.rs` | `SNAPSHOT` mutex, `PUBLISHED` Watch | BLE and `sim` write. History, push, display and exposition read |
| History | `coffee-core/src/history.rs`, `firmware/src/history.rs` | Subscribes to `metrics` and `brew`, calls `care::take_ends`, `storage`, `clock::set_floor`, `push::note_replayed`, `push::note_written` | `summary()`: exposition, display. `with_detail()`: display, push. `flush_shutdown()`: `ota` |
| Flash rings | `firmware/src/storage/**` | Nothing upward | History writes. Push scans. Exposition and display read health |
| Push | `coffee-core/src/push/**`, `firmware/src/push/**` | `storage::Rings`, `history::with_detail`, `metrics::snapshot`/`boot_count`, `care::snapshot`, `config`, `clock`, `scratch` | `status::set`, BLE and history call into it. Exposition calls `render_metrics` |
| Exposition | `coffee-core/src/render.rs`, `firmware/src/metrics.rs` | Calls `clock`, `ota`, `storage`, `net`, `brew`, `care`, `history`, `push`, `push::tls::hw::report` | `http/scrape.rs` |
| HTTP server | `firmware/src/http/**` | `config`, `ota`, `metrics::render`, `scratch`, `wdt` | `provisioning` borrows its responder. `ota` polls `is_listening()`. `net.rs` reads its socket count |
| Provisioning | `firmware/src/provisioning.rs`, `net/ap.rs` | `http` helpers, `config`, `ota::request_reset` | `net/ap.rs` reads its socket count |
| Display | `firmware/src/display/**`, `coffee-screens` | Watches of `metrics`, `clock`, `status`, `nfc`, `net`, `brew`, `care`, the `button` channel; `data.rs` also calls `history`, `storage`, `ota`, `config` | `nfc` watches `display::Screen` |
| NFC | `firmware/src/nfc.rs`, `coffee-core/src/reader.rs` | `display::screens()` for poll pacing | `STATE` Watch: display |
| Network | `firmware/src/net/**` | `config`, `status::set`, `ota::request_reset`, socket counts | Four accessors over one sample: `rssi_dbm`, `ip_v4`, `ipv6_state`, `net_info` (`net/link.rs`) |
| Clock | `coffee-core/src/{clock,time}.rs`, `firmware/src/clock.rs` | The network stack | Almost everyone. A leaf in practice |
| Config | `firmware/src/config.rs` | `storage` partition types | `net`, `http`, `push`, `display`, `provisioning` |
| OTA | `firmware/src/ota.rs` | `storage`, `http::is_listening`, `history::flush_shutdown`, `push::tls::hw::sha::Sha256` | `http`, and `net`/`provisioning` only for the restart |
| Status LED | `firmware/src/{status,led}.rs` | `status::set` calls `push::observe_status` | BLE, net and main write |

### What is wrong

1. **`metrics` is three modules.** It holds the machine's counters, the boot count and reset reason, and the exposition. The first two are read by everyone and the third reads everyone, which gives the cycles `metrics` ↔ `history` and `metrics` ↔ `push`.
2. **Hidden fan-out.** `status::set` looks like a leaf and calls the push. The status poll in `ble/session/poll.rs` calls four consumers by name. `sim` repeats a subset, so it exercises neither the push signals nor the care tracker.
3. **Push depends on the 18 KiB aggregate to date a record.** `History::date_record` needs only the boot anchors, a table of 8 small entries, about 130 B. The push holds the `DETAIL` lock while it encodes a batch to get at them.
4. **Shared services live inside one user.** Restart is in `ota` and used by `net`, `http` and `provisioning`. The crypto accelerators are in `push::tls::hw` and used by `ota`. HTTP response helpers are in the metrics server and used by the setup portal.
5. **Core edges pointing the wrong way.** `status` knows the push vocabulary (`SystemStatus::pushed`). `push` depends on `history`. `render.rs` defines types that are not rendering: `BufWriter`, `NetInfo`, `Ipv6`, `Replay`, `PushFailure`.
6. **Pure logic without host tests.** The display loop (`display::run`), `ble/session/schedule.rs`, the alert-edge rules in `ble/session/poll.rs`, the round backoff in `ble/app.rs`, the config table and validation (`check`, `is_dns_label`, `describe`), request parsing (`http/routes.rs`, `http/settings.rs`) and form parsing (`provisioning.rs`).
7. **Duplicates.**
   - Progress payload builders in `sim.rs` and `demo.rs`.
   - Two `Ring` enums: `storage::rings::Ring` and core `record::Ring`.
   - `CareKind`/`CareStep` in `coffee-screens/src/view.rs` and `care::{Kind, Step}` in core, with a mapping in `display/data.rs`.
   - The literal `[u16; 6]` beside `CARE_KINDS` (`snapshot.rs`, firmware `metrics.rs`).

`History::replayed_event` and `BrewEvent::synthetic` have no callers outside tests at this commit. Check again after the feature work, then delete them if that still holds.

### How the budgets shape the design

- Every task's future is a static in `.bss`. A new task, a longer-lived buffer or a value held across an `await` costs stack margin.
- `History` (18,440 B) and `SCRATCH` (16,912 B) can exist only once. Access is by closure or lock, never by copy.
- Each extra `write(batch).await` site costs about 630 B, so `history::run` has a single one. Keep that.
- Release builds use fat LTO with one codegen unit. Moving code between modules or crates is close to free.
- `/metrics` output and the push body have fixed-size buffers. This plan changes neither.

## 2. Target

```text
 leaves     clock  config  storage  machine  boot  crypto  wdt  scratch
               ^       ^       ^        ^
 domain     brew   care   history   nfc   net   push   ota
               ^       ^       ^        ^
 fan-out    observe  (what the machine, the BLE link and the rings report)
               ^
 sources    ble   sim   net (status only)

 edges      display   exposition   http   provisioning   led     
 wiring     bin/main.rs   restart
```

An arrow means "is used by the row below". The edges read the domain modules' published state. Five rules:

1. **Leaves know nobody.** `status` becomes a leaf too.
2. **Domain modules do not call each other's inputs.** They read published state: a Watch, or a `snapshot()` returning a `Copy` value.
3. **`observe` is the only fan-out.** It is plain synchronous functions, one per kind of fact, listing the consumers in order. Sources call `observe`, never a consumer. The scripted demo is the exception: it holds a lease on the brew tracker and must reach nothing else.
4. **Edges read published state.** `http` and `provisioning` may also send commands to `config`, `ota` and `restart`. `exposition` is the only module that may read every subsystem.
5. **Decisions live in host-tested crates.** A firmware module owns statics, tasks, I/O and log lines.

| Module | Owns | May depend on |
|---|---|---|
| `machine` (from `metrics`) | `SNAPSHOT`, `PUBLISHED`, `GENERATION` | core `snapshot` |
| `boot` (from `metrics`) | Boot counter, reset reason | `retained`, esp-hal |
| `retained` | The first words of RTC memory: boot counter, clock anchor | core `retained`, esp-hal |
| `logs` | The defmt logger, and the log ring in the rest of RTC memory | core `log_ring`, esp-println |
| `memory` | Stack paint and heap low-water marks | esp-hal, `esp_alloc` |
| `exposition` (what remains of `metrics`) | Building `Diagnostics` and calling `render` | Everything, read-only |
| `observe` (new) | Order of delivery, no state | `machine`, `brew`, `care`, `push`, `status` |
| `restart` (from `ota`) | `RESET`, `request_reset`, `rebooter` | `history::flush_shutdown` |
| `crypto` (from `push::tls::hw`) | SHA, AES, ECC and RSA drivers, self-test, report | esp-hal, `wdt` |
| `history` | The aggregate and the single write site | `machine`, `brew`, `care`, `storage`, `clock`, `observe` |
| `push` | Delivery, ledger, signals | `storage`, `config`, `clock`, `machine`, `boot`, `crypto`, `care::snapshot`, `history::anchors()` |
| `nfc` | The reader and its poll rate | `clock` |
| `display` | The panel, drawing, arming timers | Published state, plus `nfc::set_foreground` |

The seam, in full:

```rust
// firmware/src/observe.rs
pub fn status(status: SystemStatus);
pub fn alerts(mask: u64);
pub fn sample(mask: u64, progress: Option<&BrewProgress>);
pub fn disconnected();                 // connected flag, then both tracker resets
pub fn record_replayed(ring: Ring, view: RecordView<'_>);
pub fn record_written(record: &Record<'_>);
```

`alerts` and `sample` are separate because the session awaits the PROGRESS read between them. Merging them would hold alerts back by a BLE round trip, or lose them when that read fails and the `?` returns.

## 3. Work packages

### Rules for every package

- Behaviour does not change: same log meaning, same `/metrics` bytes, same flash records, same push bodies. Commit moves separately from edits.
- Host-tested logic gets tests in the same package. Before moving a decision, write down its current behaviour as tests. If it looks like a bug, report it and keep it.
- When a symbol moves, leave `pub use` at the old path. Callers outside the package's files stay untouched, and wave 4 removes the re-exports. This is what keeps the file lists disjoint.
- `coffee-core/src/lib.rs` and `firmware/src/lib.rs` are the only files several packages may touch, for one `mod` line each. Resolve that conflict by keeping both lines.
- Verify with:

  ```sh
  cargo fmt --all --check
  cargo clippy --workspace --exclude firmware --all-targets -- -D warnings
  cargo test --workspace --exclude firmware
  cd firmware && cargo clippy --release -- -D warnings && cargo build --release
  ```

  Packages touching `sim.rs`, `demo.rs`, `ble` or `observe` also build with `--features sim`; `demo` is part of the default build. `crypto` also builds with `--features crypto-selftest`. Report test count, image size and the `.stack` section from `llvm-size -A`.
- Acceptance: no test lost, stack margin no lower than the reference. A drop up to 200 B needs an explanation. Beyond that, stop and report.

### Wave 1: extractions (7 in parallel)

| # | Package | Files it owns | Size | Model |
|---|---|---|---|---|
| 1A | Split `history.rs` | `coffee-core/src/history.rs` → `history/` | M | opus |
| 1B | Split `render.rs` | `coffee-core/src/render.rs`, `push/{arena,metrics}.rs`, new `text.rs`, `netinfo.rs` | M | sonnet |
| 1C | One PROGRESS encoder | `jura-protocol/src/progress.rs`, `firmware/src/{sim,demo}.rs` | S | sonnet |
| 1D | `crypto` and `restart` | `firmware/src/push/tls.rs`, `push/tls/**`, `ota.rs`, new `crypto/`, `restart.rs` | M | sonnet |
| 1E | Config rules to core | `firmware/src/config.rs`, new `coffee-core/src/config.rs` | M | sonnet |
| 1F | HTTP and form parsing to core | `firmware/src/http.rs`, `http/**`, `provisioning.rs`, `net.rs`, `net/ap.rs`, `coffee-core/src/setup.rs`, new `coffee-core/src/request.rs` | M | opus |
| 1G | BLE policy to core | `firmware/src/ble/**`, new `coffee-core/src/session.rs` | M | opus |

**1A. Split `history.rs`.** Move only, then fix visibility with `pub(super)`. `History` stays one struct with several `impl` blocks. Suggested lines:

| New file | Content |
|---|---|
| `mod.rs` | Module docs, shared constants, `History` and its accessors, `on_publish`, `on_boundary`, `on_clock_sync`, `on_shutdown`, re-exports |
| `containers.rs` | `Recent`, `CounterSet`, `DeltaSet` |
| `now.rs` | `Now`, `stamp_at`, `end_secs_at` |
| `detail.rs` | `TickerEntry`, windows, `CareState`, `Records`, `WeekdayStat`, `Detail` |
| `summary.rs` | `Summary`, `summary()` and `volume_on` |
| `batch.rs` | `Batch` and pending records, `baseline_record` |
| `live.rs` | `on_brew`, `Unreconciled`, `Movement`, event emission, `credit` |
| `coverage.rs` | `observation_gap` to `bucket_instant` |
| `care.rs` | `CareDone`, `on_care_done`, `fold_care` |
| `replay.rs` | `ReplayKey`, `Deferred`, `replay_record`, `finish_replay`, internals, `replay_duplicate` |
| `anchors.rs` | `BootAnchor` becomes a public `BootAnchors` holding the table and its cursor, with `register`, `unix` (from `replay_unix`) and `date_record`. `Precision` goes with it |
| `tests/` | `harness.rs` with `Machine` and `Bridge`, then one file per section comment already in the module: `budget`, `live`, `timing`, `coverage`, `plausibility`, `typical`, `care`, `replay`, `containers` |

- `History` delegates `date_record` to `BootAnchors`, so callers do not change here. 2C uses the new type.
- Risk: the all-zero `const` initialiser must stay all-zero, or the linker moves 18 KiB from `.bss` to `.data` and flash. The budget test guards the size and checks this.
- Verify: 82 history tests before and after, and `size_of` budgets unchanged.

**1B. Split `render.rs`.** `BufWriter` to `text.rs`. `Ipv6`, `IpInfo`, `WifiInfo`, `NetInfo` to `netinfo.rs`. `PushFailure` to `push/metrics.rs`. Then split `render_into` into one function per family group, in the same order.

- `push/metrics.rs` and `push/arena.rs` stop importing `render`, except for `BODY_LEN`.
- Risk: a reordered or altered line. Before splitting, add a test that pins the complete body for one full and one empty `Diagnostics`.

**1C. One PROGRESS encoder.** Add `progress::encode` beside the decoder, with round-trip tests, and use it in `sim.rs` and `demo.rs`. The two scripts stay separate because they serve different purposes. Proposal 8 touches `progress.rs`, so its layout facts must already be merged.

**1D. `crypto` and `restart`.** Move `push/tls/hw/**` to `crypto/`. Move `RESET`, `request_reset`, `rebooter` and `RESET_DELAY` to `restart.rs`. Leave re-exports at both old paths so `main.rs`, `http`, `net` and `metrics.rs` are untouched.

- `self_test` keeps its direct `software_reset()`: a failed trial must not wait for a flush.
- Risk: `#[ram]` or linker attributes lost in the move. Check that `selftest` still builds behind its feature and the image size is within a few hundred bytes.

**1E. Config rules to core.** Move `Key`, its table, `check`, `is_dns_label` and `describe`. The firmware keeps `Store`, `ACTIVE` and flash access.

- Risk: key ids are a flash format, and ids 4 and 5 are reserved. Pin every id in a test. Never let `Debug` print a secret.

**1F. HTTP and form parsing to core.** Move `strip_query`, `bearer_matches`, `content_length`, the `POST /config` parser (`http/settings.rs`), and form collection (`provisioning.rs`). Shared responder code (`Response`, `respond`, `refuse`, `Heartbeat`) moves out of the metrics server's namespace into `http/toolkit.rs`.

- Both socket counts move to `net.rs`, next to the sum they feed in `net.rs`. `http` and `provisioning` read them, which removes both cycles.
- Risk: `bearer_matches` must keep its constant-time comparison. Error statuses and bodies must not change. Test each refusal.

**1G. BLE policy to core.** Put these in `coffee_core::session`, on `Uptime` and plain milliseconds:

- `Schedule` (all of `ble/session/schedule.rs`): coalescing, stagger, backoff;
- the settling window and edge rules from `ble/session/poll.rs`, as `AlertWatch::observe(mask, now) -> Option<Trusted { rising }>`, plus which refreshes `rising` asks for;
- the retry backoff in `ble/app.rs`.

The session keeps every GATT call and every `await`. Risk: this is the least observable code without the machine, and proposals 1 and 4 have just changed it. Tests must cover: the first trusted read is only a baseline, an event never delays an earlier deadline, and a failed refresh backs off. Check that the session future does not grow (`ble::app::run::POOL` is 2,280 B).

### Wave 2: seams (4 in parallel)

| # | Package | Files it owns | Size | Model |
|---|---|---|---|---|
| 2A | Split `metrics` | `firmware/src/metrics.rs`, new `machine.rs`, `boot.rs`, `exposition.rs`, `coffee-core/src/snapshot.rs` | S | sonnet |
| 2B | `observe` seam | new `firmware/src/observe.rs`, `status.rs`, `ble/**`, `sim.rs`, `net/link.rs`, `net/stack.rs`, `bin/main.rs` | M | opus |
| 2C | Push without `History` | `coffee-core/src/{push,status}.rs`, `push/signal.rs`, `history/anchors.rs`, `firmware/src/{push,history}.rs` | M | opus |
| 2D | Display director | `firmware/src/display.rs`, `display/{screen,schedule}.rs`, `nfc.rs`, new `coffee-screens/src/director.rs` | L | opus |

**2A. Split `metrics`.** The machine counters go to `machine.rs`, the boot count and reset reason to `boot.rs`, the `/metrics` glue to `exposition.rs`. `metrics.rs` is left as re-exports. Replace `[u16; 6]` with `CARE_KINDS`. Risk: `BOOT_COUNT` and its magic are RTC-persistent, so keep the section attribute and check `.rtc_fast.persistent` is still 20 B.

**2B. `observe` seam.** Add `status`, `alerts`, `sample` and `disconnected` (the session teardown in `ble/app.rs`). Remove the push call from `status::set`, and replace the eleven `status::set` call sites (`grep 'status::set('`).

- Preserve order: counters before push for alerts, brew before care for a sample. `care::take_finished` stays a return path to the session, called after `sample`.
- `sim` currently feeds neither push alerts nor care. Moving it to the seam changes simulator behaviour, so say so in the commit. Build the simulator and confirm it still clears the stack floor: its margin is 2,376 B. If push must stay silent in a simulator, gate that in `observe`.
- Risk: a missed call site means a missing push signal. After the change, `push::observe_*` must have callers only in `observe.rs`.

**2C. Push without `History`.** `EventItem::date` takes `&BootAnchors`. `history::anchors().await` returns a copy, about 130 B, taken and dropped between awaits. The push then prepares its batch without holding `DETAIL`. Move `SystemStatus::pushed` into `push/signal.rs` as `PushedStatus::of(status, programme)`.

- Risk: the copy must not live across an `await`, or it lands in `push::run`'s future. Dating a batch from a snapshot is equivalent because anchors change only at replay and on a clock sync.
- Verify: the existing push tests, and `history::with_detail` no longer used by `push.rs`. If proposal 5 or 6 added another use, extend the narrow accessor and do not bring the lock back.

**2D. Display director.** The largest gain in testable behaviour, and the riskiest package. Extract a `Director` holding the locals of `run` that decide things: `screen`, `return_at`, `brew`, `brew_leave`, `dismissed`, `programme`, `care_since`, `care_dismissed`, `seen`, `held`, `last_*`, `armed`, and the refresh-hygiene counters.

```rust
pub enum Input { Publish, Scan(..), Provisioning(..), Brew(..), Care(..), Status(..), Clock, Button, Deadline }
impl Director {
    pub fn on(&mut self, input: Input, now: Uptime) -> Effects;   // screen changed, attention
    pub fn wake_at(&self) -> Uptime;
    pub fn plan(&mut self, now: Uptime) -> Option<Paint>;         // which refresh to use
    pub fn painted(&mut self, paint: Paint, outcome: Outcome, now: Uptime);
}
```

- `run` keeps the frames, the `select`, view building, the panel and its error handling. The director never touches a frame.
- Do it in three commits: pure helpers (`arm`, `redraw_debounce`, `Screen::next`, `home`, `mode_of`, `badge_worthy`), then screen precedence and dismissal, then refresh hygiene. Stop after any commit that is not clearly equivalent; each stands alone.
- `nfc` gets `set_foreground(bool)` and its own signal. The display calls it on a screen change, and `nfc.rs` stops importing `display::Screen`. The signal must wake the reader immediately, as the Watch does today.
- Risk: panel ghosting or a screen that does not come back, neither visible in host tests. Tests must cover each precedence pair (provisioning, care, brew, NFC), the two-poll alert hold, automatic return, and a full refresh forced by count and by age. Run the real board for a day before calling it done.

### Wave 3: consolidation (3 in parallel)

| # | Package | Files it owns | Size | Model |
|---|---|---|---|---|
| 3A | View building to `coffee-screens` | `firmware/src/display/data.rs`, `coffee-screens/src/{view,care,fixtures}.rs` and scenes, `coffee-preview` | M | opus |
| 3B | Ring type and record hooks | `firmware/src/storage/**`, `history.rs`, `push.rs`, `observe.rs`, `coffee-core/src/record.rs` | M | opus |
| 3C | One network sample | `firmware/src/net/link.rs`, `exposition.rs` | S | sonnet |

**3A.** `build_dashboard` (`display/data.rs`) becomes a pure `view::dashboard(&Summary, &Detail, ..)`, called inside the `with_detail` closure so nothing is copied. Screens use `care::{Kind, Step}` directly, and `CareKind`/`CareStep` go. Verify: preview images are byte-identical before and after.

**3B.** Delete `storage::rings::Ring`. The flash layout becomes a private table in `storage`, indexed by core's `Ring`. `history::replay` and the history task's write site call `observe::record_replayed` and `observe::record_written`. Risk: **the offsets and sizes are a flash format.** Pin every ring's base, size and identity bytes as compile-time assertions before the change. Keep the single `write` call site.

**3C.** One mutex holds one `NetInfo` plus RSSI, written once per sample. `rssi_dbm()` and `net_info()` keep their signatures, so 3A is unaffected. Remove `ip_v4()`, which has no callers, and fold `ipv6_state()` into the sample. Risk: a reader seeing fields from two samples today would now see one, which is an improvement but may shift a scrape by one sample.

### Wave 4: closing pass (one agent, alone)

Size S, sonnet. It touches many files, so nothing else runs beside it.

1. Remove every re-export left by waves 1-3 and update callers.
2. Add `scripts/check-layers.py` to CI. It reads `use crate::` paths and fails on an edge the target table forbids: a leaf importing a domain module, anything but `observe` calling `push::observe_*`, anything but `exposition` importing more than the table allows. A short script is enough, and without it the couplings return.
3. Update `README.md` and `DISPLAY.md` where they name moved modules.
4. Delete the unused `replayed_event` and `synthetic` if still unused.
5. Record final test count, image size and stack margin here.

### If there is less time

Do 1A, 1D, 2A, 2B and 2C. They remove every cycle except display ↔ NFC and the socket counts. Then 1G for its tests. 2D is worth the most in the long run but should not be rushed.

2B depends on 1C and 1G. 2C depends on 1A. 2A has no real dependency on wave 1. 3B depends on 2B and 2C. 3C depends on 2A and 2B.

## 4. What not to do

- **No general event bus.** A `PubSubChannel` for everything costs `.bss` for each slot and subscriber, and it either blocks or drops. The BLE session must do neither. A Watch keeps only the latest value, which is wrong for events. Direct calls in `observe` cost nothing and have a readable order.
- **No new tasks** to decouple modules. Each future is permanent `.bss`.
- **No `dyn` or generic subsystems.** There is one board, one machine and one of each service. Traits are justified where a host test needs a fake, as in the push's `Connection`.
- **No context struct** carrying every handle through every function. The statics are private to their modules, which is the encapsulation needed.
- **No crate per subsystem.** Modules plus the layer check give the same guarantee with less ceremony.
- **No second copy of `History` or `SCRATCH`,** and no double buffering. Keep closures and locks.
- **Do not merge the brew and care trackers.** Their adapters look alike, but their end conditions differ and both are tuned to observed machine behaviour.
- **Do not merge the metrics server and the setup portal.** They run on different interfaces, with different limits and lifetimes. Share helpers only.
- **Do not merge the BLE and push backoffs.** Both are a few lines and answer different failures.
- **Do not table-drive the watchdog heartbeats.** It would touch every task to save a few lines.
- **No format changes:** flash records, ring layout, config key ids, push JSON, metric names.
- **No size work.** Report the numbers and act only when a limit is hit.

## Not verified

- Nothing here was tried on the board. Host tests cannot see BLE timing, panel ghosting or radio coexistence, so 1G, 2B and 2D need a run on the real machine.
- File lists assume the feature work stays in the files its proposals name. Re-check the wave tables against the merged tree before starting.

## 5. As built

All packages of waves 1 to 3 and the closing pass are merged, together with the feature work that ran alongside them. Nothing has been flashed or run against the machine.

### Packages

| Package | State | Where it ended up |
|---|---|---|
| 1A | Done | `coffee-core/src/history/`: `anchors`, `batch`, `care`, `containers`, `coverage`, `detail`, `live`, `now`, `replay`, `summary`, and `testing` |
| 1B | Done | `coffee-core/src/{render,netinfo,text}.rs`, `push/metrics.rs` |
| 1C | Done | `jura_protocol::progress::encode` |
| 1D | Done | `firmware/src/crypto/`, `firmware/src/restart.rs` |
| 1E | Done | `coffee-core/src/config.rs` |
| 1F | Done | `coffee-core/src/{request,setup}.rs`, `firmware/src/http/toolkit.rs`, socket counts in `net.rs` |
| 1G | Done | `coffee-core/src/session.rs` |
| 2A | Done | `firmware/src/{machine,boot,exposition}.rs` |
| 2B | Done | `firmware/src/observe.rs`, its order pinned by `coffee-core/tests/observe.rs` |
| 2C | Done | `history::anchors()`, `push::signal::PushedStatus::of` |
| 2D | Done | `coffee-screens/src/{director,glass}.rs` |
| 3A | Done | `View::new` and `View::fill` in `coffee-screens/src/view.rs` |
| 3B | Done | `coffee-core/src/layout.rs`, `observe::record_replayed` and `record_written` |
| 3C | Done | `net::Sample` in `net/link.rs` |
| 4 | Done | Re-exports removed, `scripts/check-layers.py` in CI, docs updated |

### Where it differs from the plan

- `BootAnchors` and `Precision` live at the crate top level, in `coffee-core/src/anchors.rs`. `history/anchors.rs` holds what `History` does with them.
- `history::anchors()` is a plain function over its own critical-section static, which the history task writes. Dating a batch takes no `DETAIL` lock and no `await`.
- `push` also reads `brew::snapshot()`, `net::rssi_dbm()` and the `SystemStatus` type.
- `observe` has `status`, `connected`, `disconnected`, `alerts`, `sample`, `settling`, `record_replayed`, `record_written` and `synthetic`. `status` calls `status::set`. `synthetic` is the simulator's poll and reaches neither the push nor the care tracker.
- The display is two types. `Director` decides the screen and the redraw deadline (`on`, `wake_at`, `poll_due`, `go_home`). `Glass` decides the refresh: unchanged, windowed, quiet or flashing.
- The ring layout is a table in `coffee_core::layout`, not a private one in `storage`, so that `tools/stats-dump` reads the same one.
- The history tests sit beside the code they test, with the shared harness in `history/testing.rs`.
- `crypto` also holds `ecdsa`, `rsa_verify` and the software fallback `soft`. `push/tls/rsa.rs` only implements the rustls trait.
- `metrics.rs` is gone, so callers name `machine`, `boot` or `exposition`.
- `replayed_event` moved into the history test harness and `BrewEvent::synthetic` is compiled for tests only.
- The layer check also covers `coffee-core`, and narrows `push` to `history::anchors` and `render::BODY_LEN`.

### Final numbers

| | Default | `sim` | `crypto-selftest` |
|---|---|---|---|
| App image | 2,031,344 B (65,808 B free) | 2,035,040 B | 2,052,576 B |
| Stack | 52,912 B (3,760 B margin) | 51,952 B (2,800 B margin) | 52,624 B (3,472 B margin) |
| `.bss` | 292,232 B | 293,152 B | 292,240 B |

893 host tests, and 13 in `tools/tls-proof`. `.rtc_fast.persistent` is 20 B. The closing pass changed none of these figures. Against the baseline above, which predates the feature work, the default image grew by 15,696 B and the stack by 448 B.

### Left open

- 1G, 2B and 2D need a run on the real machine, and 2D a day on the panel.
- CI builds the firmware with default features only, so `sim` and `crypto-selftest` are checked by hand.
