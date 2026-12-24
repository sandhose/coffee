//! The runtime configuration store: a handful of strings on flash, read once
//! at boot and settable over HTTP.
//!
//! See CONFIG.md. The hostname, the Wi-Fi credentials and the bearer token are
//! per-board facts; keeping them on flash lets one OTA image run on every
//! board, and `POST /config` moves a board to a new network.
//!
//! ```text
//! "coffee", option_env!("OTA_TOKEN")     the compile-time fallbacks
//!            |
//!            v
//!   Values (one fixed slot per key, in .bss)  <-- overridden per key by
//!            |                                    whatever the map holds
//!            v
//!   net::hostname(), net::WifiConfig, http's bearer token
//! ```
//!
//! # Where it lives, and why `nvs`
//!
//! The `nvs` partition from `partitions.csv` (0x9000, 16 KiB). The name is
//! ESP-IDF's, but this bare-metal firmware has no ESP-IDF or NVS library (and
//! does not use `phy_init` either), so the four sectors are free. Using an
//! existing entry avoids a partition-table change, which would need a USB
//! reflash.
//!
//! # The format: `sequential_storage::map`
//!
//! One [`MapStorage`] over the whole four-sector range, `u8` keys ([`Key`]'s
//! discriminants) and `&[u8]` values (UTF-8, validated on the way in and on the
//! way out). The same crate the history rings use, in its other mode: a map
//! stores the *last* value written for a key, garbage-collects superseded ones
//! page by page, and CRCs every item.
//!
//! ## Why there is no identity sector
//!
//! The rings have one ([`crate::storage`]'s module docs explain why): espflash
//! does not erase a newly appearing partition's range, so a queue handed raw
//! garbage would "repair" its way to a plausible-looking empty ring and a
//! layout change that *moved* the rings would be invisible.
//!
//! Neither argument applies here.
//!
//! - The data is reconstructible. The worst case of misreading the whole
//!   partition is a board that comes up on its default hostname with no
//!   credentials, i.e. one that puts up its setup access point and asks to be
//!   told again (PROVISIONING.md). A ring's worst case is a year of history
//!   silently reinterpreted.
//! - The map's per-item CRCs are the check. An item whose header or data CRC
//!   does not verify is not a value; it is skipped, or (for a half-written
//!   page) repaired by erasure. Pre-existing app-image bytes cannot be mistaken
//!   for a stored hostname, and [`load`] additionally erases the range once if
//!   the map reports it as [`MapError::Corrupted`] outright.
//! - The range is fixed. It is a whole named partition, not a hand-computed
//!   sub-range of one, so there is no sub-layout version to get wrong.
//!
//! As a result, the first boot on a board that has never stored config logs
//! one round of repair/erase activity: a warning from here, or
//! `sequential-storage` re-erasing a page underneath.
//!
//! ## Wear
//!
//! An item is ~1 key byte + up to 64 value bytes + the map's per-item header,
//! word-aligned: call it 80 bytes, so ~48 per 4 KiB page and ~190 writes before
//! the four pages have all been recycled once. At 100k erase cycles that is
//! millions of `POST /config` calls. Nothing here needs to ration writes.
//!
//! # Boot and merge semantics
//!
//! [`load`] runs once, from `main`, after [`crate::storage::init`] and before
//! Wi-Fi comes up (the credentials are its input). It fills one [`Values`] with
//! the compile-time fallbacks, then overrides, per key, whatever the map has,
//! so a partially configured board is an ordinary state, and clearing a key
//! uncovers the fallback again.
//!
//! A write does not change the running values. [`Config::set`] touches flash
//! and nothing else; the accessors keep answering what [`load`] read. Applying
//! a change live would mean re-associating Wi-Fi, renaming the mDNS responder
//! and re-keying the bearer token mid-request; instead every change takes
//! effect on the next boot, which `POST /reboot` triggers.
//!
//! # Secrets
//!
//! Three of the keys are secrets ([`Key::secret`]). Nothing in this module
//! derives `Debug` or [`defmt::Format`] for anything that holds a value, no log
//! line here ever formats one (the [`Key`] is logged, never what was stored),
//! and [`describe`] — what `GET /config` returns — prints `(set)`/`(unset)` for
//! them. [`crate::net::WifiConfig`] follows the same rule.
//!
//! # Bootstrap
//!
//! `OTA_TOKEN` is the only value bakeable at build time: it is how a freshly
//! USB-flashed image has an authenticated `/update` before anything has been
//! stored. `.envrc` + `ota.sh` supply it, and `config.sh` is for what happens
//! after.
//!
//! The Wi-Fi credentials are not bakeable. A board with an empty `nvs` has
//! none, and [`crate::net`] answers that by putting up a setup access point
//! while [`crate::provisioning`] serves a form that writes these same keys,
//! through [`check`] and [`Config::set`]/[`Config::clear`] like every other
//! writer (PROVISIONING.md). An empty `wifi_password` is a clear, i.e. an open
//! network.

