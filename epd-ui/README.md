# epd-ui

A small immediate-mode widget kit for e-paper and grayscale panels, in
*tones* rather than colours.

Extracted from the `esp32-epaper` playground's dashboard/NFC-reader UI, where
the same widget code drives two very different screens on the same glass: a
4-level grayscale coffee dashboard and a 1-bit black & white NFC reader.
Nothing in the kit names a concrete colour, which is what makes that possible.

## Component model

Widgets are plain structs with an inherent `draw` method, generic over any
[`embedded-graphics`] `DrawTarget` whose `Color` implements [`ToneColor`]:

```ignore
use epd_ui as ui;
use epd_ui::{Header, StatCard, Theme};

let content = ui::SERIF.content_area(frame.bounding_box());
let body = Header::new("Jura X300", "Friday 8 August").draw(frame, &ui::SERIF, content);
let [left, middle, right] = ui::layout::columns::<3>(body, ui::SERIF.card_gutter);
StatCard::new("TODAY", "14", "brews today").draw(frame, &ui::SERIF, left);
```

No retained tree, no `dyn`, no allocator. Composite widgets hand back the
rectangle left over below what they drew, so a screen threads one area
through a series of calls without ever adding up a pitch itself.

## The Tone system

Widgets ask for a [`Tone`] — a semantic ink level — and the target's colour
type decides what that means, through the [`ToneColor`] trait:

- **`Paper`** — the background.
- **`Faint`** — one step off paper: bar fills, tinted areas. Vanishes in
  black & white, so no fact may live in a Faint fill alone.
- **`Muted`** — one step off ink: drop shadows, captions, footer text.
  Becomes solid ink in black & white.
- **`Ink`** — titles, big numbers, strokes; anything load-bearing.

`ToneColor` is implemented here for [`Gray2`](embedded_graphics::pixelcolor::Gray2)
(the four levels map straight onto the hardware's 2-bit luma) and
[`BinaryColor`](embedded_graphics::pixelcolor::BinaryColor) (four levels
folded onto two: `Paper`/`Faint` -> `Off`, `Muted`/`Ink` -> `On`). It's a
public trait so a host-side simulator target only has to implement it to
render the same widgets.

## The `#[inline(never)]` stack discipline

Every function that builds a style or a font run is `#[inline(never)]`.
`embedded-graphics` styles and `u8g2-fonts`' glyph walker are chunky enough on
the stack that a handful inlined into one function overruns this crate's
`clippy.toml` `stack-size-threshold` (1024 bytes) — see the workspace root's
`.clippy.toml`. Each such function carries a comment saying so, and all text
goes through the single [`text`] primitive rather than each widget growing
its own.

That discipline stops at the crate boundary: composing a whole screen out of
several `#[inline(never)]` widgets in *one* caller function can still trip
the lint, because the rectangles, points and borrowed slices of several call
sites all live in that one frame. Split a screen into an `#[inline(never)]`
function per section to stay inside the budget.

## Families of widgets

Most of the kit reports numbers (`Card`, `Gauge`, `BarChart`, `Sparkline`,
`KeyValueList`, `ListRow`, `StatusBar`...). The [`schedule`] submodule reports
*time* instead: a `RoomBanner` free/busy sign, a `Timeline` strip, a
`DayColumn`, an `Agenda` and a `NextEvent` card, all built out of the same
vocabulary and the same black & white degradation rules.

## `no_std`, no `alloc`

Pure `core`, no heap. Depends on [`embedded-graphics`], [`u8g2-fonts`],
[`embedded-iconoir`] and [`heapless`] only.

[`embedded-graphics`]: https://docs.rs/embedded-graphics
[`u8g2-fonts`]: https://docs.rs/u8g2-fonts
[`embedded-iconoir`]: https://docs.rs/embedded-iconoir
[`heapless`]: https://docs.rs/heapless
[`ToneColor`]: https://docs.rs/epd-ui
[`Tone`]: https://docs.rs/epd-ui
[`text`]: https://docs.rs/epd-ui
[`schedule`]: https://docs.rs/epd-ui
