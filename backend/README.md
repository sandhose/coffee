# coffee-log

A Cloudflare Worker with a D1 database that stores every brew, care event and
alert/status transition the board reports. Deployed at
`https://coffee-log.sandhose.workers.dev`.

The board pushes batches to `POST /v1/events`. The backend keeps the delivery
cursor: every response says which event is the newest one it holds for the
machine, and the board replays its flash ring from there.

## Authentication

Every request carries `Authorization: Bearer <token>`. There are two tokens,
both Worker secrets:

| Secret         | Used by        | Endpoints                                        |
|----------------|----------------|--------------------------------------------------|
| `DEVICE_TOKEN` | the board      | `POST /v1/events`, `GET /v1/cursor`              |
| `READ_TOKEN`   | humans/scripts | `GET /v1/events`, `GET /v1/daily`, `GET /v1/signals` |

Neither token works on the other's endpoints. A token is 1 to 512 printable
ASCII characters. The token check runs before the body is read.

## Delivery contract

| Status | Meaning for the board |
|--------|-----------------------|
| `2xx`  | Acked. Every event in the batch is stored, either now or by an earlier push. |
| `4xx`  | The batch will never be accepted as sent. Drop it, count it, move on. Do not retry it unchanged. |
| `5xx`, timeout, connection error | Nothing is known. Retry the same batch later. Retrying is always safe: ingestion is idempotent. |

A batch is atomic: if it is rejected, nothing from it is stored.

A `4xx` batch is not reflected in the cursor, so a board that re-reads the
cursor after a drop will resend the same records. Keep the replay position
locally and step past the dropped batch.

Error bodies (all non-2xx) look like this. The board doesn't need to parse
them:

```json
{"error":"out_of_range","message":"TIME_VALID stamp before 2024-01-01","at":"events[0].t"}
```

| Status | `error` | Cause |
|--------|---------|-------|
| 400 | `bad_json` | Empty body, invalid UTF-8 or invalid JSON |
| 400 | `bad_type` | Wrong JSON type (for example a string where an integer goes, or a non-integer number) |
| 400 | `missing_field` | Required field missing (`at` names it) |
| 400 | `unknown_field` | A field this API does not define. Unknown fields are rejected, not ignored. |
| 400 | `out_of_range` | Integer outside its range (see the tables below) |
| 400 | `too_many` | More than 256 events, 64 signals or 16 anchors |
| 400 | `bad_signal` | A signal with both or neither of `alert` and `status` |
| 400 | `empty_batch` | No events, signals or anchors |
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
  {"boot":812,"flags":1,"t":29942520,"total":10234,"code":3,"n":1,"ml":115,"strength":16,"sec":42,"dur":31},
  {"boot":812,"flags":9,"t":29942583,"total":10235,"code":2,"n":1},
  {"boot":812,"flags":1,"t":29942600,"total":10235,"code":130,"n":1}],
 "signals":[
  {"boot":812,"seq":7,"flags":1,"t":29942601,"sec":12,"alert":33,"on":false},
  {"boot":812,"seq":8,"flags":1,"t":29942601,"status":"connected"}],
 "anchors":[{"boot":812,"up":3,"unix":29942400}]}
