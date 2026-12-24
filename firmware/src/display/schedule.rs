//! The [`Stamp`] gate a due redraw has to pass.

use coffee_screens::director::Screen;
use embassy_time::Instant;

use super::EPOCH_SECS;

/// The projection a refresh is decided on.
///
/// `screen` is what makes a switch always reach the glass: two screens can
/// hash to the same `content` (an empty dashboard and an empty anything do),
/// and skipping that refresh would leave the reader pressing a button that
/// visibly does nothing. `epoch` is the [`REDRAW_FLOOR`]-wide slot the render
/// falls in, so the floor is expressed as part of the gate rather than as a
/// second rule beside it; `content` is the selected screen's own projection.
///
/// [`REDRAW_FLOOR`]: super::REDRAW_FLOOR
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct Stamp {
    pub(super) screen: Screen,
    epoch: u64,
    content: u64,
}

impl Stamp {
    pub(super) const fn new(screen: Screen, content: u64, at: Instant) -> Self {
        Self {
            screen,
            epoch: at.as_secs() / EPOCH_SECS,
            content,
        }
    }
}
