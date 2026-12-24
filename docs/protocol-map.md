# BlueFrog protocol map

What each field the dongle sends means on this machine, how sure that is, and where the evidence sits. The [research notes](archive/RESEARCH.md) stay the record of how it was found; the code in `jura-protocol/src` is the decoder.

Confidence:

- **Known**: seen on the machine and matched against something independent (display, operator note, counter, or JURA's own name for the value).
- **Probable**: fits everything seen, but another reading would too.
- **Unknown**: seen and unexplained, or never seen.

Evidence pointers:

| Short name | Source |
|---|---|
| 08-09 | `docs/captures/bluefrog-20260809.jsonl` (machine 5) |
| 08-14 | `docs/captures/bluefrog-probe-20260814.jsonl` (machine 100, as all below) |
| 08-21 | `docs/captures/bluefrog-clean-20260821-*.jsonl` |
| 09-21 | `docs/captures/bluefrog-clean-20260921-113145.jsonl` |
| 10-13 | `docs/captures/bluefrog-care-20261013-110201.jsonl`, with operator notes |
| production | The backend's `signals` and `events`, export of 2026-12-24. Alerts are pushed since 2026-12-06; counts are rows with the bit set |
| XML | `documents/xml/EF562/1.0.xml` in the JURA app's assets, not in this repo. It gives JURA's name for a value, not proof that this machine sends it |

Times are Paris time.

## STATUS (`5a401524`)

Bits are numbered most significant first from decoded byte 1. Names are in `alert_ef562` (`jura-protocol/src/status.rs`).

### Known

| Bit | Name | Seen | Notes |
|---|---|---|---|
| 0, 4 | `insert_tray`, `insert_coffee_bin` | 08-09 19:54:54 to 19:55:11; production 34 each | Rise together when the drawer is out |
| 1 | `fill_water` | 09-21 11:55:56, 10-13 11:03:41 and 11:55:58; production 40 | |
| 2 | `empty_grounds` | 08-09 19:54:10 to 19:55:01; production 27 | Rises as the `please_wait` after a brew ends |
| 10 | `no_beans` | production 11 | Never in a capture |
| 12 | `heating_up` | 10-13 11:55:26 to 11:55:35, after the clean; production 5, for 16 to 39 s | Four of the five are at the first contact of a morning |
| 13 | `coffee_ready` | every capture; production 639 | Clear while brewing, heating, blocked or in a care programme |
| 17 | `please_wait` | 08-09 19:54:04 to 19:54:10; production 68 | Mostly 5 to 6 s, or until the link drops when the machine switches off |
| 33, 34 | `decalc_alert`, `cleaning_alert` | 10-13 11:02:27 on; production 16 and 18 | On 10-13, 33 cleared at 11:44:37 as the descale ended and 34 at 11:55:26 as the clean ended. They also come and go inside a programme, so they do not say which one runs |

### Probable

| Bit | Meaning | Evidence | What would settle it |
|---|---|---|---|
| 18 | `coffee_rinsing`, the shutdown rinse | production, once: 12-19 15:34:50 for 1 s, then bit 17, then the link dropped 7 s later | Experiment 4 |
| 150 | The dongle has the machine's state. `synced()` reads it | Clear at connect and set 2.9 to 7.5 s later in all 11 captured connections, then set until the end. Alerts sometimes appear 1.6 to 2.1 s before it. On 10-13 at 11:02, bits 33 and 34 appeared 11 s after it, when a brew that was running at connect ended | Log it on the board for a week beside the 10 s trust window |

### Unknown

| Bit | State |
|---|---|
| 149 | Set in every read of every capture. No machine file names it |
| 3, 5 to 9, 11, 14 to 16, 19 to 32, 35 to 47 | Named, never seen here. This includes `goodbye` (26), `program_mode` (29, clear through every care programme), `enjoy_product` (31), `energy_save` (36) and `switchoff_delay_active` (47) |
| 48 to 50, 53 to 56 | Not in the EF562 file. Other machines' files name them front cover, left and right bean alerts, grounds, ml/oz display, open tap and coffee eye. Never seen |

## PROGRESS (`5a401527`)

20 bytes after decoding; the layout is on `BrewProgress` (`jura-protocol/src/progress.rs`).

### Known

| Byte | Meaning | Evidence |
|---|---|---|
| 1 | Phase, or idle flag plus phase. Names in `state_ef562` | XML `PROGRESS_STATE_INTAKE`. On 10-13 the display and the notes agree with `0x01` (tray emptied, 11:06:18), `0x53` ("add product", 11:06:45), `0x22` ("next", 11:07:00) and `0x54` ("détartrage machine", 11:07:12) |
| 2 | Product, or the process of a care programme: `0x22` coffee rinse, `0x24` clean, `0x25` descale, `0x26` filter change | XML commands `@TG:22` to `@TG:26`; the 10-13 descale and clean, confirmed by the maintenance counters |
| 3, single products | Strength now, in half beans, 1 to 10 | XML range 1 to 10; follows the knob during the grind |
| 5, 6, 15, 16 | Dispensed and target volume, percentage | Research notes |
| 14 | High digit: grinds in the recipe. Low digit: the current one. `00` for hot water | `11` coffee and pairs, `21` then `22` on a doppio |

Phase `0xFF` is JURA's `P_Mode`, the programming menu. The payload has another layout, and `BrewProgress::parse` refuses it. It was read twice: 08-09 20:00:36 and 08-14 11:16:19.

Phases `0x70` and `0x71` under process `0x24` are "cleaning start" and "cleaning materials", the request for a clean. The rinse prompt is `0x26`, never seen.

A descale ends with process `0x26` and phase `0x65`, "filter finished", although no filter is fitted.

An all-zero payload with the idle flag clear shows for one sample while a product or programme loads (08-14 11:13:39 and 11:16:20; 10-13 11:05:29 and 11:44:56).

### Care programmes

| Block | 08-21 | 09-21 | 10-13 | Whose time |
|---|---|---|---|---|
| Soak, `0x54` | joined late | joined late | 33 min | Machine |
| Prompts `0x04`, `0x01`, `0x02`, `0x22` | 98 s | 224 s | 77 s | Operator |
| Second `0x54` | 134 s | 136 s | 138 s | Machine |
| `0x23` to the end | 39 s | 38 s | 49 s | Rinse, then the tray |

The loading block before the soak uses the same tray and button phases. `coffee-core/src/care.rs` tells them apart by whether the soak has been seen.

A clean is `0x70`, tray prompts, `0x74`, `0x75` (add the tablet), `0x74` for about 8.5 min, tray prompts, `0x76`.

### Values seen while brewing

| Product | Byte 3 | Byte 4 | Byte 11 | Byte 14 |
|---|---|---|---|---|
| `0x03` coffee | `03`, `05`, `08` | `05`, `08` | `11` | `11` |
| `0x0D` hot water | `ff` | `ff` | `22` | `00` |
| `0x12` 2 espressi | `80` | `80` | `22` | `11` |
| `0x13` 2 coffee | `80` | `80` | `11` | `11` |
| `0x2F` coffee special | `08` | `08` | `22` | `11` |
| `0x30` doppio | `02`, `07` | `08` in shot 1, `02` in shot 2 | `11` | `21`, `22` |

Bytes 7 to 10, 12 and 13 stay `ff`, and 17 to 19 stay `00`. No byte behaves like a measured temperature or pressure.

### Probable

| Field | Meaning | For | Against, or missing | What would settle it |
|---|---|---|---|---|
| Byte 4, single products | Strength stored in the recipe | 10-13 coffee: byte 4 stayed `05`, the XML default, while byte 3 read `03`. Doppio, shot 1: byte 4 stayed `08`, its XML default, while the knob moved byte 3 | In shot 2 of a doppio it reads `02` | Collected: last byte of section `0x09` of the event record, pushed as `raw2`, stored as `events.strength2_raw`. Per product it should hold one value for weeks while `strength_raw` spreads. Experiment 3 |
| Byte 11 | Temperature: `1` normal, `2` high | Matches the XML default for coffee, 2 coffee, doppio and coffee special | 2 espressi and hot water differ from their defaults, which a changed setting would explain | Experiment 2 |

### Unknown

| Field | State |
|---|---|
| Bytes 3 and 4 on pairs | `80`, and `fe` on 2026-08-13 (machine 100, one of them with the knob at the top). The XML gives no strength for `0x11`, `0x12` and `0x13` on any machine. On 08-14 the knob was turned to minimum before the brew, which this machine ignores, so `80` may mean "not set" and not "lowest". `events.strength_raw` collects byte 3. Experiment 1 |
| Phase `0xFF`, bytes 2 to 19 | Look like 4-byte records: `6b` or `66`, then `71 00 xx`, `66 72 00 xx`, `66 bf 00 00`. Experiment 8 |
| Phases `0x20`, `0x21`, `0x25`, `0x26`, `0x3E` | Startup, heating, shutdown, press rinse, enjoy. Named by the XML, never captured. Experiment 4 |

## Statistics (`5a401533`, `5a401534`)

A query names a mode. The read-back is `0e <mode>` when the answer is ready and `0f <mode>` when refused.

| Mode | Payload | Confidence | Evidence |
|---|---|---|---|
| `0x01` | Lifetime counters per product code | Known | XML `@TR:32`; research notes |
| `0x04` | Six 2-byte maintenance counters: clean, filter change, descale, cappuccino rinse, coffee rinse, cappuccino clean | Known | XML `@TG:43` gives this order. 10-13: descale and clean each moved by one |
| `0x08` | Wear percentages: byte 0 clean, 1 filter (`ff`, none), 2 descale. 100 is due | Known | XML `@TG:C0`; reset by both programmes on 10-13. The app warns from 80 |
| `0x08`, byte 4 | `0d` at 11:27:35 (mid-soak) and `0f` at 11:59:56 (idle) on 10-13, about a minute each | Unknown | |
| `0x10` | Resettable counters, laid out as `0x01` | Known | XML `@TR:42`; `@TF:05` resets them |
| `0x40` | Slot 0 lifetime cups, slot 1 resettable cups, a double counting two. `cups_poured()` | Known | Equal to brews plus doubles on 08-14 (37,982 and 37,472), 09-21 (39,528 and 39,018) and 10-13 (40,597 and 40,087) |
| `0x02`, `0x20`, `0x80` | Refused with `0f` after about 6 s, machine idle | Unknown | 08-14 |

While a care programme runs, `0x01`, `0x10` and `0x40` are refused; `0x04` and `0x08` mostly answer.

The board does not query `0x40`: modes `0x01` and `0x10` already give both numbers.

## Other characteristics

| Characteristic | State |
|---|---|
| `5a401536`, `5a401537` | Known. The statistics buffer in two halves, readable without the handshake |
| `5a401532`, `5a401535`, `5a401538` (P-mode read) | Unknown. Key echo then zeros in more than 4,100 reads |
| `5a401530` (barista mode) | Unknown. All raw zero |
| Notify | Known absent: refused on all 11 characteristics tried |

## ABOUT and advertisement

ABOUT (56 bytes) reads the same in every capture of machine 100:

| Bytes | Value | Meaning | Confidence |
|---|---|---|---|
| 0 | `2a` | Key | Known |
| 1, 2 | `05 08` | Dongle version, as in `V05.08F` | Probable |
| 3 | `03` | | Unknown |
| 4, 5 | 15416 | Article: "X6 (EA)", EF562 in the app's machine list | Known |
| 6, 7 | 13260 | Machine number | Probable |
| 8, 9 | 100 | Serial | Known |
| 10, 11 | 2023-10-13 | Machine production date | Probable |
| 12, 13 | 2023-08-19 | Dongle production date | Probable |
| 14 | `01` | | Unknown |
| 15 | `c0` | "Status bits" in the first exploration script | Unknown |
| 16 to 27 | zeros | | Unknown |
| 28 to 35 | `V05.08F` | Dongle firmware | Known |
| 36 to 52 | `EF562M V01.10` | Machine firmware | Known |

The board parses 12 bytes of the advertisement: key, article, serial and dates. No raw advertisement has been captured, so what follows them, and whether any of it changes with the machine's state, is unknown. Experiment 7.

Experiments are in [At the machine](firmware-data-proposals.md#at-the-machine).
