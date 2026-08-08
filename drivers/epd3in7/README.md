# epd3in7

Async, board-independent driver for the Waveshare 3.7" e-Paper HAT
(480x280 pixels, Solomon Systech **SSD1677** controller).

## Features

- **Fully async**, built purely on [`embedded-hal`] / [`embedded-hal-async`]
  traits (`SpiDevice`, `Wait`, `InputPin`, `OutputPin`, `DelayNs`) — no
  dependency on any particular chip HAL or async runtime.
- **Black & white** (1bpp) and **4-level grayscale** (2bpp) operating modes.
- **Partial refresh** in black & white mode, plus a choice of waveforms
  (`Full` / `Fast` / `Turbo`) trading update speed against ghosting.
- Optional [`embedded-graphics`] framebuffers ([`framebuffer`] module) with
  built-in support for 90/180/270 degree rotation, so the native portrait
  panel can be driven as a landscape drawing surface.
- `no_std`, works on any target embedded-hal supports.

## Requirements

- `alloc`: the full-screen framebuffers in [`framebuffer`] are heap-allocated
  (they're 16.8 KiB and 32.8 KiB — too big for a typical embedded stack), so
  the application must install a global allocator.

## Cargo features

- `defmt` (off by default): derives `defmt::Format` on the crate's public
  enums (`Mode`, `RefreshMode`, `Error`, `framebuffer::Rotation`,
  `framebuffer::WindowError`, `command::Command`) for logging with the
  [`defmt`] framework. Not required to use the driver.

## Usage

```ignore
use epd3in7::framebuffer::{BwFrame, Rotation};
use epd3in7::{Epd3in7, RefreshMode};

let mut epd = Epd3in7::new(spi, busy, dc, rst);
epd.init_bw(&mut delay).await?;

let mut frame = BwFrame::with_rotation(Rotation::Rotate90); // 480x280
Text::new("hello", Point::new(10, 20), style).draw(&mut frame).unwrap();

epd.display_bw(frame.buffer(), RefreshMode::Full).await?;
epd.sleep().await?;
```

`spi`, `busy`, `dc`, `rst` and `delay` are any types implementing the
corresponding `embedded-hal`/`embedded-hal-async` traits; `Epd3in7` does not
care which chip or HAL crate provides them.

See the crate-level documentation for the panel's hardware quirks (RAM
ping-pong, busy/reset timing, refresh hygiene) and the API docs for full
usage details.

[`embedded-hal`]: https://docs.rs/embedded-hal
[`embedded-hal-async`]: https://docs.rs/embedded-hal-async
[`embedded-graphics`]: https://docs.rs/embedded-graphics
[`defmt`]: https://docs.rs/defmt
