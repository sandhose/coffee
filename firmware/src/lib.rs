#![no_std]

/// Which checkout this image was built from: `git describe --always --dirty`,
/// or `"unknown"` where `build.rs` could not ask (no `.git`, no `git`).
///
/// The only identity that distinguishes two builds of the same [`VERSION`],
/// which rarely changes. Shown on the display's status screen.
pub const BUILD_ID: &str = env!("BUILD_ID");

/// The crate version from `Cargo.toml`, shown beside [`BUILD_ID`].
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub mod ble;
pub mod boot;
pub mod brew;
pub mod bsp;
pub mod button;
pub mod care;
pub mod clock;
pub mod config;
pub mod crypto;
pub mod demo;
pub mod display;
pub mod exposition;
pub mod history;
pub mod http;
pub mod led;
pub mod logs;
pub mod machine;
pub mod mdns;
pub mod memory;
pub mod net;
pub mod nfc;
pub mod observe;
pub mod ota;
pub mod provisioning;
pub mod push;
pub mod restart;
pub mod retained;
pub mod scratch;
#[cfg(feature = "sim")]
pub mod sim;
pub mod status;
pub mod storage;
pub mod wdt;
