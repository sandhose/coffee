# pn532-async

A `no_std`, board-independent async driver for the NXP PN532 NFC controller
over SPI, plus a no-authentication probe for MIFARE DESFire cards.

## Why this exists

The [`pn532`](https://crates.io/crates/pn532) crate on crates.io is a solid
driver, but it is blocking-only. This crate is written from scratch against
[`embedded-hal-async`](https://crates.io/crates/embedded-hal-async) so it can
sit in an async executor (Embassy, or anything else) without a busy-wait or a
dedicated thread: waiting for a card is a genuine `await` on the chip's IRQ
line, not polling.

## Features

- **Fully async** — every operation, including waiting for a card, is an
  `await` against `embedded-hal-async` traits (`SpiDevice`, `Wait`,
  `DelayNs`). No vendor HAL is touched directly, so any implementation of
  those traits — esp-hal, rp2040-hal, stm32-hal, Embassy's own drivers — can
  drive the chip.
- **LSB-first SPI transport** — the PN532's SPI interface is bit-reversed
  relative to almost everything else; this driver documents exactly how to
  configure the bus and builds/parses NXP's information-frame protocol
  (preamble, checksums, ACK/error frames) on top of it.
- **IRQ-based waiting, no polling** — readiness is signalled by the chip's IRQ
  pin, which the driver waits on with a plain `await` and no bus traffic, so a
  slow, unrelated transfer on a shared bus does not block a card poll (or vice
  versa).
- **Card detection** — `detect_card` activates a single ISO/IEC 14443 Type A
  target and decodes its UID, ATQA and SAK.
- **MIFARE DESFire probe** (`desfire` module) — walks a DESFire card's
  applications and files with no key at all, looking for a static
  (non-randomised) anticollision UID or a free-readable file, and reports one
  of three verdicts. Useful for auditing what a DESFire-based credential leaks
  to any reader.

## Usage

```rust,ignore
let mut nfc = Pn532::new(spi, irq); // spi: mode 0, LSB-first, 1 MHz

let firmware = nfc.init(&mut Delay).await?;
defmt::info!("PN532 v{}.{}", firmware.version, firmware.revision);
nfc.set_passive_activation_retries(5).await?;

loop {
    nfc.rf_field(true).await?;
    if let Some(target) = nfc.detect_card().await? {
        defmt::info!("card {}", target.uid);
        nfc.release_target(target.tg).await?;
    }
    nfc.rf_field(false).await?;
    Timer::after_millis(300).await;
}
```

See the crate docs (`src/lib.rs`) for the wire protocol, the SPI
configuration the `SpiDevice` you pass in must already have (mode 0,
LSB-first in both directions), and the reasoning behind the driver's
IRQ-first, no-timeout design.

## Cargo features

- **`defmt`** (off by default) — derives `defmt::Format` on the crate's
  public types, for projects that log with
  [`defmt`](https://crates.io/crates/defmt). The crate builds and works
  without it.

## Requirements

This crate is `#![no_std]` but needs `alloc`: the `desfire` module collects
card data into `alloc::vec::Vec`. The binary using this crate must set up a
global allocator.