use core::fmt::Write;

use defmt::{debug, error, info, warn};
use embassy_futures::yield_now;
use embassy_sync::blocking_mutex::raw::NoopRawMutex;
use embassy_sync::mutex::Mutex;
use embassy_sync::once_lock::OnceLock;
use sequential_storage::Error as MapError;
use sequential_storage::cache::{Cache, Uncached};
use sequential_storage::map::{MapConfig, MapStorage};
use static_cell::StaticCell;

use crate::storage::{CONFIG_LABEL, CONFIG_SIZE, FlashError, FlashPartition, SECTOR_SIZE};

/// The name a board goes by when nothing else says otherwise.
pub const DEFAULT_HOSTNAME: &str = "coffee";

/// Longest value any key accepts, i.e. the width of one slot in [`Values`].
/// Per-key limits are [`Key::max_len`] and are all `<=` this.
const MAX_VALUE_LEN: usize = 64;

/// Scratch the map serialises through: one key byte plus the longest value,
/// rounded well past the flash word size.
///
/// `align(4)`: an unaligned source or destination sends esp-storage down its
/// hidden 4 KiB `FlashSectorBuffer` stack-frame path.
const VALUE_BUF_LEN: usize = 128;

/// One configurable value.
///
/// The discriminant is the map key on flash: renumbering silently
/// reinterprets stored values. Adding a variant is free (an unknown key is
/// never fetched).
///
/// Ids 4 and 5 are reserved: boards in the field hold values under them that a
/// new key would inherit.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
#[repr(u8)]
pub enum Key {
    /// DHCP option 12 and the mDNS name (see [`crate::net`], [`crate::mdns`]).
    Hostname = 0,
    /// Wi-Fi station SSID.
    WifiSsid = 1,
    /// Wi-Fi station password. Unset — never stored, or cleared with an empty
    /// value (see [`Config::set`]) — is an open network:
    /// [`crate::net::WifiConfig::from_config`] collapses it to an empty
    /// password.
    WifiPassword = 2,
    /// Bearer token for `/update`, `/update/revert`, `/config` and `/reboot`.
    OtaToken = 3,
    /// The coffee-log backend's base URL (see [`crate::push`]).
    PushUrl = 6,
    /// The coffee-log device token.
    PushToken = 7,
}

impl Key {
    /// Every key, in discriminant order. Also the order [`describe`] lists
    /// them in.
    pub const ALL: [Self; 6] = [
        Self::Hostname,
        Self::WifiSsid,
        Self::WifiPassword,
        Self::OtaToken,
        Self::PushUrl,
        Self::PushToken,
    ];

    /// Index into the per-key arrays in [`Values`], i.e. the position in
    /// [`Key::ALL`].
    const fn index(self) -> usize {
        match self {
            Self::Hostname => 0,
            Self::WifiSsid => 1,
            Self::WifiPassword => 2,
            Self::OtaToken => 3,
            Self::PushUrl => 4,
            Self::PushToken => 5,
        }
    }

    /// The map key on flash.
    const fn id(self) -> u8 {
        self as u8
    }

