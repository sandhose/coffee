# coffee-log

A Cloudflare Worker with a D1 database that stores every brew, care event and
alert/status transition the board reports, the machine's own counters once
a day, and how much of its service intervals it says are used up. Deployed at
`https://coffee-log.sandhose.workers.dev`.

The board pushes batches to `POST /v1/events`. The backend keeps the delivery
cursor: every response names the last event the board delivered for the
machine, and the board replays its flash ring from the record after it.

## Authentication

Every request carries `Authorization: Bearer <token>`. There are two tokens,
both Worker secrets:

| Secret         | Used by        | Endpoints                                        |
|----------------|----------------|--------------------------------------------------|
| `DEVICE_TOKEN` | the board      | `POST /v1/events`, `GET /v1/cursor`, `POST /v1/snapshots`, `GET /v1/snapshots/cursor`, `POST /v1/readings` |
| `READ_TOKEN`   | humans/scripts | `GET /v1/events`, `GET /v1/daily`, `GET /v1/signals` |

Neither token works on the other's endpoints. A token is 1 to 512 printable
ASCII characters. The token check runs before the body is read.

## Delivery contract

| Status | Meaning for the board |
|--------|-----------------------|
| `2xx`  | Acked. Every item in the batch is stored, either now or by an earlier push. |
| `400`, `413` | The batch will never be accepted as sent. Do not retry it unchanged: find the bad item, drop it alone and count it. |
| other `4xx` | The board is misconfigured, or should slow down (`408`, `429`). Keep the batch and retry it later. |
| `5xx`, timeout, connection error | Nothing is known. Retry the same batch later. Retrying is always safe: ingestion is idempotent. |

A batch is atomic: if it is rejected, nothing from it is stored and the
cursor does not move. A board that re-reads the cursor after dropping an item
gets the same answer as before it, so it must keep its replay position locally
and step past that item.

The board sends a refused batch again in smaller pieces and drops only an item
that was refused alone. After three drops in a row it doubts the backend rather
than the items: it waits 30 minutes between tries and drops one more item every
16 refusals.

Error bodies (all non-2xx) look like this:

```json
{"error":"out_of_range","message":"TIME_VALID stamp before 2024-01-01","at":"events[0].t"}
```

`at` is the path of the first problem, events before signals. The board reads
two things from a `400` to `POST /v1/events`, so keep their form and the
compact JSON:

- `"at":"events[3]…"` or `"at":"signals[0]…"` says which item to isolate. Without
  it the board halves the batch until it finds the item.
- `"error":"unknown_field"` with `at` ending in `.raw`, `.raw2` or `.target` makes
  it send the batch again without those three keys. The rows are stored without
  them.

| Status | `error` | Cause |
|--------|---------|-------|
| 400 | `bad_json` | Empty body, invalid UTF-8 or invalid JSON |
| 400 | `bad_type` | Wrong JSON type (for example a string where an integer goes, a non-integer number, or `1` where a boolean goes) |
| 400 | `missing_field` | Required field missing (`at` names it) |
| 400 | `unknown_field` | A field this API does not define. Unknown fields are rejected, not ignored. |
| 400 | `out_of_range` | Integer outside its range (see the tables below) |
| 400 | `too_many` | More than 256 events or 64 signals |
| 400 | `bad_dating` | An event with `at` but no `exact`, or `exact` but no `at` |
| 400 | `bad_signal` | A signal with both or neither of `alert` and `status` |
| 400 | `empty_batch` | No events and no signals |
| 401 | `unauthorized` | Missing, malformed or wrong token |
| 404 | `not_found` | Unknown path |
| 405 | `method_not_allowed` | Wrong method; the `Allow` header lists the right ones |
| 413 | `too_large` | Body over 65536 bytes (checked against `Content-Length` and while reading) |
| 415 | `unsupported_media_type` | `Content-Type` is not `application/json` |
| 500 | `misconfigured` | A token secret is missing on the Worker |
| 503 | `unavailable` | Storage or internal error |

## `POST /v1/events`