```

Whitespace and key order don't matter. All three arrays are optional, but a
batch must contain at least one item.

### Top level

| Field     | Type           | Required | Notes |
|-----------|----------------|----------|-------|
| `machine` | integer 0..65535 | when `events` is non-empty | Machine serial (record section `0x04`). Every event in the batch belongs to this machine; start a new batch at a machine change. |
| `events`  | array, ≤ 256   | no | Events-ring records |
| `signals` | array, ≤ 64    | no | Live-only alert/status transitions |
| `anchors` | array, ≤ 16    | no | Uptime-to-unix mappings |

### Event (one Events-ring record)

The fields are the record's prefix and its single entry, copied as stored. The
four optional fields are the record's brew detail, plus two values only a live
push knows.

| Field      | Type            | Required | Source |
|------------|-----------------|----------|--------|
| `boot`     | integer 0..65535 | yes | prefix `boot_id` |
| `flags`    | integer 0..255  | yes | prefix `flags`, verbatim. Bit 0 `TIME_VALID` says how `t` is read; bit 3 `APPROX` is shown on the read side. |
| `t`        | integer 0..2³²−1 | yes | prefix `time`: a unix minute if `TIME_VALID`, else minutes since boot. A unix minute must be ≥ 28401120 (2024-01-01). |
| `total`    | integer 0..2³²−1 | yes | prefix `total` (machine total counter as written to the record) |
| `code`     | integer 1..255  | yes | entry code: product (< `0x80`) or care code (`0x80` + maintenance kind) |
| `n`        | integer 1..255  | yes | entry delta (brews this record stands for) |
| `ml`       | integer 0..65534 | no | brew detail volume. Omit when unknown; never send `0xFFFF`. |
| `strength` | integer 0..254  | no | brew detail strength (half-bean units, summed over shots). Omit when unknown; never send `0xFF`. |
| `sec`      | integer 0..59   | live only | seconds within minute `t`, on the same clock as `t` |
| `dur`      | integer 0..65535 | live only | brew duration in seconds (`BrewEvent::duration_secs`) |

### Signal (live only)

| Field    | Type             | Required | Notes |
|----------|------------------|----------|-------|
| `boot`   | integer 0..65535 | yes | board boot id |
| `seq`    | integer 0..2³²−1 | yes | per-boot sequence number, assigned when the transition happens |
| `flags`  | integer 0..255   | yes | only bit 0 (`TIME_VALID`) is read |
| `t`      | integer 0..2³²−1 | yes | same rule as events |
| `sec`    | integer 0..59    | no  | seconds within `t` |
| `alert`  | integer 0..63    | one of `alert`/`status` | alert bit index (`jura_protocol::status::alert_ef562`) |
| `on`     | boolean          | with `alert` | new level of that bit |
| `status` | string `[a-z][a-z0-9_]{0,31}` | one of `alert`/`status` | board `SystemStatus`, snake_case: `booting`, `wifi_down`, `connected`, ... |

The batch's `machine`, if present, is stored with the signal.

### Anchor

| Field  | Type             | Notes |
|--------|------------------|-------|
| `boot` | integer 0..65535 | boot whose uptime stamps this anchor dates |
| `up`   | integer 0..2³²−1 | uptime minute (the anchor record's prefix `time`) |
| `unix` | integer ≥ 28401120 | unix minute matching `up` (anchor section `0x06`) |

Send an anchor once a boot has one, e.g. alongside the first batch after the
clock syncs, or with the replay of the anchor record. The first anchor stored
for a boot wins, and later ones are ignored.

### Response `200`

```json
{"inserted":2,"duplicates":3,"boot":812,"clock":1,"t":29942600,"total":10235}
```

The key order is fixed and every value is a non-negative integer:

| Key | Meaning |
|-----|---------|
| `inserted`   | events plus signals newly stored by this request |
| `duplicates` | events plus signals that were already stored (including repeats within the batch) |
| `boot`, `clock`, `t`, `total` | the cursor (below); present only when `machine` was sent **and** the backend holds at least one event for it |

Anchors are not counted.

## `GET /v1/cursor?machine=<serial>`

```http
GET /v1/cursor?machine=4660 HTTP/1.1
Authorization: Bearer <DEVICE_TOKEN>
```

```json
{"boot":812,"clock":1,"t":29942600,"total":10235}
```

When the backend has nothing for that machine, the response is `{}`. A missing
or non-integer `machine` gets a `400`.

## Ids

### Events

An event's id is

```
(machine, boot, clock, t, total, code)      clock = flags & TIME_VALID ? 1 : 0
```

Every part comes from the flash record, so a live push and the later replay
of the same record produce the same id and the second one is a duplicate.
The id leaves out:

- `sec` and `dur`, which only a live push has;
- `n`, `ml`, `strength` and the rest of `flags`, which describe the event
  rather than identify it.

`clock` is part of the id so that uptime minute 30 and unix minute 30 are not
the same event.

When a duplicate brings `ml`, `strength`, `sec` or `dur` that the stored row
lacks (the live push landed after the replay), those columns are filled in.
Stored values are never overwritten, and the other columns keep the first
copy.

**Firmware contract:** a live push must carry exactly the `boot`, `flags`,
`t`, `total` and `code` of the record that `History::on_brew` writes for that
brew, not values recomputed from the `BrewEvent`. In particular, `t` is
`floor(at_unix / 60)` (or the uptime minute) and `total` is the estimated
total that went into the record. If they differ, the brew is stored twice.

### Signals

`(boot, seq)`. `seq` must never repeat within a boot. A retried batch resends
the same `seq` values, and a new transition always gets a new one.

## Uptime stamps

A record written before the clock synced has `TIME_VALID` clear and `t` in
minutes since boot. The backend stores it as is (`clock = 0`) and never
rewrites it, so its id stays stable. The read endpoints date it through its
boot's anchor (`unix − up + t`) when one has been received. Otherwise it is
reported with `"at": null` and counted in `undated_brews`.

## Cursor semantics

The cursor is the greatest stored event for the machine under the order

```
(boot, clock, t, total)      lexicographic, all ascending
```

This is the ring's write order: boot ids increase, uptime-stamped records in a
boot come before its clock-synced ones, minutes increase, and the total breaks
ties within a minute.

How the board uses it:

1. Read the cursor from the last `POST` response, or with `GET /v1/cursor`
   after a reboot.
2. Walk the Events ring oldest to newest. Send every record whose
   `(boot, clock, t, total)` is greater than or equal to the cursor.
   Including equal keys is deliberate: several records can share a key (a
   care event and a brew in the same minute), and the copies that are already
   stored come back as `duplicates`.
3. Send in ring order, in batches. Push live events only once the backlog is
   drained. A live event stored ahead of an older unsent record moves the
   cursor past it, and step 2 would skip that record.

## Read endpoints

All of these need the `READ_TOKEN`.

`GET /v1/events?limit=50&kind=all|brew|care&machine=<serial>` returns the
newest events first (`limit` 1..500, default 50):

```json
{"events":[{"at":"2026-12-06T10:00:42.000Z","dated_by":"clock","machine":4660,"boot":812,
  "kind":"brew","code":3,"name":"Coffee","n":1,"approx":false,"total":10234,
  "volume_ml":115,"strength_beans":8,"duration_s":31,"live":true}]}