    /// How the HTTP API and `config.sh` spell this key.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Hostname => "hostname",
            Self::WifiSsid => "wifi_ssid",
            Self::WifiPassword => "wifi_password",
            Self::OtaToken => "ota_token",
            Self::PushUrl => "push_url",
            Self::PushToken => "push_token",
        }
    }

    /// The key `name` spells, if it spells one. The inverse of [`Key::name`].
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.name() == name)
    }

    /// Longest value this key accepts, in bytes.
    ///
    /// - `hostname`: 32, because that is `embassy-net`'s DHCP hostname buffer
    ///   (`dhcpv4-hostname` allocates exactly that) and a longer one would be
    ///   silently dropped rather than sent.
    /// - `wifi_ssid`: 32, the 802.11 SSID maximum.
    /// - `wifi_password`: 64, the WPA2-Personal passphrase maximum (a 64-char
    ///   hex PSK included).
    /// - `ota_token`: 64, comfortably past a 32-hex-character token.
    /// - `push_url`, `push_token`: 64, the slot width; the deployed URL is 39
    ///   bytes and the device token 64.
    pub const fn max_len(self) -> usize {
        match self {
            Self::Hostname | Self::WifiSsid => 32,
            Self::WifiPassword | Self::OtaToken | Self::PushUrl | Self::PushToken => MAX_VALUE_LEN,
        }
    }

    /// Whether the value must never be printed back out. See the module docs.
    pub const fn secret(self) -> bool {
        matches!(self, Self::WifiPassword | Self::OtaToken | Self::PushToken)
    }

    /// What this key is worth when flash has nothing for it.
    ///
    /// The only place a build-time value enters this firmware: `OTA_TOKEN`,
    /// which `build.rs` declares with `cargo:rerun-if-env-changed`.
    const fn fallback(self) -> Option<&'static str> {
        match self {
            Self::Hostname => Some(DEFAULT_HOSTNAME),
            // `None` keeps the Wi-Fi station from being brought up at all (see
            // `crate::net::start`); the setup access point supplies the
            // credentials instead (PROVISIONING.md).
            Self::WifiSsid | Self::WifiPassword => None,
            // `None` leaves the pusher inert.
            Self::PushUrl | Self::PushToken => None,
            // `None` takes the guarded routes off the table entirely (see
            // `crate::http`), so baking a token is how a fresh image gets an
            // authenticated `/update` at all.
            Self::OtaToken => option_env!("OTA_TOKEN"),
        }
    }
}

// Every per-key limit has to fit the slot `Values` gives it, or a stored value
// would be accepted on the way in and truncated on the way out.
const _: () = {
    let mut i = 0;
    while i < Key::ALL.len() {
        assert!(Key::ALL[i].max_len() <= MAX_VALUE_LEN);
        assert!(Key::ALL[i].index() == i);
        i += 1;
    }
    // The map serialises key + value into one buffer and rounds up to the flash
    // word size; too small a buffer fails every write with `BufferTooSmall`.
    assert!(VALUE_BUF_LEN > MAX_VALUE_LEN + 1);
    // `MapConfig::new` panics below this; four sectors is what `partitions.csv`
    // gives us and two is the floor.
    assert!(CONFIG_SIZE.is_multiple_of(SECTOR_SIZE));
    assert!(CONFIG_SIZE >= 2 * SECTOR_SIZE);
};

// The ids are a flash format, the names the HTTP API.
const _: () = {
    assert!(Key::Hostname.id() == 0);
    assert!(Key::WifiSsid.id() == 1);
    assert!(Key::WifiPassword.id() == 2);
    assert!(Key::OtaToken.id() == 3);
    assert!(Key::PushUrl.id() == 6);
    assert!(Key::PushToken.id() == 7);
    let mut i = 0;
    while i < Key::ALL.len() {
        assert!(!matches!(Key::ALL[i].id(), 4 | 5));
        i += 1;
    }
    assert!(matches!(Key::Hostname.name().as_bytes(), b"hostname"));
    assert!(matches!(Key::WifiSsid.name().as_bytes(), b"wifi_ssid"));
    assert!(matches!(
        Key::WifiPassword.name().as_bytes(),
        b"wifi_password"
    ));
    assert!(matches!(Key::OtaToken.name().as_bytes(), b"ota_token"));
    assert!(matches!(Key::PushUrl.name().as_bytes(), b"push_url"));
    assert!(matches!(Key::PushToken.name().as_bytes(), b"push_token"));
};

/// Where a value in force right now came from.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Source {
    /// Read out of the `nvs` map at boot.
    Flash,
    /// The compile-time fallback: an `option_env!` value, or
    /// [`DEFAULT_HOSTNAME`].
    Baked,
    /// Neither: flash had nothing and the key has no compile-time fallback
    /// either. True for the token whenever `OTA_TOKEN` was not set, and true
    /// for the Wi-Fi credentials on any board nothing has provisioned yet:
    /// they have no compile-time fallback at all (see [`wifi_configured`]).
    Unset,
}