```http
POST /v1/events HTTP/1.1
Host: coffee-log.sandhose.workers.dev
Authorization: Bearer <DEVICE_TOKEN>
Content-Type: application/json

{"machine":4660,
 "events":[
  {"boot":17,"flags":1,"t":29942520,"total":10234,"code":3,"n":1,"ml":115,"strength":16,"dur":31,"raw":16,"raw2":16,"target":100,"at":1796551242,"exact":true},
  {"boot":17,"flags":9,"t":29942583,"total":10235,"code":2,"n":1,"at":1796554980,"exact":false},
  {"boot":1,"flags":0,"t":4,"total":10236,"code":130,"n":1}],
 "signals":[
  {"run":3735928559,"seq":7,"boot":1,"at":1796555012,"alert":33,"on":false},
  {"run":3735928559,"seq":8,"boot":1,"status":"connected"}]}
```

Whitespace and key order don't matter. Both arrays are optional, but a batch
must contain at least one item.

### Top level

| Field     | Type             | Required | Notes |
|-----------|------------------|----------|-------|
| `machine` | integer 0..65535 | when `events` is non-empty | Machine serial (record section `0x04`). Every event in the batch belongs to this machine; start a new batch at a machine change. |
| `events`  | array, ≤ 256     | no | Events-ring records, in ring order |
| `signals` | array, ≤ 64      | no | Live-only alert/status transitions |

### Event (one Events-ring record)

The identity fields are the record's prefix and its single entry, copied as
stored. The optional fields are the record's brew detail, timing and
recipe sections, plus the board's dating of the event. Live pushes and replays send them the
same way: whatever the record holds.

