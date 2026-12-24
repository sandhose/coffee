# Repartitioning the board's flash

The OTA image is 1,908,864 B, 91% of a 2 MiB slot (`docs/image-size.md` says
what is in it). Changing the table takes a USB flash, so this makes the slots as
large as the rest of the flash allows.

## Proposed table

| Partition | Today | Proposed |
|---|---|---|
| `nvs` | `0x009000` + 16 KiB | unchanged |
| `otadata` | `0x00d000` + 8 KiB | unchanged |
| `phy_init` | `0x00f000` + 4 KiB | dropped |
| `ota_0` | `0x010000` + 2 MiB | `0x010000` + 3.5 MiB |
| `ota_1` | `0x210000` + 2 MiB | `0x390000` + 3.5 MiB |
| `stats` | `0x410000` + 2 MiB | `0x710000` + 704 KiB |
| `log` | none | `0x7c0000` + 256 KiB |
| unassigned | `0x610000` + 1,984 KiB | `0x00f000` + 4 KiB |

- **Slots:** the image goes from 91% to 52% of a slot, with 1.7 MiB free.
  esp-hal's linker script caps an ESP32-C6 image at 4 MiB, so little is left to
  gain beyond this.
- **`nvs` and `otadata`** stay put, so the Wi-Fi credentials and tokens survive.
  The firmware only accepts `nvs` at this place and size.
- **`phy_init`** is read by nothing: esp-radio carries its own calibration. An
  app partition has to start on a 64 KiB boundary, so its sector cannot go to a
  slot either.
- **`log`** is reserved, not used. A log or crash dump that survives a reset
  needs flash of its own, and adding a partition later means USB again. A
  separate partition can be read or erased by name without touching the history.
- **`stats`** keeps 192 KiB past the rings. A new ring there needs no table
  change.
- The new `stats` and `log` lie in space that is unassigned today. The history
  can be copied there before anything else changes, and the old copy stays
  intact until the first OTA into `ota_1`.

### Alternatives

| Slots | Left for data | Why not |
|---|---|---|
| 3 MiB | 1,984 KiB | Nothing needs 2 MiB of data, and the image nearly doubled since the table was made (0.93 to 1.82 MiB) |
| 3.875 MiB | 192 KiB | Needs smaller rings, so a new layout and no plain copy, for 384 KiB more per slot |

## What the rings need

Measured by filling each queue with typical records. `sequential-storage`
recycles a 4 KiB page at a time, so a full ring keeps at least one page less.

| Ring | Size | Record | Holds | Rate | Reach |
|---|---|---|---|---|---|
| Events | 128 KiB | 31 B | 3,162 | about 40/day | 79 days |
| Baseline | 128 KiB | 132 B (20 products) | 899 | 1-2/day | 1.2-2.5 years |
| Hourly | 256 KiB | 14-18 B | 9,198-10,710 | up to 24/day | 12-14 months |

- **To bridge a backend or network outage:** 40 brews a day take about 1.6 KB,
  so even 32 KiB of events would cover over two weeks.
- **To restore the counters at boot:** the newest baseline and the events after
  it, about a day of records.
- **For the panel's own history:** the Hourly ring. The backend does not have
  these records, but they can be derived from its events and snapshots.

Far less would do, but shrinking the rings only helps the slots past 3.5 MiB,
and unchanged rings can be moved with a plain copy. They stay as they are.

## What is lost

Nothing, if the copy succeeds: the ring offsets are relative to the partition,
so the firmware finds the same rings at the new address. The pusher finds its
cursors in them and goes on where it was, backfill included.

With `--drop-history`, or a plain `cargo run` with the new table:

- The Hourly ring is gone for good, and the panel starts with an empty year.
- Events and baselines the backend has not accepted yet are gone for good.
- Brews made between the last push and the first counter read after the flash are
  not credited to any time. That first read only records where the counters are.

So before dropping the history, check that the backfill has completed. The
backfill sends 4 baselines every 5 minutes, about 6 hours for 300. Take a dump
(`--dry-run` leaves one in the backup directory as `records.jsonl`), then compare
for each machine, here serial 5:

```sh
# The newest baseline with counters on the board ...
jq -c 'select(.ring=="baseline" and .counters and .machine==5) | {boot,t,total}' records.jsonl | tail -1
# ... must be the backend's snapshot cursor,
curl -H "Authorization: Bearer $DEVICE_TOKEN" 'https://<backend>/v1/snapshots/cursor?machine=5'
# and this must be the snapshot count below.
jq -c 'select(.ring=="baseline" and .counters and .machine==5) | [.boot,.flags%2,.t,.total]' records.jsonl | sort -u | wc -l
```