impl Source {
    /// How [`describe`] spells this.
    const fn label(self) -> &'static str {
        match self {
            Self::Flash => "flash",
            Self::Baked => "baked in",
            Self::Unset => "unset",
        }
    }
}

/// The values in force for this boot: one fixed slot per key, filled once by
/// [`load`] and read-only afterwards.
///
/// Fixed slots: the whole thing is 396 bytes of `.bss`. No
/// `Debug`/`defmt::Format`, because three of the six slots are secrets.
struct Values {
    /// `bytes[key][..lens[key]]` is the value, valid UTF-8 by construction:
    /// [`Values::set`] is the only writer and it takes a `&str`.
    bytes: [[u8; MAX_VALUE_LEN]; Key::ALL.len()],
    lens: [u8; Key::ALL.len()],
    sources: [Source; Key::ALL.len()],
}

impl Values {
    /// Everything at its compile-time fallback.
    fn baked() -> Self {
        let mut values = Self {
            bytes: [[0; MAX_VALUE_LEN]; Key::ALL.len()],
            lens: [0; Key::ALL.len()],
            sources: [Source::Unset; Key::ALL.len()],
        };
        for key in Key::ALL {
            if let Some(fallback) = key.fallback() {
                // A fallback longer than the key's own limit is a build
                // mistake; refuse it rather than truncate it.
                if fallback.len() <= key.max_len() {
                    values.set(key, fallback, Source::Baked);
                } else {
                    warn!(
                        "config: the compile-time {} is longer than {=usize} bytes, ignoring it",
                        key,
                        key.max_len()
                    );
                }
            }
        }
        values
    }

    /// Overwrites one slot. `value` must already fit [`Key::max_len`].
    fn set(&mut self, key: Key, value: &str, source: Source) {
        let i = key.index();
        let len = value.len().min(MAX_VALUE_LEN);
        self.bytes[i][..len].copy_from_slice(&value.as_bytes()[..len]);
        self.lens[i] = len as u8;
        self.sources[i] = source;
    }

    /// The value in force for `key`, or `None` when it has none.
    ///
    /// The `from_utf8` cannot fail, since [`Values::set`] only ever copies a
    /// `&str` in.
    fn get(&self, key: Key) -> Option<&str> {
        let i = key.index();
        if self.sources[i] == Source::Unset {
            return None;
        }
        core::str::from_utf8(&self.bytes[i][..self.lens[i] as usize]).ok()
    }

    /// Where [`Values::get`] would get `key`'s value from.
    fn source(&self, key: Key) -> Source {
        self.sources[key.index()]
    }
}

/// The values in force, published by [`load`].
///
/// A [`OnceLock`] holding a reference rather than the [`Values`] itself: the
/// struct is filled in place inside a [`StaticCell`] (no 396-byte move through
/// a stack frame), and `try_get` is a plain `fn`, so [`hostname`] and friends
/// can be too.
static ACTIVE: OnceLock<&'static Values> = OnceLock::new();

/// The map plus the buffer it serialises through, and everything only one
/// writer at a time may touch.
///
/// One mutex around both, as in [`crate::storage::Rings`]: the flash underneath
/// is single-threaded anyway (the [`FlashPartition`] takes the shared flash
/// lock per operation), and the lock lets the buffer be shared rather than
/// duplicated per caller.
struct Store {
    map: ConfigMap,
    buf: ValueBuf,
}

/// The map: `u8` keys, `&[u8]` values, no cache.
///
/// Uncached, unlike the rings' [`Cache`]s: a scan here is at most four pages
/// holding at most eight live items ([`Key`]'s six and its two reserved ids),
/// six times per boot plus one write per `POST /config` line. The rings'
/// caches cost ~1.1 KiB of `.bss`.
type ConfigMap = MapStorage<u8, FlashPartition, Cache<Uncached, Uncached, Uncached, u8>>;

/// See [`VALUE_BUF_LEN`].
#[repr(align(4))]
struct ValueBuf([u8; VALUE_BUF_LEN]);

/// Holds [`Store`] for the rest of the program's life: it borrows the flash
/// singleton, which only exists once `main` has handed the peripheral over,
/// and a `Mutex<NoopRawMutex, _>` is not `Sync`.
static STORE: StaticCell<Mutex<NoopRawMutex, Store>> = StaticCell::new();