```

`dated_by` is `"clock"`, `"anchor"` or `null` (undated). Uptime-stamped rows
also carry `uptime_min`.

`GET /v1/daily?days=30&offset=60` returns per-day counts for the last `days`
days (1..366), where days start at local midnight `offset` minutes ahead of
UTC (−720..840). Only days with events are listed:

```json
{"offset_min":60,"days":[{"day":"2026-12-06","brews":4,"care":1,
  "products":{"Coffee":2,"Espresso":2,"descaling":1}}],"undated_brews":0}
```

`GET /v1/signals?limit=50` returns recent signals, newest first:

```json
{"signals":[{"at":"2026-12-06T10:01:12.000Z","boot":812,"seq":7,"machine":4660,
  "alert":33,"name":"decalc_alert","on":false}]}
```

## Development

```sh
pnpm install
pnpm test                 # vitest in workerd, against a local D1 with the migrations applied
pnpm typecheck
export WRANGLER_SEND_METRICS=false
pnpm exec wrangler d1 migrations apply coffee-log --remote
pnpm exec wrangler deploy
pnpm exec wrangler secret put DEVICE_TOKEN   # and READ_TOKEN
```

The deployed tokens are kept in `backend/.dev.vars`, which is gitignored.
`pnpm dev` reads the same file. `.dev.vars.example` shows its format.
