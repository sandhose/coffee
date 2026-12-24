//! Host-testable core of the coffee bridge.
//!
//! Pure `core` — no embassy (but for the socket traits [`paced`] wraps, whose
//! crate pulls in `embassy-time`), no esp-hal, no alloc. The firmware crate cannot
//! host-test anything (`[lib] test = false`, target pinned to riscv32), so
//! everything with an edge case worth arguing about lives here
//! instead: the counter snapshot and its sanity window, the Prometheus
//! exposition, civil-time math, the on-flash record codec, the clock-offset
//! conversion between monotonic uptime and unix time, the brew-tracking state
//! machine that turns the session's polled samples into something to
//! render — and into the [`event::BrewEvent`] values the statistics are built
//! from — the parsing of what the two HTTP servers are sent, and the router
//! advertisement check the station's receive path runs on every frame.
//!
//! The firmware keeps what cannot move: the statics, the critical sections and
//! the timers. It converts `embassy_time::Instant` into [`clock::Uptime`] at
//! that seam and hands the parts of `/metrics` that are read off the chip in as
//! [`render::Diagnostics`].
//!
//! Design background: docs/archive/STATS.md at the repository root.

#![cfg_attr(not(test), no_std)]
#![warn(missing_docs)]

pub mod anchors;
pub mod brew;
pub mod care;
pub mod clock;
pub mod config;
pub mod event;
pub mod history;
pub mod label;
pub mod layout;
pub mod log_ring;
pub mod netinfo;
pub mod paced;
pub mod push;
pub mod ra;
pub mod reader;
pub mod record;
pub mod render;
pub mod request;
pub mod retained;
pub mod session;
pub mod setup;
pub mod snapshot;
pub mod status;
pub mod text;
pub mod time;
