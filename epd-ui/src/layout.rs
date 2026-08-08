//! Four rectangle helpers, and deliberately not a fifth.
//!
//! Widgets in this module are handed a [`Rectangle`] and draw inside it, so
//! *something* has to carve a 480x280 frame into header, cards and footer.
//! That something is these functions: inset a rectangle, split it into
//! columns, take a band off an edge. There is no constraint solver and no
//! flexbox, because the screens this drives are fixed layouts designed against
//! a fixed panel — the geometry is known at authoring time, and a solver would
//! only make it harder to read off which pixel a thing lands on.
//!
//! Everything here saturates rather than wrapping or panicking: an inset
//! bigger than the rectangle yields an empty rectangle at the far corner, not
//! a rectangle of negative size (which [`Size`] cannot represent anyway).

use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;

/// `area` inset by `by` pixels on all four sides.
#[must_use]
pub fn inset(area: Rectangle, by: i32) -> Rectangle {
    inset_xy(area, by, by)
}

/// `area` inset by `dx` on the left and right and `dy` on the top and bottom.
///
/// Negative values grow the rectangle, which is how a widget computes the
/// footprint its shadow needs.
#[must_use]
pub fn inset_xy(area: Rectangle, dx: i32, dy: i32) -> Rectangle {
    let width = shrink(area.size.width, dx);
    let height = shrink(area.size.height, dy);
    Rectangle::new(area.top_left + Point::new(dx, dy), Size::new(width, height))
}

/// One dimension of an inset rectangle: `size` minus twice `by`, floored at
/// zero.
fn shrink(size: u32, by: i32) -> u32 {
    let doubled = by.saturating_mul(2);
    if doubled >= 0 {
        size.saturating_sub(u32::try_from(doubled).unwrap_or(u32::MAX))
    } else {
        size.saturating_add(u32::try_from(-doubled).unwrap_or(u32::MAX))
    }
}

/// Split `area` into `N` equal columns separated by `gutter` pixels.
///
/// The width left over from the integer division stays on the right of the
/// last column rather than being spread around: a one- or two-pixel ragged
/// right edge is invisible, whereas columns of unequal width are not.
///
/// `N` is a const parameter so the result destructures — which is the point:
///
/// ```ignore
/// let [today, lifetime, water] = layout::columns::<3>(body, theme.card_gutter);
/// ```
#[must_use]
pub fn columns<const N: usize>(area: Rectangle, gutter: i32) -> [Rectangle; N] {
    let mut out = [Rectangle::new(area.top_left, Size::zero()); N];
    let Ok(count) = i32::try_from(N) else {
        return out;
    };
    if count == 0 {
        return out;
    }

    let total = i32::try_from(area.size.width).unwrap_or(i32::MAX);
    let width = ((total - (count - 1) * gutter) / count).max(0);
    let pitch = width + gutter;
    let size = Size::new(u32::try_from(width).unwrap_or(0), area.size.height);

    for (index, column) in out.iter_mut().enumerate() {
        let offset = i32::try_from(index).unwrap_or(0) * pitch;
        *column = Rectangle::new(area.top_left + Point::new(offset, 0), size);
    }
    out
}

/// Split a `height`-tall band off the top of `area`, returning `(band, rest)`.
///
/// The band and the rest do not overlap, so a header can be drawn in the first
/// and the body laid out in the second without either knowing the other's
/// size. A `height` past the bottom of `area` gives the whole of it as the
/// band and an empty rectangle as the rest.
#[must_use]
pub fn take_top(area: Rectangle, height: i32) -> (Rectangle, Rectangle) {
    let taken = u32::try_from(height).unwrap_or(0).min(area.size.height);
    let band = Rectangle::new(area.top_left, Size::new(area.size.width, taken));
    let rest = Rectangle::new(
        area.top_left + Point::new(0, i32::try_from(taken).unwrap_or(0)),
        Size::new(area.size.width, area.size.height - taken),
    );
    (band, rest)
}

/// Split a `height`-tall band off the bottom of `area`, returning
/// `(rest, band)` — same order as the pixels.
///
/// This is how a footer is reserved before the body is laid out, so a status
/// line cannot end up underneath a chart.
#[must_use]
pub fn take_bottom(area: Rectangle, height: i32) -> (Rectangle, Rectangle) {
    let taken = u32::try_from(height).unwrap_or(0).min(area.size.height);
    let (rest, band) = take_top(area, i32::try_from(area.size.height - taken).unwrap_or(0));
    (rest, band)
}

/// X of the pixel column just past the right edge of `area`.
///
/// What [`HorizontalAlignment::Right`](u8g2_fonts::types::HorizontalAlignment)
/// text should be anchored at, and shorter to read than
/// `area.top_left.x + area.size.width as i32` at every call site that needs
/// it.
#[must_use]
pub fn right(area: Rectangle) -> i32 {
    area.top_left.x + i32::try_from(area.size.width).unwrap_or(0)
}

/// Y of the pixel row just past the bottom edge of `area`.
#[must_use]
pub fn bottom(area: Rectangle) -> i32 {
    area.top_left.y + i32::try_from(area.size.height).unwrap_or(0)
}

/// X of the horizontal centre of `area` — where centred text anchors.
#[must_use]
pub fn centre_x(area: Rectangle) -> i32 {
    area.top_left.x + i32::try_from(area.size.width / 2).unwrap_or(0)
}
