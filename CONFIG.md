# Runtime configuration

Six per-board strings — the hostname, the Wi-Fi credentials, the HTTP
bearer token and the coffee-log backend's URL and token — live on flash instead of in the binary,
so one OTA image is generic across boards. Implemented in `firmware/src/config.rs`, exposed by
`firmware/src/http/settings.rs`, driven by `config.sh`.

## Why

Before this, every one of those values was an `option_env!` read baked in at
compile time:

```rust
const OTA_TOKEN: Option<&str> = option_env!("OTA_TOKEN");
pub const HOSTNAME: &str = "coffee";
```

Three things followed from that, and all three were annoying in the same way:

- **Every board's firmware was a different binary.** Moving a board to another
  Wi-Fi network, or giving a second board a name, meant a rebuild — and a
  rebuild of *that board's* image specifically, which is exactly the thing OTA
  was supposed to stop being a per-device chore.
- **Rotating `OTA_TOKEN` was a one-way door over the network.** The token
  compiled into the image being pushed is the token the *next* push has to
  present, so getting it wrong meant a USB cable (`ota.sh` still says this;
  it is still true, it is just no longer the only way to change the token).
- **`option_env!` is not wired to `cargo:rerun-if-env-changed`.** Cargo happily
  reuses an object file built with a different token, which is why
  `firmware/build.rs` emits `cargo:rerun-if-env-changed=OTA_TOKEN`. That trap
  now only bites the bootstrap path.

The values are unchanged in kind — they are still per-board facts, not tuning
knobs — so this is not a general settings system. It is a handful of strings, an
endpoint, and the discipline that keeps them out of the log.

## The partition

Reused: `nvs` from `partitions.csv`, 0x9000, 16 KiB.

```csv
nvs,      data, nvs,       0x9000,   0x4000,
```

Nothing in this firmware had ever touched it. There is no ESP-IDF here and no
NVS library — the name is the partition table's convention, not a format
claim — and `phy_init` next to it is equally unused (esp-radio carries its own
calibration). So those four sectors were dead space that the table already
described, which is the whole point: **`partitions.csv` did not change**, and
therefore neither did anything about flashing, `espflash.toml`, or the OTA
slot geometry. Putting this anywhere else would have meant moving `stats`,
i.e. losing the brew history and reflashing the table over USB on every
existing board.

Four sectors is also the floor plus slack: `sequential_storage`'s map needs at
least two pages to garbage-collect, and four gives it room to recycle.

Looked up **by label**, like `stats` and for the same reason — matching
`data/nvs` by subtype would find any partition that happens to carry that
subtype, and this one sits three sectors below `otadata`. `storage::init`
checks the flashed table against `CONFIG_OFFSET`/`CONFIG_SIZE`, against the
flash-header capacity, and against sector alignment, and hands out a
`Partition` view or nothing at all. A disagreement disables the store; it never
guesses.

## The format

`sequential_storage::map` (8.0.2, already a dependency for the history rings)
over the whole range:

| | |
|---|---|
| key | `u8` — `coffee_core::config::Key`'s discriminant. Do not renumber. |
| value | `&[u8]`, valid UTF-8, validated in and out |
| cache | `Cache::new_uncached()` |
| buffer | one 128-byte `align(4)` static, behind the store's mutex |

A map keeps the *last* value written for a key and collects superseded ones
page by page, which is exactly the shape of "a few settings, occasionally
changed". The cache is deliberately absent: the rings pay ~1.1 KiB of `.bss`
for theirs because a push happens hourly forever, whereas a scan here is four
pages holding at most eight live items (the six keys and the two reserved ids,
see "Not versioned" below) — a handful of reads, six times, once per boot.

**Clearing a key is an empty stored value, not a removal.** `map::remove_item`
requires the async `MultiwriteNorFlash`, which `storage::Flash` does not implement
(esp-storage implements only the synchronous trait of that name).
An empty value reads back as "no value", so whatever fallback the key has shows
through again (for the credentials there is none, so cleared means unset) —
which is what clearing means anyway. The cost is one more
superseded item for the map to collect.

### No identity sector, and what that costs

The history rings each start with an identity sector (magic + layout version +
ring id) and hand `sequential-storage` only the range past it. See
`firmware/src/storage/identity.rs`'s module docs for why: espflash does not erase a
newly appearing partition's range, so a queue handed raw app-image bytes would
"repair" its way to a plausible-looking empty ring, and a layout change that
*moved* the rings would be equally invisible.

None of that argument survives being applied here:

- **The data is reconstructible.** The worst case of misreading the entire
  partition is a board on its default hostname with no credentials — i.e. one
  that puts up its setup hotspot and asks to be told again (PROVISIONING.md).
  A ring's worst case is a year of history silently reinterpreted.