| Field      | Type             | Required | Source |
|------------|------------------|----------|--------|
| `boot`     | integer 0..65535 | yes | prefix `boot_id` |
| `flags`    | integer 0..255   | yes | prefix `flags`, verbatim. Bit 0 `TIME_VALID` says how `t` is read; bit 3 `APPROX` and bit 5 `PARTIAL` (the brew was first seen already pouring or above 0 %, so `dur` is a lower bound) are shown on the read side. |
| `t`        | integer 0..2³²−1 | yes | prefix `time`: a unix minute if `TIME_VALID`, else minutes since boot. A unix minute must be ≥ 28401120 (2024-01-01); there is no upper bound. |
| `total`    | integer 0..2³²−1 | yes | prefix `total` (machine total counter as written to the record) |
| `code`     | integer 1..255   | yes | entry code: product (< `0x80`) or care code (`0x80` + maintenance kind) |
| `n`        | integer 1..255   | yes | entry delta (brews this record stands for) |
| `ml`       | integer 0..65534 | no | brew detail volume. Omit when unknown; never send `0xFFFF`. |
| `strength` | integer 0..254   | no | brew detail strength (half-bean units, summed over shots). Omit when unknown; never send `0xFF`. |
| `dur`      | integer 0..65535 | no | timing section: brew duration in seconds. With `APPROX`, the row is a brew seen to start but not to finish: `dur` and the time are estimates, and together give its real start. |
| `raw`      | integer 0..254   | no | recipe section: the machine's strength byte, undecoded. A half-bean count on single products, a marker on pairs (`0x80`). Not a strength; stored as `strength_raw`. Omit when not applicable; never send `0xFF`. |
| `raw2`     | integer 0..254   | no | recipe section: the machine's second strength byte in the brew's first sample, undecoded. On single products probably the strength stored in the recipe. Stored as `strength2_raw`. Omit when not applicable; never send `0xFF`. |
| `target`   | integer 0..65534 | no | recipe section: the target volume in the brew's first sample, for one cup of a pair or one shot of a doppio. The stored recipe size, unless `PARTIAL` is set. Stored as `target_ml`. |
| `at`       | integer 1704067200..2³²−1 | no, but with `exact` | the board's best dating of the completion, unix seconds. A clock running ahead is stored as sent; the board omits a time that does not fit, which a corrupt stamp can give. |
| `exact`    | boolean          | with `at` | `true` when `at` is to the second from a wall-clock record (`t*60` + the timing section's second); `false` when it is an estimate, e.g. an uptime stamp dated through an anchor, or a unix minute with no second |

There is no separate seconds field: an exact `at` already carries the second.

### Signal (live only)

| Field    | Type             | Required | Notes |
|----------|------------------|----------|-------|
| `run`    | integer 0..2³²−1 | yes | drawn at random by the board once per boot (hardware RNG) and kept for the whole boot |
| `seq`    | integer 0..2³²−1 | yes | per-run sequence number, assigned when the transition happens |
| `boot`   | integer 0..65535 | yes | board boot id; informational only |
| `at`     | integer 1704067200..2³²−1 | no | wall-clock unix seconds of the transition; omit when the clock is not synced |
| `alert`  | integer 0..63    | one of `alert`/`status` | alert bit index (`jura_protocol::status::alert_ef562`); the board does not send bit 13, `coffee_ready`, and sends bits 0, 1, 2, 4, 10, 33 and 34 at least once per boot even when they are clear |
| `on`     | boolean          | with `alert` | new level of that bit |
| `status` | string `[a-z][a-z0-9_]{0,31}` | one of `alert`/`status` | the board sends `booting` at once, once per boot, then `away` (no session with the machine), `machine_off` (no session because the machine switched off), `connected`, `machine_alert` (a blocking alert), `descaling`, `cleaning` and `care` (a care programme it cannot name) once each has held for 60 s, dated when it began. A running programme outranks `connected` and `machine_alert`. Any name matching the pattern is stored. |

The batch's `machine`, if present, is stored with the signal.

### Response `200`

```json
{"inserted":2,"duplicates":3,"boot":1,"clock":0,"t":4,"total":10236,"code":130}
```

The key order is fixed and every value is a non-negative integer:

| Key | Meaning |
|-----|---------|
| `inserted`   | events plus signals newly stored by this request |
| `duplicates` | events plus signals that were already stored (including repeats within the batch) |
| `boot`, `clock`, `t`, `total`, `code` | the cursor (below); present only when `machine` was sent **and** a batch with events has been accepted for it |

## `GET /v1/cursor?machine=<serial>`

```http
GET /v1/cursor?machine=4660 HTTP/1.1
Authorization: Bearer <DEVICE_TOKEN>
```

```json
{"boot":1,"clock":0,"t":4,"total":10236,"code":130}
```

When no batch with events has been accepted for that machine, the response is
`{}`. A missing or non-integer `machine` gets a `400`.

### Heartbeat

An idle board repeats this request at least every 10 minutes, with what it
knows about itself:

```http
GET /v1/cursor?machine=4660&run=3735928559&boot=17&up=86400&heap=27648&heap_min=13312&stack_min=24576&rssi=-61&fw=35a47aa7 HTTP/1.1
```

| Parameter | Type | Notes |
|-----------|------|-------|
| `run`  | integer 0..2³²−1 | the run id its signals carry. Its presence makes the request a heartbeat. |
| `boot` | integer 0..65535 | boot id |
| `up`   | integer 0..2³²−1 | seconds since boot |
| `heap` | integer 0..2³²−1 | free heap, bytes |
| `heap_min` | integer 0..2³²−1 | lowest free heap since boot, bytes |
| `stack_min` | integer 0..2³²−1 | main stack never used since boot, bytes |
| `rssi` | integer −128..0  | Wi-Fi signal strength, dBm |
| `fw`   | `[A-Za-z0-9._-]{1,64}` | firmware build id (`git describe --always --dirty`) |

All are optional. A malformed one counts as absent and unknown parameters are
ignored: the board only retries a refused heartbeat, and a silent board looks
like an outage. The answer is the cursor as above, which a heartbeat
ignores.

## Contacts and outages

`contacts` has a row per machine with `last_ms`, the time of the last
heartbeat or accepted batch that named it, and the `run`, `heap`,
`heap_min`, `stack_min` and `rssi` of the last heartbeat. A cursor read without `run` is not a contact: after a
reboot the board reads the cursor of every machine it has ever seen.
A snapshot is not one either: it may come from a machine that left long ago.

When the board is heard again after more than 25 minutes, `outages` gets a row
from its previous contact to this one. There is one board per `DEVICE_TOKEN`,
so its previous contact is the latest over all machines, and swapping the
machine is not an outage. Nothing is recorded while the last contact's row has
no `run`: firmware without heartbeats is silent whenever the machine is quiet.
An outage means the board was unreachable; it may have been running without
a network.

`board_runs` has the `boot`, `fw` and start time of every run that sent a
heartbeat. Join it to `signals` on `run`, or to `events` by time, to tell which
firmware produced a row.

`board_samples` keeps the `heap` and `rssi` of the first heartbeat of each hour,
with its `run` and time, for 90 days. It has 2160 slots, one per hour, that are
reused in turn. An hour has no sample when batches kept the board from sending a
heartbeat; that and an outage look the same here. After an outage of weeks a
slot can hold a sample older than 90 days, so select by `at_ms`.

A request that names a machine writes one `contacts` row, and at most 24
heartbeats a day write a sample. The other two statements normally write nothing.

## `POST /v1/snapshots`

One record of the board's Baseline ring: the machine's lifetime counters at
one moment. The board writes one at every local midnight, and others after a
boot or when the counters discontinue. What the counters moved by between two
snapshots, minus the brews stored in between, is what the events miss.

```http
POST /v1/snapshots HTTP/1.1
Host: coffee-log.sandhose.workers.dev
Authorization: Bearer <DEVICE_TOKEN>
Content-Type: application/json

{"machine":4660,"boot":17,"flags":1,"t":29942520,"total":10234,"at":1796551200,
 "counters":{"2":512,"3":4010},"care":[12,0,7,0,3931,0]}
```

There is one snapshot per request, and the delivery contract is that of a batch.
Ring records without counters (anchor and shutdown records) are not sent.

| Field      | Type             | Required | Source |
|------------|------------------|----------|--------|
| `machine`  | integer 0..65535 | yes | the record's machine serial |
| `boot`, `flags`, `t`, `total` | as for an event | yes | the record's prefix, verbatim |
| `at`       | integer 1704067200..2³²−1 | no | the board's dating of the record, unix seconds, to the minute; omitted for an uptime stamp without an anchor |
| `counters` | object, not empty | yes | lifetime count (0..2³²−1) by product code, a decimal string 1..127 |
| `care`     | array of 6 integers 0..65535 | no | maintenance counters, in care code order: cleaning, filter change, descaling, cappuccino rinse, coffee rinse, cappuccino clean |

The id is `(machine, boot, clock, t, total)`, with `clock` as for events. A
duplicate is ignored whole. The response names the snapshot just accepted, which
is now the machine's snapshot cursor:

```json
{"inserted":1,"duplicates":0,"boot":17,"clock":1,"t":29942520,"total":10234}
```

## `GET /v1/snapshots/cursor?machine=<serial>`

The last snapshot accepted for the machine, as `{"boot":17,"clock":1,"t":29942520,"total":10234}`,
or `{}`. The board uses it as it uses `GET /v1/cursor`, on the Baseline ring.
The two cursors are independent.

## `POST /v1/readings`

The machine's own service percentages: how much of the interval to the next
cleaning, filter change and descaling is used up. 100 is due. The board reads
them about every 20 minutes and sends a reading when a value moved, and the
first one of every boot.

```http
POST /v1/readings HTTP/1.1
Host: coffee-log.sandhose.workers.dev
Authorization: Bearer <DEVICE_TOKEN>
Content-Type: application/json

{"machine":4660,"run":3735928559,"seq":3,"at":1796551225,"total":10234,
 "wear":{"cleaning":10,"descaling":20}}
```

There is one reading per request, and the delivery contract is that of a batch.

| Field     | Type             | Required | Notes |
|-----------|------------------|----------|-------|
| `machine` | integer 0..65535 | yes | machine serial |
| `run`     | integer 0..2³²−1 | yes | the run id its signals carry |
| `seq`     | integer 0..2³²−1 | yes | per-run number of the reading, counted apart from the signals' |
| `at`      | integer 1704067200..2³²−1 | no | unix seconds of the read; omitted when the clock is not synced |
| `total`   | integer 0..2³²−1 | yes | the machine's lifetime brew counter, as last read before the percentages |
| `wear`    | object, not empty | yes | percent (0..254) by service: `cleaning`, `filter_change`, `descaling`. A service without an interval, such as the filter when none is fitted, is left out. |

Every value becomes a row of `readings` (`kind`, `value`), with the id
`(run, seq, kind)`. A retry resends the same `run` and `seq`, and is ignored
even if it brings an `at` that the first copy lacked. A reading waits in the
board's RAM only, so a reboot loses the unsent ones. It is not a contact.

```json
{"inserted":2,"duplicates":0}
```

A board that gets a `404` from a backend without this endpoint keeps the
reading and tries again half an hour later.

## Cursor semantics

The cursor is the identity of the **last element of the `events` array of the
last accepted batch** for that machine, whether that event was inserted or was
a duplicate. It is updated in the same transaction as the insert. A rejected
batch, or a batch without events, leaves it unchanged. `clock` is
`flags & TIME_VALID ? 1 : 0` of that event.

The server does not order events. Boot ids restart on every power loss or
reflash and stamps mix uptime and wall clock, so nothing in a record orders
it. The cursor is only a pointer to a record the board itself sent last.

How the board uses it:

1. Read the cursor from the last `POST` response, or with `GET /v1/cursor`
   after a reboot.
2. Find the Events-ring record with exactly that identity: `boot`,
   `TIME_VALID` bit, `t`, `total` and `code`. Resume with the record after it,
   in ring order. If several records match, resume after the newest of them.
3. If no record matches (the cursor is `{}`, or the record has been erased
   from the ring), resend the whole ring. Every record already stored comes
   back as a duplicate.
4. Send in ring order, oldest first. Push a live event only once the backlog
   is drained. A live push moves the cursor to the newest ring record, and
   step 2 would then skip older records that were never sent.
5. Send one batch at a time and wait for its response. Two batches in flight
   race for the cursor.

## Ids

### Events

An event's id is

```
(machine, boot, clock, t, total, code)      clock = flags & TIME_VALID ? 1 : 0
```

Every part comes from the flash record, so a live push and the later replay
of the same record produce the same id, and the second one is a duplicate.
The id leaves out:

- `n`, `ml`, `strength`, `dur`, `raw`, `raw2`, `target`, `at`, `exact` and the rest of `flags`, which
  describe the event rather than identify it.

`clock` is part of the id so that uptime minute 30 and unix minute 30 are not
the same event.

**Uniqueness when boot ids repeat.** For `clock = 1`, `t` is a wall-clock
minute, so a repeated boot id doesn't matter: two records collide only if
they share machine, minute, total and code. For `clock = 0`, two power cycles
that restart at the same boot id could in principle produce the same
`(boot, uptime minute, total, code)`. But `total` is the machine's absolute
lifetime counter and never goes back, so two records with the same total and
code are the same brew, or a synthetic catch-up for that same counter value.
Merging them is correct. The one exception is a machine whose counters reset
(`EPOCH_BREAK`: swap or factory reset) and come back up to an earlier value.
That would need the same machine serial, boot id, uptime minute, total and
code again, which is not worth guarding against.

**Fill-in on duplicates.** When a duplicate brings `ml`, `strength`, `dur`,
`raw`, `raw2`, `target` or `at` that the stored row lacks, those columns are filled in. A stored value
is never overwritten, with one exception: an `exact: true` dating replaces a
stored `exact: false` one. An estimate never replaces anything, and an exact
dating never replaces another exact one. All other columns keep the first
copy.

**Firmware contract:** a live push must carry exactly the `boot`, `flags`,
`t`, `total` and `code` of the record that `History::on_brew` writes for that
brew, not values recomputed from the `BrewEvent`. In particular, `t` is
`floor(at_unix / 60)` (or the uptime minute) and `total` is the estimated
total that went into the record. If they differ, the brew is stored twice.

### Signals

`(run, seq)`. `run` is random per boot because the boot id repeats after a
power loss. `seq` must never repeat within a run. A retried batch resends the
same `(run, seq)` values, and a new transition always gets a new `seq`.
Signals are not in the ring and are never replayed after a reboot, so losing
`run` at reboot is harmless.

## Dating

The identity keeps the raw stamp (`flags`, `t`) and the backend never
rewrites it. For humans, the read endpoints date an event by:

1. `at`, if the board sent one (`exact` tells to-the-second from estimated);
2. otherwise `t * 60` if `clock = 1` and it fits the range of `at` (to the minute, `exact: false`);
3. otherwise nothing: `"at": null`, counted in `undated_brews`.

A later push of the same record with an `at` dates it after the fact (see
fill-in above). Nothing orders events by `at`, so a clock running ahead
affects only what the read views show.

## Read endpoints

All of these need the `READ_TOKEN`.

`GET /v1/events?limit=50&kind=all|brew|care&machine=<serial>` returns events
newest first by dating (undated ones by arrival time). `limit` is 1..500,
default 50:

```json
{"events":[{"at":"2026-12-06T10:00:42.000Z","exact":true,"received_at":"2026-12-06T10:00:44.000Z",
  "machine":4660,"boot":17,"kind":"brew","code":3,"name":"Coffee","n":1,"approx":false,
  "partial":false,"total":10234,"volume_ml":115,"strength_beans":8,"duration_s":31,"strength_raw":16,
  "strength2_raw":16,"target_ml":100}]}
```

`exact` is `null` when `at` is `null`. Uptime-stamped rows also carry
`uptime_min`.

`GET /v1/daily?days=30&offset=60` returns per-day counts for the last `days`
days (1..366), where days start at local midnight `offset` minutes ahead of
UTC (−720..840). Only days with events are listed:

```json
{"offset_min":60,"days":[{"day":"2026-12-06","brews":4,"care":1,
  "products":{"Coffee":2,"Espresso":2,"descaling":1}}],"undated_brews":0}
```

`GET /v1/signals?limit=50` returns signals, newest received first:

```json
{"signals":[{"at":"2026-12-06T10:01:12.000Z","received_at":"2026-12-06T10:01:13.000Z",
  "boot":1,"run":3735928559,"seq":7,"machine":4660,"alert":33,"name":"decalc_alert","on":false}]}
```

## Development

`backend/` and `dashboard/` are one pnpm workspace with its lockfile at the
repository root; `pnpm install` from either installs both.

```sh
pnpm install
pnpm test                 # vitest in workerd, against a local D1 with the migrations applied
pnpm typecheck
export CF_SEND_TELEMETRY=false
pnpm exec cf auth login
# Applies to the remote database; add --local for the one `pnpm dev` uses.
pnpm run migrate
pnpm run deploy
# From the repository root: migrations, this Worker, then the dashboard.
pnpm run deploy
pnpm exec cf workers secrets update DEVICE_TOKEN --worker coffee-log --type secret_text   # and READ_TOKEN
```

### Wire fixtures

`test/fixtures/` ties this Worker to the firmware. Each side's tests run on what
the other side produced:

| File | Written by | Read by |
|------|------------|---------|
| `requests.jsonl` | `tools/push-fixtures`: one request per situation, from the firmware's own push code | `test/firmware.test.ts`, and the dashboard's `src/server/firmware.test.ts` |
| `wire-keys.json` | `tools/push-fixtures`, from `coffee-core/src/push/wire.rs`: every key the board can send, and the column and migration that store it | `test/firmware.test.ts` |
| `responses.jsonl` | `test/firmware.test.ts`: the answers to those requests, and to spoiled ones | `tools/push-fixtures/tests/responses.rs`, through the firmware's response parser |

After a change to what the board sends or to what the Worker answers, regenerate
them from the workspace root and commit the result:

```sh
cargo run -p push-fixtures                          # requests.jsonl, wire-keys.json
(cd backend && pnpm test -u)                        # responses.jsonl
cargo test -p push-fixtures
(cd dashboard && pnpm test)
```

A new key needs an entry in `wire.rs`, a case in
`tools/push-fixtures/src/corpus.rs` and a place in `src/validate.ts`; the tests
fail until all three agree. In CI nothing is regenerated: a stale file fails the
job of the side that writes it. The fixtures only cover the two sides at the same
commit, so the backend still has to be deployed before a firmware that sends a
new key.

The deployed tokens are kept in `backend/.dev.vars`, which is gitignored.
`pnpm dev` reads the same file. `.dev.vars.example` shows its format.