/// Write access to the config store, handed out by [`load`].
///
/// `Copy` and a pointer's worth of data, like [`crate::storage::Rings`]. Its
/// absence means there is no usable `nvs` partition: the accessors still work
/// (on the compile-time values), but nothing can be stored.
#[derive(Clone, Copy)]
pub struct Config(&'static Mutex<NoopRawMutex, Store>);

/// Why a `POST /config` value was refused.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum SetError {
    /// Longer than [`Key::max_len`].
    TooLong,
    /// Contains a control character, or is not a plain lowercase DNS label
    /// (hostnames only).
    Invalid,
    /// The map could not be written. The stored value, if there was one, is
    /// unchanged.
    Storage,
}

impl SetError {
    /// One line of plain text, for the response body and the log.
    pub const fn message(self) -> &'static str {
        match self {
            Self::TooLong => "value is too long for this key",
            Self::Invalid => "value is not allowed for this key",
            Self::Storage => "the config partition could not be written",
        }
    }
}

/// Reads the stored configuration, merges it over the compile-time fallbacks
/// and publishes the result.
///
/// Call exactly once, early in `main`: after [`crate::storage::init`] (which is
/// where `partition` comes from) and before Wi-Fi, since the credentials it
/// hands out are that bring-up's input. It is a handful of flash reads, plus
/// four sector erases on the one boot that finds a never-erased partition.
///
/// Returns the write handle, or `None` when there is no usable `nvs` partition
/// or its contents could not be read at all. That is not fatal to anything: the
/// accessors below answer from the fallbacks and `POST /config` reports 503.
pub async fn load(partition: Option<FlashPartition>) -> Option<Config> {
    static VALUES: StaticCell<Values> = StaticCell::new();
    let values = VALUES.init_with(Values::baked);

    let store = match partition {
        Some(partition) => open(partition, values).await,
        None => {
            warn!(
                "config: no '{}' partition view, using compile-time values only",
                CONFIG_LABEL
            );
            None
        }
    };

    for key in Key::ALL {
        // The value itself is only logged when it is not a secret.
        match (key.secret(), values.get(key)) {
            (false, Some(value)) => info!(
                "config: {} = {} ({})",
                key,
                value,
                values.source(key).label()
            ),
            (true, Some(_)) => info!("config: {} set ({})", key, values.source(key).label()),
            (_, None) => info!("config: {} unset", key),
        }
    }

    // Downgrades the `&'static mut` from the cell; nothing writes to the values
    // after this point, which enforces "changes apply on next boot".
    let values: &'static Values = values;
    // A second call would already have panicked above, in `VALUES.init_with`
    // (a `StaticCell` cannot be initialised twice), so `ACTIVE` can only ever
    // see one `init`.
    let _ = ACTIVE.init(values);

    // A warning on top of the info lines above: a board with no SSID does not
    // bring up its Wi-Fi station at all (see `crate::net::start`).
    if !wifi_configured() {
        warn!(
            "config: Wi-Fi credentials are unset — the station will not be brought up; the \
             setup access point is going up instead, and POST /config is the other way to \
             store credentials"
        );
    }
    if ota_token().is_none() {
        warn!(
            "config: no {} — /update, /update/revert, /config and /reboot are refused until one \
             is stored",
            Key::OtaToken
        );
    }

    store.map(|store| Config(STORE.init(Mutex::new(store))))
}