- **The per-item CRCs are the check.** The map CRCs each item's header and
  data separately. Pre-existing garbage does not become a hostname; it fails
  its CRC and is skipped, or (for a page that looks half-written) is repaired
  by erasure.
- **The range is a whole named partition**, not a hand-computed sub-range of
  one, so there is no sub-layout version to get wrong.

The visible consequence: **the first boot of this firmware on a board whose
0x9000 still holds old image bytes logs one round of repair/erase activity.**
Either `sequential-storage` re-erasing a page underneath, or, if it gives up
and reports `Corrupted`, this line from `config::load`:

```
WARN  config: 'nvs' does not hold a usable map, erasing its 16384 bytes once
INFO  config: 'nvs' erased and ready
```

That is the format meeting never-erased flash, once. Afterwards it is quiet.

### Wear

An item is one key byte plus up to 64 value bytes plus the map's header,
word-aligned: ~80 bytes, so ~48 per 4 KiB page and roughly 190 writes before
all four pages have been recycled once. At 100k erase cycles that is millions
of `POST /config` calls. Nothing here rations writes, and `FullStorage` should
be unreachable — eight live items cannot fill 16 KiB. It is still handled and
logged, because a range full of garbage that happens to CRC as live items is
the one way to get there and the log line would be the only clue.

## Keys

| key | max | secret | fallback |
|---|---|---|---|
| `hostname` | 32 | no | `"coffee"` |
| `wifi_ssid` | 32 | no | none — unset until provisioned |
| `wifi_password` | 64 | yes | none — unset until provisioned |
| `ota_token` | 64 | yes | `option_env!("OTA_TOKEN")`, else unset |
| `push_url` | 64 | no | none — the pusher is off |
| `push_token` | 64 | yes | none — the pusher is off |

`ota_token` is the only key with a build-time fallback left, and the only
`option_env!` in the firmware. The Wi-Fi credentials deliberately have none:
a board without them puts up its setup hotspot and is told (PROVISIONING.md),
which is a better answer to "which network?" than a per-board image.

The limits are not arbitrary:

- **32 for `hostname`** because that is embassy-net's DHCP hostname buffer
  (`dhcpv4-hostname` allocates exactly that). A longer name would be silently
  dropped rather than sent, so it is refused instead. It must also be a plain
  lowercase DNS label — `[a-z0-9-]`, not starting or ending with `-` —
  validated on write, because both of its uses want one and mDNS is
  case-insensitive but not punctuation-tolerant.
- **32 for `wifi_ssid`**, the 802.11 maximum.
- **64 for `wifi_password`**, the WPA2-Personal maximum (a 64-character hex PSK
  included).
- **64 for `ota_token`**, comfortably past the 32 hex characters `ota.sh`
  suggests generating.
- **64 for `push_url` and `push_token`**, the slot width. `push_url` is the
  coffee-log backend's base URL (`backend/README.md`): `http://` or
  `https://`, a host, an optional port and an optional path prefix the
  `/v1/...` paths are appended to; anything else is refused on write.
  `push_token` is its `DEVICE_TOKEN`, printable ASCII without spaces, the
  grammar the backend accepts. Ids 6 and 7 on flash.

### The coffee-log pusher

With both `push_url` and `push_token` set, the board pushes every brew, care
event and alert/status transition to that backend (`firmware/src/push.rs`).
With either unset it does nothing, and `jura_push_state{state="disabled"}`
says so. This build has a plain-TCP connector only: an `https://` URL leaves
the pusher at `state="no_connector"`, and `http://` works against a LAN server.
The token is never logged and never on `/metrics`. A request that sets
`push_url` must also carry `push_token` (`coffee_core::config::check_together`):
the board sends the token to whatever the URL names, so setting the URL alone
would let someone who only holds the OTA token collect it.

```sh
OTA_TOKEN=... ./config.sh set push_url https://coffee-log.example push_token ...
OTA_TOKEN=... ./config.sh reboot
```

No value may contain a control character. The wire format is `key=value` lines,
so a newline would silently become two settings; the rest are refused because
nothing legitimate needs them and a terminal escape in a value that
`GET /config` echoes back is not a trade worth making.

**An open Wi-Fi network needs nothing special.** `wifi_password` unset — never
stored, or cleared with `wifi_password=` — reads back as unset, and
`WifiConfig::from_config` collapses that to an empty password, i.e. an open
network. So `./config.sh set wifi_ssid MyOpenNet` with `wifi_password` left
alone is enough; nothing needs clearing first, and the setup form says the same
thing beside its password field.