```sql
SELECT machine, COUNT(*), MIN(at), MAX(at) FROM snapshots GROUP BY machine;
```

The backend may have more than the board, never fewer. For events, compare the
newest `"ring":"events"` line with `/v1/cursor?machine=5` the same way.

## When the table and the image disagree

OTA never changes the table, so these can meet:

| Board's table | Image | Result |
|---|---|---|
| old | new | Works. `stats` is used where the table has it. `POST /update` and `ota.sh` limit images to 2 MiB. |
| new | new | Works, with 3.5 MiB slots. |
| new | built before `stats` followed the table | It boots, and OTA and the configuration work, as both take the slots and `nvs` from the table. It refuses the `stats` partition and writes nothing to it. Brews made meanwhile are not pushed, because brews are only sent from the ring; the counters show them as missing later. |

After the USB flash, `ota.sh --revert` has nothing to go back to and answers 500
until the first OTA. From then on it goes back to the image flashed over USB. An
older image only arrives by pushing an old build.

`ota.sh` asks the board for its slot size (`GET /update`) and refuses a larger
image. The board refuses one too, with a 413. Firmware without that route answers
405, and `ota.sh` then assumes 2 MiB.

## Order of work

1. Merge everything except the commit that changes `partitions.csv`, and OTA it.
   Every image from then on runs on both tables.
2. Reflash with the procedure below, from a checkout that has the table commit.
3. Merge the table commit.

Until step 2 is done, the table commit stays off `main`: espflash checks an image
against `partitions.csv`, and `cargo run` over USB would change the board's table
without carrying the history over.

## Procedure

espflash 4.5.0, board on USB as `/dev/cu.usbmodem2101`:

```sh
source .envrc                        # OTA_TOKEN
scripts/repartition.py --dry-run     # backs up, decodes the history, writes nothing
scripts/repartition.py
```

The script backs up the whole flash to `~/coffee-board-<date>`, which holds the
Wi-Fi password and the tokens in clear. Delete it once the board has run for a
while. By hand, the same steps are:

```sh
E="--chip esp32c6 --port /dev/cu.usbmodem2101 --non-interactive"
(cd firmware && cargo build --release)
espflash read-flash $=E --after no-reset 0x0 0x800000 flash.bin
tail -c +$((0x410000 + 1)) flash.bin | head -c $((0xb0000)) > stats.bin
cargo run -p stats-dump -- stats.bin > records.jsonl
espflash write-bin $=E --after no-reset 0x710000 stats.bin
espflash flash $=E --after no-reset --partition-table partitions.csv \
    --erase-parts otadata target/riscv32imac-unknown-none-elf/release/firmware
espflash reset $=E
```

(`$=E` is zsh's word splitting; in bash write `$E`.)

- **Erase only `otadata`.** It makes the bootloader start `ota_0`, where the USB
  flash puts the image.
- **Never erase `nvs`,** and never use `--erase-data-parts undefined`, which
  would erase both `stats` and `log`, or `espflash erase-flash`.
- **Always end with `espflash reset`.** Non-interactive commands leave the board
  halted.

### Afterwards

```sh
curl -H "Authorization: Bearer $OTA_TOKEN" http://coffee.local/update   # slot_bytes=3670016
curl http://coffee.local/metrics | grep -E 'jura_history_health|jura_stats_items|jura_ota_'
```

`jura_history_health` should be 1, with `jura_stats_items_replayed` in the thousands if
the history was copied. `jura_ota_state` is 6 (nothing selected) after a USB flash. Then push once with
`ota.sh`, so that both slots hold an image that runs on this table.

### First boot

- **With the history copied:** three identity sectors are read and match, and the
  replay runs as on any boot.
- **Without it:** the new place holds whatever was there. The identity sectors do
  not match, so the firmware erases the 128 sectors of the rings, about 4-6 s,
  before the radios start.

### If something goes wrong

- **Interrupted before the new table was written:** the old firmware still
  starts, or only `otadata` is erased, which is harmless. Run the script again.
- **Interrupted later:** the script says the board has the table already. The
  history is in place, so run the `espflash flash` and `espflash reset` lines.
- **To go back entirely:** `espflash write-bin $=E --after no-reset 0x0 flash.bin`,
  then `espflash reset $=E`. That restores the table, firmware, configuration and
  history as they were. The backend ignores what it receives twice.