/// Opens the map on `partition` and merges every stored key into `values`.
///
/// A read failure gives up on the *rest* of the keys rather than on the store:
/// the keys already merged stay merged, and whatever could not be read keeps
/// its fallback. Only a range the map calls [`MapError::Corrupted`] outright
/// is erased; see the module docs.
async fn open(partition: FlashPartition, values: &mut Values) -> Option<Store> {
    let mut map = ConfigMap::new(
        partition,
        MapConfig::new(0..CONFIG_SIZE),
        Cache::new_uncached(),
    );
    let mut buf = ValueBuf([0; VALUE_BUF_LEN]);
    let mut corrupt = false;

    for key in Key::ALL {
        match map.fetch_item::<&[u8]>(&mut buf.0, &key.id()).await {
            // An empty value is how a cleared key is spelled: the map has no
            // `remove_item` without `MultiwriteNorFlash`, which the async
            // `storage::Flash` adapter does not implement.
            Ok(Some([])) => {
                debug!("config: {} is cleared in flash", key);
            }
            Ok(Some(stored)) => match core::str::from_utf8(stored) {
                Ok(value) if value.len() <= key.max_len() => values.set(key, value, Source::Flash),
                Ok(value) => warn!(
                    "config: stored {} is {=usize} bytes, over the {=usize} this key allows; \
                     ignoring it",
                    key,
                    value.len(),
                    key.max_len()
                ),
                Err(_) => warn!("config: stored {} is not valid UTF-8, ignoring it", key),
            },
            Ok(None) => {}
            Err(e) => {
                error!("config: cannot read {}: {}", key, e);
                corrupt = matches!(e, MapError::Corrupted { .. });
                break;
            }
        }
        // Nothing in a fetch yields (a read is a single ROM call and `Flash`
        // only yields after writes), and an uncached fetch is a page scan.
        // Six of them back to back should not be one uninterruptible poll.
        yield_now().await;
    }

    if corrupt {
        // Either a never-initialised range (espflash does not erase a partition
        // it did not write, so old bytes remain at 0x9000) or a damaged map.
        // The worst case of erasing is falling back to the compile-time values.
        warn!(
            "config: '{}' does not hold a usable map, erasing its {=u32} bytes once",
            CONFIG_LABEL, CONFIG_SIZE
        );
        if let Err(e) = map.erase_all().await {
            error!("config: erasing '{}' failed: {}", CONFIG_LABEL, e);
            return None;
        }
        info!("config: '{}' erased and ready", CONFIG_LABEL);
    }

    Some(Store { map, buf })
}

impl Config {
    /// Stores `value` for `key`, or refuses it.
    ///
    /// The map takes the shared flash mutex per operation (through
    /// [`FlashPartition`]), so a `POST /config` and an hourly history push
    /// interleave at sector granularity.
    ///
    /// This does not change the running configuration; see the module docs.
    /// `value` is never logged.
    pub async fn set(self, key: Key, value: &str) -> Result<(), SetError> {
        check(key, value)?;

        let mut store = self.0.lock().await;
        // Reborrowed so the map and the buffer can be borrowed at once: they
        // are disjoint fields of the same struct.
        let store = &mut *store;
        store
            .map
            .store_item(&mut store.buf.0, &key.id(), &value.as_bytes())
            .await
            .map_err(|e| store_failed(key, e))?;

        info!("config: {} stored ({=usize} bytes)", key, value.len());
        Ok(())
    }

    /// Clears `key`, so that the next boot falls back to the compile-time
    /// value.
    ///
    /// Spelled as an empty stored value rather than a removal: `remove_item`
    /// needs `MultiwriteNorFlash`, which the async `storage::Flash` adapter
    /// does not implement.
    pub async fn clear(self, key: Key) -> Result<(), SetError> {
        const EMPTY: &[u8] = &[];

        let mut store = self.0.lock().await;
        let store = &mut *store;
        store
            .map
            .store_item(&mut store.buf.0, &key.id(), &EMPTY)
            .await
            .map_err(|e| store_failed(key, e))?;

        info!("config: {} cleared", key);
        Ok(())
    }
}

/// Turns a failed map write into a log line and a [`SetError`].
///
/// `FullStorage` should be unreachable (eight live items cannot fill four
/// recycled pages) unless garbage happens to CRC as live items, in which case
/// the log line is the only clue.
fn store_failed(key: Key, error: MapError<FlashError>) -> SetError {
    error!("config: storing {} failed: {}", key, error);
    SetError::Storage
}

/// Whether `value` may be stored under `key`.
///
/// Public because [`crate::http`] validates a whole `POST /config` body before
/// writing any of it, so a typo on the third line does not leave the first two
/// applied. [`Config::set`] calls it too.
///
/// - It must fit [`Key::max_len`].
/// - It may not be empty; that is [`Config::clear`].
/// - It may not contain a control character. The wire format is `key=value`
///   lines, so a newline would silently become two settings, and `GET /config`
///   echoes values back, so a terminal escape would reach the reader.
/// - A hostname must additionally be a plain lowercase DNS label: `[a-z0-9-]`,
///   not starting or ending with `-`, as DHCP option 12 and mDNS both want.
/// - `push_url` must parse as an `http://` or `https://` endpoint, and
///   `push_token` must be printable ASCII without spaces.
pub fn check(key: Key, value: &str) -> Result<(), SetError> {
    if value.len() > key.max_len() {
        return Err(SetError::TooLong);
    }
    if value.is_empty() || value.chars().any(char::is_control) {
        return Err(SetError::Invalid);
    }
    if key == Key::Hostname && !is_dns_label(value) {
        return Err(SetError::Invalid);
    }
    if key == Key::PushUrl && coffee_core::push::endpoint::Endpoint::parse(value).is_err() {
        return Err(SetError::Invalid);
    }
    // The backend's token grammar: printable ASCII, no space.
    if key == Key::PushToken && !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(SetError::Invalid);
    }
    Ok(())
}