### One token, four routes

`ota_token` guards `/update`, `/update/revert`, `/config` and `/reboot`. Unset,
none of those routes is registered at all — a `404`, not a `401`, so a prober
cannot tell a configured board from an unconfigured one. That rule is
unchanged from OTA.md; only where the token comes from is new.

`/config` and `/reboot` are on the OTA token rather than a token of their own,
because whoever can push arbitrary firmware can already set any of these
values. A separate token would be a second thing to lose, not a second wall.

## Boot and merge semantics

`config::load` runs once from `main`, between `storage::init` (where the
partition view comes from) and the Wi-Fi bring-up (its first consumer), still
ahead of both radios like every other flash user at boot. It:

1. fills one `Values` — 396 bytes of `.bss`, one fixed slot per key — with the
   compile-time fallbacks;
2. overrides, per key, whatever the map holds;
3. publishes the result through a `OnceLock<&'static Values>`, which is what
   lets `config::hostname()` and friends be plain `fn`s returning
   `&'static str`;
4. returns the write handle, or `None` when there is no usable partition.

Merging per key means a partially configured board is an ordinary state, and
clearing a key uncovers the fallback rather than leaving a hole.

**A write does not change the running configuration.** `Config::set` touches
flash and nothing else; the accessors keep answering what `load` read. This is
deliberate: re-associating Wi-Fi, renaming a live mDNS responder and re-keying
a bearer token mid-request are three different problems with three different
failure modes, and "it takes effect on the next boot" is one sentence that is
always true. `POST /reboot` is the other half of it.

Writes take the shared flash mutex per operation, like every other flash user
here, so a `POST /config` and an hourly history push interleave at sector
granularity instead of starving each other.

The boot log says exactly what is in force, and where each value came from:

```
INFO  config: hostname = coffee (baked in)
INFO  config: wifi_ssid = Guapitos Inc. (flash)
INFO  config: wifi_password set (flash)
INFO  config: ota_token set (baked in)
```

Secrets are never printed, here or anywhere else. Nothing in `config.rs`
derives `Debug` or `defmt::Format` for a type that holds a value —
`net::WifiConfig`'s long-standing non-derivation is the same rule one layer up.

`wifi_ssid` unset is the other fact the boot log calls out with a warning,
right after the per-key lines:

```
WARN  config: Wi-Fi credentials are unset — the station will not be brought
      up; the setup access point is going up instead, and POST /config is the
      other way to store credentials
WARN  config: no ota_token — /update, /update/revert, /config and /reboot are
      refused until one is stored
```

A board with no `wifi_ssid` has nothing to associate with, so
`firmware::net::start` never brings the station up at all rather than trying
and failing; what it brings up instead is the setup hotspot
(PROVISIONING.md), which is how such a board gets told which network to join.
`config::wifi_configured()` is that question as a predicate, keyed on the SSID
alone (an SSID with no password is a deliberately open network, not a
half-configured one), and `config::source(key)` is the per-key form, so a
status screen or a future health metric can say so without this module knowing
about either.

## HTTP API

All three routes require `Authorization: Bearer $OTA_TOKEN`, and none of them
exists if no OTA token is configured.

```text
GET  /config      list the keys, their sources, (set) for secrets, (unset) for anything with no value
POST /config      body = plain-text `key=value` lines
POST /reboot      restart, so stored values take effect
```

### `GET /config`

```text
$ OTA_TOKEN=... ./config.sh get
# runtime configuration; changes take effect on the next boot
hostname = coffee (baked in)
wifi_ssid = Guapitos Inc. (flash)
wifi_password = (set) (flash)
ota_token = (set) (baked in)
push_url = (unset)
push_token = (unset)
```

`(flash)` versus `(baked in)` is the question the endpoint exists to answer:
*is this board still running on what was compiled into it?* Secret values are
never returned, only whether they are set. An unconfigured board's `wifi_ssid`
line reads `wifi_ssid = (unset)` — no source, because there is none.

### `POST /config`

One `key=value` per line, split on the **first** `=` (a passphrase or a base64
token may contain more; a key name never can). `\r` is tolerated, blank lines
and `#` comments are skipped, and `key=` with nothing after it clears the key.

```sh
OTA_TOKEN=... ./config.sh set wifi_ssid MyNetwork wifi_password secret
OTA_TOKEN=... ./config.sh set hostname ""             # clear it
```

- A `Content-Length` is required and the body is capped at 512 bytes, for the
  same reason `/update` requires one: a body that cannot be sized cannot be
  refused cheaply. Both refusals go through `http::refuse`, which writes the
  response straight to the socket rather than letting `initiate_response`
  drain the body first (OTA.md explains that gotcha at length).
