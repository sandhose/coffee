//! Host-testable core of the coffee bridge.
//!
//! Pure `core` — no embassy, no esp-hal, no alloc. The firmware crate cannot
//! host-test anything (`[lib] test = false`, target pinned to riscv32 with
//! build-std), so everything with an edge case worth arguing about lives here
//! instead: the counter snapshot and its sanity window, the Prometheus
//! exposition, civil-time math, the on-flash record codec, the clock-offset
//! conversion between monotonic uptime and unix time, the brew-tracking state
//! machine that turns the session's polled samples into something to
//! render — and into the [`event::BrewEvent`] values the statistics are built
//! from — and the Wi-Fi provisioning form's string handling.
//!
//! The firmware keeps what genuinely cannot move: the statics, the critical
//! sections and the timers. It converts `embassy_time::Instant` into
//! [`clock::Uptime`] at that seam and hands the parts of `/metrics` that are
//! read off the chip in as [`render::Diagnostics`].
//!
//! Design reference: docs/archive/STATS.md at the repository root. Where this crate makes a
//! choice docs/archive/STATS.md left open, the doc comment says so.

#![cfg_attr(not(test), no_std)]
#![warn(missing_docs)]

pub mod brew;
pub mod care;
pub mod clock;
pub mod event;
pub mod history;
pub mod label;
pub mod mqtt;
pub mod reader;
pub mod record;
pub mod render;
pub mod setup;
pub mod snapshot;
pub mod time;