/// Whether `label` is a plain lowercase DNS label. See [`check`].
fn is_dns_label(label: &str) -> bool {
    !label.starts_with('-')
        && !label.ends_with('-')
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The values in force, or `None` before [`load`] has run.
fn values() -> Option<&'static Values> {
    ACTIVE.try_get().copied()
}

/// The name this board goes by on the network: DHCP option 12 and the mDNS
/// name (see [`crate::net::hostname`]).
pub fn hostname() -> &'static str {
    values()
        .and_then(|values| values.get(Key::Hostname))
        .unwrap_or(DEFAULT_HOSTNAME)
}

/// The Wi-Fi station SSID, or `None` on an unprovisioned board (flash is its
/// only source).
///
/// `None` here is what keeps [`crate::net::start`] from bringing up a station
/// at all, rather than associating with a network that does not exist (see
/// [`wifi_configured`]).
pub fn wifi_ssid() -> Option<&'static str> {
    values().and_then(|values| values.get(Key::WifiSsid))
}

/// The Wi-Fi station password, or `None` when nothing set one.
///
/// `None` reads like an empty password, i.e. an open network;
/// [`crate::net::WifiConfig::from_config`] does that collapsing.
pub fn wifi_password() -> Option<&'static str> {
    values().and_then(|values| values.get(Key::WifiPassword))
}

/// Bearer token for `/update`, `/update/revert`, `/config` and `/reboot`, or
/// `None`, which takes those routes off the table entirely (see
/// [`crate::http`]).
pub fn ota_token() -> Option<&'static str> {
    values().and_then(|values| values.get(Key::OtaToken))
}

/// The coffee-log backend URL, or `None` when unprovisioned.
pub fn push_url() -> Option<&'static str> {
    values().and_then(|values| values.get(Key::PushUrl))
}

/// The coffee-log device token, or `None` when unprovisioned. Never log it.
pub fn push_token() -> Option<&'static str> {
    values().and_then(|values| values.get(Key::PushToken))
}

/// Where the value in force for `key` came from: flash, the build, or nowhere.
pub fn source(key: Key) -> Source {
    values().map_or(Source::Unset, |values| values.source(key))
}

/// Whether the board has a Wi-Fi SSID to join at all.
///
/// Keyed on the SSID alone: an SSID with no password is an open network, so a
/// board given only an SSID is fully configured.
///
/// [`crate::net`] uses it (through [`crate::net::WifiConfig::from_config`]) to
/// decide whether to bring up a station at all, and the status screen uses it
/// to show "no wi-fi".
#[must_use]
pub fn wifi_configured() -> bool {
    wifi_ssid().is_some()
}

/// Writes the plain-text listing `GET /config` returns.
///
/// Lives here so that the module that knows which keys are secret is also the
/// one that formats them: a value is printed only when [`Key::secret`] is
/// false, and everything else is `(set)`/`(unset)`. Each line names where the
/// value came from.
///
/// Errors are the writer's ([`core::fmt::Write`] on a full `heapless::String`);
/// the caller decides what a truncated listing is worth.
pub fn describe(out: &mut impl Write) -> core::fmt::Result {
    writeln!(
        out,
        "# runtime configuration; changes take effect on the next boot"
    )?;
    for key in Key::ALL {
        let source = values().map_or(Source::Unset, |values| values.source(key));
        match (key.secret(), values().and_then(|values| values.get(key))) {
            (false, Some(value)) => {
                writeln!(out, "{} = {} ({})", key.name(), value, source.label())
            }
            (true, Some(_)) => writeln!(out, "{} = (set) ({})", key.name(), source.label()),
            (_, None) => writeln!(out, "{} = (unset)", key.name()),
        }?;
    }
    Ok(())
}