- **The whole body is validated before anything is written**, so a typo on the
  third line does not leave the first two applied. Unknown key, over-length or
  invalid value, or more than eight lines: `400`, naming the key.
- Success is `200` and a count. A write that fails partway is `500` and *is*
  partial — saying so is more useful than pretending otherwise, and the remedy
  (send the same body again) is the same either way.

**Format limitation: a value cannot contain a newline.** That is the price of
not putting a JSON parser in `.bss` for four strings, none of which can contain
one.

### `POST /reboot`

Signals the existing `restart::rebooter`, which resets 500 ms later so the response
drains first — the same mechanism `POST /update` uses, for the same reason.
It touches **no otadata and no slot state**: it is `software_reset()` and
nothing else, so the board comes back on exactly the image it was running.

The rebooter task is now spawned unconditionally rather than only alongside a
usable `Updater`, so `/reboot` works on a board with no OTA slots too. It costs
one parked task.

## Bootstrap

A board with an empty `nvs` has a hostname and, if the build supplied one, a
token — and no credentials at all. So the first boot is the setup hotspot: join
`coffee-setup`, fill in the form, and the board reboots onto the network
(PROVISIONING.md). `OTA_TOKEN` is baked in so that `./ota.sh` works the moment
it gets there, without a USB round trip to store one first.

```sh
# .envrc supplies OTA_TOKEN; the credentials are not a build input any more
direnv allow
cd firmware && cargo run        # USB flash, first time
# ... then provision over the coffee-setup hotspot ...
./ota.sh                        # every time after that
```

From there, `config.sh` is what changes a board without rebuilding:

```sh
OTA_TOKEN=... ./config.sh get
OTA_TOKEN=... ./config.sh set hostname coffee-2 wifi_ssid OtherNet wifi_password hunter2
OTA_TOKEN=... ./config.sh reboot
```

Two ways to lock yourself out, both worth saying out loud:

- **Changing `ota_token`** changes the token every one of these routes (and
  `/update`) wants *after the reboot*. Write the new one down first.
- **Changing the credentials to something wrong** no longer costs a USB cable,
  but it does cost five minutes: the board puts up its `coffee-setup` hotspot
  and shows the way in on the panel (see below). Note that no reflash can
  rescue a board whose stored SSID is wrong — an image carries no credentials
  to rescue it with. What rescues it is the setup form, or USB, which also
  gets you a serial console.

## The other writer: the setup form

This store has a second front door. When the board has no credentials at all,
or has had credentials that did not work for five minutes, it brings up a
`coffee-setup` hotspot and serves a bare HTML form on it that writes **these
same keys**, through `coffee_core::config::check` and `Config::set`/`Config::clear`,
and then reboots. PROVISIONING.md is the whole design; what matters here is
that nothing about the store changes for it:

- Same validation, same length limits, same "takes effect on the next boot".
- Same clear-vs-set rule, and the form says so beside the field: an empty
  `wifi_password` **clears** the key, i.e. asks for an open network. It does
  not mean "leave it alone".
- Every field but `wifi_password` is skipped when empty rather than cleared.
  Clearing a token from a page that never showed it would be a way to lock a
  board out of OTA by accident. `POST /config` is where a key is deliberately
  cleared.
- Secrets are never prefilled. The form prints `(set)`/`(unset)`, which is
  `describe()`'s rule applied one layer out.

That form is **unauthenticated**, unlike everything in the HTTP API above, and
it exists only while the hotspot does. The argument is physical proximity: the
hotspot's passphrase is printed on the board's own panel, which is the same
authorization model the BOOT button rests on. See PROVISIONING.md for what
that does and does not buy.

## What this deliberately is not

- **Not versioned.** The map's key numbering is the compatibility story:
  discriminants are append-only, an unknown key is never fetched, and an
  unreadable value falls back. There is no schema version because there is no
  schema.

  Ids 4 and 5 are reserved. Boards configured by earlier firmware can hold an
  item under each, from the broker settings that firmware had. Nothing fetches
  them, the map's garbage collection carries them forward like any other live
  item (it migrates the newest item of every key it finds, known or not),
  `GET /config` does not list them, and `POST /config` refuses their old names
  as unknown keys, so they cannot be cleared either. They cost two item slots.
  A new key must take id 6 or later, or it would inherit one of those values.
- **Not JSON.** See above.
- **Not hot-reloading.** See "Boot and merge semantics".
- **Not a general settings store.** Six keys, all of them facts about *this
  board on this network*. Tuning knobs (scan intervals, refresh cadences,
  thresholds) stay in code where they can be reasoned about and reviewed.
