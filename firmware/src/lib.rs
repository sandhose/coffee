#![no_std]

/// Which checkout this image was built from: `git describe --always --dirty`,
/// or `"unknown"` where `build.rs` could not ask (no `.git`, no `git`).
///
/// The one identity that distinguishes two builds of the same
/// [`VERSION`] — which is every build, since the crate version moves about
/// never. It is on the display's status screen so that "is the board running
/// what I just pushed?" is answerable at the machine, without a scrape.
pub const BUILD_ID: &str = env!("BUILD_ID");

/// The crate version from `Cargo.toml`, shown beside [`BUILD_ID`].
///
/// Kept alongside it rather than replaced by it: the version is what a human
/// says out loud, the build id is what actually identifies the image.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod ble;
pub mod brew;
pub mod button;
pub mod care;
pub mod clock;
pub mod config;
pub mod demo;
pub mod display;
pub mod history;
pub mod http;
pub mod led;
pub mod mdns;
pub mod metrics;
pub mod mqtt;
pub mod net;
pub mod nfc;
pub mod ota;
pub mod provisioning;
#[cfg(feature = "sim")]
pub mod sim;
pub mod status;
pub mod storage;
pub mod wdt;
