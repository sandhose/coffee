//! The runtime configuration store: a handful of strings on flash that used to
//! be baked into the image (or not exist at all), read once at boot and
//! settable over HTTP.
//!
//! This is CONFIG.md. The point of it is a **generic OTA-able image**: the
//! hostname, the Wi-Fi credentials and the bearer token are per-board
//! facts, and as compile-time `option_env!` values they made every board's
//! firmware a different binary — reconfiguring one meant a rebuild and, for a
//! changed `OTA_TOKEN`, a rebuild you could only install over USB. With them on
//! flash, one image runs everywhere and `POST /config` is the way to move a
//! board to a new network.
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
//! ESP-IDF's; nothing in this bare-metal firmware has ever touched it — there
//! is no ESP-IDF, no NVS library, and `phy_init` next to it is equally unused —
//! so those four sectors were dead space with a partition-table entry already
//! pointing at them. Reusing them is what keeps this change out of
//! `partitions.csv` entirely, i.e. out of the "reflash the table over USB"
//! business that moving `stats` would be.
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
//! - **The data is reconstructible.** The worst case of misreading the whole
//!   partition is a board that comes up on its default hostname with no
//!   credentials — i.e. one that puts up its setup access point and asks to be
//!   told again (PROVISIONING.md), which is a five-minute round trip and not a
//!   loss. A ring's worst case is a year of history silently reinterpreted.
//! - **The map's per-item CRCs are the check.** An item whose header or data
//!   CRC does not verify is not a value; it is skipped, or (for a half-written
//!   page) repaired by erasure. Pre-existing app-image bytes cannot be mistaken
//!   for a stored hostname, and [`load`] additionally erases the range once if
//!   the map reports it as [`MapError::Corrupted`] outright.
//! - **The range is fixed.** It is a whole named partition, not a hand-computed
//!   sub-range of one, so there is no sub-layout version to get wrong.
//!
//! The visible consequence is that the **first boot on a board that has never
//! stored config logs one round of repair/erase activity** — a warning from
//! here, or `sequential-storage` quietly re-erasing a page underneath. That is
//! the format finding old flash contents where it expects erased flash, once.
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
//! the compile-time fallbacks, then overrides, per key, whatever the map has —
//! so a partially configured board is a perfectly ordinary state, and clearing
//! a key does not leave a hole, it uncovers the fallback again.
//!
//! **A write does not change the running values.** [`Config::set`] touches
//! flash and nothing else; the accessors keep answering what [`load`] read.
//! That is deliberate rather than lazy: re-associating Wi-Fi, renaming an mDNS
//! responder and re-keying a bearer token mid-request are three different
//! reconfiguration problems, and "it takes effect on the next boot" is one
//! sentence that is always true. `POST /reboot` is the other half of it.
//!
//! # Secrets
//!
//! Two of the keys are secrets ([`Key::secret`]). Nothing in this module
//! derives `Debug` or [`defmt::Format`] for anything that holds a value, no log
//! line here ever formats one (the [`Key`] is logged, never what was stored),
//! and [`describe`] — what `GET /config` returns — prints `(set)`/`(unset)` for
//! them. [`crate::net::WifiConfig`]'s deliberate non-derivation is the same
//! rule one layer up.
//!
//! # Bootstrap, and what is not here
//!
//! `OTA_TOKEN` is the one value still bakeable at build time, and that is the
//! whole of what a build now decides: it is how a freshly USB-flashed image has
//! an authenticated `/update` before anything has been stored. `.envrc` +
//! `ota.sh` still supply it, and `config.sh` is for what happens after.
//!
//! The Wi-Fi credentials are **not** bakeable — there is no `option_env!` for
//! them and no per-board image. A board with an empty `nvs` therefore has none,
//! which is exactly the case [`crate::net`] answers by putting up a setup
//! access point while [`crate::provisioning`] serves a form that writes these
//! same keys, through [`check`] and [`Config::set`]/[`Config::clear`] like
//! every other writer (PROVISIONING.md). Nothing about this module changes for
//! it — including the rule that an empty `wifi_password` is a *clear*, i.e. an
//! open network, which the form says out loud beside the field.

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

/// The name a board goes by when nothing else says otherwise — the value the
/// `HOSTNAME` const in [`crate::net`] used to be.
pub const DEFAULT_HOSTNAME: &str = "coffee";

/// The port [`mqtt_broker`] assumes when the stored value names only a host.
///
/// 1883, i.e. `minimq::MQTT_INSECURE_DEFAULT_PORT` — spelled out here rather
/// than imported so that this module keeps depending on nothing but flash.
/// There is no TLS in this firmware, so 8883 has no meaning for it.
pub const DEFAULT_MQTT_PORT: u16 = 1883;

/// Longest value any key accepts, i.e. the width of one slot in [`Values`].
/// Per-key limits are [`Key::max_len`] and are all `<=` this.
const MAX_VALUE_LEN: usize = 64;

/// Scratch the map serialises through: one key byte plus the longest value,
/// rounded well past the flash word size.
///
/// `align(4)` for the same reason every other flash buffer in this firmware is:
/// an unaligned source or destination sends esp-storage down its hidden 4 KiB
/// `FlashSectorBuffer` stack-frame path.
const VALUE_BUF_LEN: usize = 128;

/// One configurable value.
///
/// The discriminant is the map key on flash — **do not renumber**, that is a
/// silent re-interpretation of stored values. Adding a variant is free (an
/// unknown key is simply never fetched).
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
    /// Where to publish brew events: `host` or `host:port`, port
    /// [`DEFAULT_MQTT_PORT`] when unspelled (see [`mqtt_broker`]).
    ///
    /// **Unset is what turns the publisher off**, which is why it has no
    /// fallback: a board nobody has pointed at a broker must not spend a socket
    /// and a reconnect loop guessing at one (see [`crate::mqtt`]).
    MqttBroker = 4,
    /// Topic *prefix* the publisher hangs its topics off, e.g. `coffee/kitchen`
    /// for `coffee/kitchen/brew` and `coffee/kitchen/status`. Unset means
    /// `coffee/<hostname>` — see [`mqtt_topic`].
    MqttTopic = 5,
}

impl Key {
    /// Every key, in discriminant order. Also the order [`describe`] lists
    /// them in.
    pub const ALL: [Self; 6] = [
        Self::Hostname,
        Self::WifiSsid,
        Self::WifiPassword,
        Self::OtaToken,
        Self::MqttBroker,
        Self::MqttTopic,
    ];

    /// Index into the per-key arrays in [`Values`], i.e. the discriminant.
    const fn index(self) -> usize {
        self as usize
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
            Self::MqttBroker => "mqtt_broker",
            Self::MqttTopic => "mqtt_topic",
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
    /// - `ota_token`: 64, comfortably past the 32 hex characters `ota.sh`
    ///   suggests generating.
    /// - `mqtt_broker`: 64, which holds a fully qualified name and `:65535`
    ///   with room to spare; a LAN broker is `mqtt.lan` or an address.
    /// - `mqtt_topic`: 64. It is a prefix rather than a whole topic, and the
    ///   longest suffix hung off it is `/status`, so this bounds the topic
    ///   buffer in [`crate::mqtt`] rather than any protocol limit (MQTT's own
    ///   is 64 KiB).
    pub const fn max_len(self) -> usize {
        match self {
            Self::Hostname | Self::WifiSsid => 32,
            Self::WifiPassword | Self::OtaToken | Self::MqttBroker | Self::MqttTopic => {
                MAX_VALUE_LEN
            }
        }
    }

    /// Whether the value must never be printed back out. See the module docs.
    pub const fn secret(self) -> bool {
        matches!(self, Self::WifiPassword | Self::OtaToken)
    }

    /// What this key is worth when flash has nothing for it.
    ///
    /// The one place a build-time value can enter this firmware, so that "which
    /// build-time variables exist" is a question with a single answer: exactly
    /// one, `OTA_TOKEN`. It is not wired to a `cargo:rerun-if-env-changed`,
    /// which is why `ota.sh` touches a source file before building — see its
    /// comment.
    const fn fallback(self) -> Option<&'static str> {
        match self {
            Self::Hostname => Some(DEFAULT_HOSTNAME),
            // The credentials are not bakeable. `None` here is what takes Wi-Fi
            // station bring-up off the table entirely (see `crate::net::start`)
            // instead of associating with a network that does not exist, and
            // what the setup access point exists to fix (PROVISIONING.md) —
            // a per-board image is no longer the answer to "which network?".
            Self::WifiSsid | Self::WifiPassword => None,
            // The token is, and is the only one: `None` takes the guarded
            // routes off the table entirely (see `crate::http`), which is the
            // only safe default for remote code execution, so baking one is how
            // a fresh image gets an authenticated `/update` at all.
            Self::OtaToken => option_env!("OTA_TOKEN"),
            // The broker's `None` is load-bearing: it is what "no MQTT on this
            // board" is spelled as (see the variant's docs). The topic's is
            // only *technically* absent — its default is `coffee/<hostname>`,
            // which is not a `&'static str` because the hostname is not one
            // either, so `mqtt_topic`'s caller builds it. This table holds what
            // a *build* can decide, and neither of these is that.
            Self::MqttBroker | Self::MqttTopic => None,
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
    // word size; the check is cheap and the failure mode (`BufferTooSmall` on
    // every write) is not obvious from the outside.
    assert!(VALUE_BUF_LEN > MAX_VALUE_LEN + 1);
    // `MapConfig::new` panics below this; four sectors is what `partitions.csv`
    // gives us and two is the floor.
    assert!(CONFIG_SIZE.is_multiple_of(SECTOR_SIZE));
    assert!(CONFIG_SIZE >= 2 * SECTOR_SIZE);
};

/// Where a value in force right now came from.
#[derive(Clone, Copy, PartialEq, Eq, defmt::Format)]
pub enum Source {
    /// Read out of the `nvs` map at boot.
    Flash,
    /// The compile-time fallback: an `option_env!` value, or
    /// [`DEFAULT_HOSTNAME`].
    Baked,
    /// Neither — flash had nothing and the key has no compile-time fallback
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
/// Fixed slots rather than a packed arena because the whole thing is 264 bytes
/// of `.bss` and an arena would need offsets that are only interesting if the
/// bytes were scarce. Deliberately no `Debug`/`defmt::Format`: two of the
/// four slots are secrets.
struct Values {
    /// `bytes[key][..lens[key]]` is the value, valid UTF-8 by construction —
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
                // mistake, not a runtime condition: refuse it here rather than
                // truncating a password into something that half-works.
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
    /// The `from_utf8` cannot fail — [`Values::set`] only ever copies a `&str`
    /// in — but it is the honest way to get a `&str` back out of a byte slot,
    /// and `None` on the impossible branch is the right answer anyway.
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
/// struct is filled in place inside a [`StaticCell`] (no 335-byte move through
/// a stack frame), and `try_get` is a plain `fn`, which is what lets
/// [`hostname`] and friends be plain `fn`s too.
static ACTIVE: OnceLock<&'static Values> = OnceLock::new();

/// The map plus the buffer it serialises through, and everything only one
/// writer at a time may touch.
///
/// One mutex around both for the same reason [`crate::storage::Queues`] has
/// one: the flash underneath is single-threaded anyway (the [`FlashPartition`]
/// takes the shared flash lock per operation), and the lock is what lets the
/// buffer be shared rather than duplicated per caller.
struct Store {
    map: ConfigMap,
    buf: ValueBuf,
}

/// The map: `u8` keys, `&[u8]` values, no cache.
///
/// `Cache::new_uncached()` on purpose, unlike the rings' [`Cache`]s. A cache
/// buys back page scans, and a scan here is at most four pages holding at most
/// four live items — a handful of reads, four times, once per boot, plus one
/// write per `POST /config` line. The rings pay ~1.1 KiB of `.bss` for their
/// caches because a push happens hourly forever; this would pay for nothing.
type ConfigMap = MapStorage<u8, FlashPartition, Cache<Uncached, Uncached, Uncached, u8>>;

/// See [`VALUE_BUF_LEN`].
#[repr(align(4))]
struct ValueBuf([u8; VALUE_BUF_LEN]);

/// Holds [`Store`] for the rest of the program's life, for the same two reasons
/// [`crate::storage`]'s cells exist: it borrows the flash singleton, which only
/// exists once `main` has handed the peripheral over, and a
/// `Mutex<NoopRawMutex, _>` is not `Sync`.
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
/// **Call exactly once**, early in `main`: after [`crate::storage::init`]
/// (which is where `partition` comes from) and before Wi-Fi, since the
/// credentials it hands out are that bring-up's input. Everything it does is a
/// handful of flash reads — sub-millisecond next to the ring replay that
/// follows it — except on the one boot that finds a never-erased partition, and
/// even that is four sector erases.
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
        // The value itself is only logged when it is not a secret, and even
        // then only because "which SSID did this board actually pick?" is the
        // first question a boot log has to answer.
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
    // again after this point, which is the whole "changes apply on next boot"
    // rule made structural.
    let values: &'static Values = values;
    // A second call would already have panicked above, in `VALUES.init_with`
    // (a `StaticCell` cannot be initialised twice), so `ACTIVE` can only ever
    // see one `init`.
    let _ = ACTIVE.init(values);

    // Said once and loudly, after the per-key lines above, because "unset" is
    // not a state to have to notice in an info line: a board with no SSID will
    // not bring up its Wi-Fi station at all (see `crate::net::start`), and the
    // setup access point is the only way onto it until something says which
    // network to join.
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
/// gets the one blunt remedy this module has — see the module docs.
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
            // `storage::Flash` adapter does not implement, and the fallback is
            // what "cleared" means anyway.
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
        // Four of them back to back should not be one uninterruptible poll.
        yield_now().await;
    }

    if corrupt {
        // Either the very first boot with this feature — the range still holds
        // whatever app-image bytes espflash left at 0x9000, since it does not
        // erase a partition it did not write — or a genuinely damaged map.
        // Both mean the same thing for data whose worst case is "fall back to
        // the compile-time values", so erase it and carry on with a store that
        // works from now on.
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
    /// The write goes through the same [`FlashPartition`] discipline as
    /// everything else on this chip: the map takes the shared flash mutex per
    /// operation, so a `POST /config` and an hourly history push interleave at
    /// sector granularity, and the mutex is never held across an await that is
    /// not the flash operation itself.
    ///
    /// **This does not change the running configuration** — see the module
    /// docs. `value` is never logged.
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
    /// does not implement. The cost is one more superseded item for the map to collect,
    /// which is free at this size.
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
/// `FullStorage` is worth naming even though it should be unreachable — the map
/// recycles pages, and four live items in four of them cannot fill it — because
/// a range full of garbage that happens to CRC as live items is the one way to
/// get there, and then the log line is the only clue.
fn store_failed(key: Key, error: MapError<FlashError>) -> SetError {
    error!("config: storing {} failed: {}", key, error);
    SetError::Storage
}

/// Whether `value` may be stored under `key`.
///
/// Public because [`crate::http`] validates a whole `POST /config` body before
/// writing any of it — a typo on the third line should not leave the first two
/// applied — and because [`Config::set`] calls it anyway, so the two can never
/// disagree.
///
/// Rules, in order of how surprising they are:
///
/// - It must fit [`Key::max_len`].
/// - It may not be empty. That is not a value, it is [`Config::clear`].
/// - It may not contain a control character. The wire format is `key=value`
///   lines, so a newline would silently become two settings; the rest are
///   rejected because nothing legitimate needs them and a terminal escape in a
///   value that `GET /config` echoes back is not a trade worth making.
/// - A hostname must additionally be a plain lowercase DNS label: `[a-z0-9-]`,
///   not starting or ending with `-`. Both of its uses want one — DHCP option
///   12 and mDNS — and mDNS is case-insensitive but not punctuation-tolerant.
/// - An `mqtt_broker` must be something [`parse_broker`] can take apart, i.e.
///   the exact syntax the publisher will later have to resolve. Validating with
///   the parser rather than beside it is what keeps "stored successfully" from
///   meaning "will fail silently at 3 a.m.".
/// - An `mqtt_topic` must be a usable *prefix*: see [`is_topic_prefix`].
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
    if key == Key::MqttBroker && parse_broker(value).is_none() {
        return Err(SetError::Invalid);
    }
    if key == Key::MqttTopic && !is_topic_prefix(value) {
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

/// Splits an `mqtt_broker` value into a host and a port, or `None` when it is
/// not one.
///
/// `host` or `host:port`; a missing port is [`DEFAULT_MQTT_PORT`]. The host may
/// be a DNS name or an IPv4 literal — [`crate::mqtt`] tries a literal parse
/// before a DNS query, so both work without being spelled differently here.
///
/// **A bare IPv6 literal is deliberately not accepted.** Its colons are
/// ambiguous with the port separator, and the bracketed form is a URL
/// convention this key has no other reason to speak; a name (or the v4 address
/// every broker on a home LAN also has) is the way to reach one. Refusing it in
/// [`check`] is what makes that a stated limit rather than a value that stores
/// fine and then resolves to nothing.
///
/// The charset is what a hostname or a dotted-quad can consist of, letters
/// either case (DNS is case-insensitive, and a broker's name is not the mDNS
/// label a hostname has to be). A port must be a non-zero decimal `u16`: zero
/// means "any port" to a socket API and nothing at all to a broker.
pub fn parse_broker(value: &str) -> Option<(&str, u16)> {
    let (host, port) = match value.split_once(':') {
        Some((host, port)) => {
            let port: u16 = port.parse().ok()?;
            if port == 0 {
                return None;
            }
            (host, port)
        }
        None => (value, DEFAULT_MQTT_PORT),
    };
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-')
    {
        return None;
    }
    Some((host, port))
}

/// Whether `prefix` can have `/brew` and `/status` appended to it.
///
/// Three rules, all of them about the *joined* topic rather than about MQTT's
/// own permissiveness (which allows almost anything, empty levels included):
///
/// - **No wildcards.** `+` and `#` are subscription syntax; a publisher that
///   used one would either be rejected by the broker or, worse, publish to a
///   topic whose name contains a character every subscriber has to escape.
/// - **No empty levels**, which covers a leading `/`, a trailing `/` and a `//`
///   in one rule: `split('/')` yields an empty piece for each. A trailing slash
///   is the one somebody will actually type — `coffee/kitchen/` would publish
///   to `coffee/kitchen//brew`, which is a *different* topic that looks
///   identical in a log line.
/// - Non-empty, which [`check`] has already established.
fn is_topic_prefix(prefix: &str) -> bool {
    !prefix.contains(['+', '#']) && !prefix.split('/').any(str::is_empty)
}

/// The values in force, or `None` before [`load`] has run.
fn values() -> Option<&'static Values> {
    ACTIVE.try_get().copied()
}

/// The name this board goes by on the network — DHCP option 12 and the mDNS
/// name (see [`crate::net::hostname`]).
pub fn hostname() -> &'static str {
    values()
        .and_then(|values| values.get(Key::Hostname))
        .unwrap_or(DEFAULT_HOSTNAME)
}

/// The Wi-Fi station SSID, or `None` when nothing has ever said which network
/// to join — flash is the only thing that can, so that means an unprovisioned
/// board.
///
/// `None` here is what keeps [`crate::net::start`] from bringing up a station
/// at all, rather than associating with a network that does not exist (see
/// [`wifi_configured`]).
pub fn wifi_ssid() -> Option<&'static str> {
    values().and_then(|values| values.get(Key::WifiSsid))
}

/// The Wi-Fi station password, or `None` when nothing set one.
///
/// `None` reads exactly like an empty password — an open network — because an
/// SSID with no matching password means "open", not "half-configured".
/// [`crate::net::WifiConfig::from_config`] is where that collapsing happens.
pub fn wifi_password() -> Option<&'static str> {
    values().and_then(|values| values.get(Key::WifiPassword))
}

/// Bearer token for `/update`, `/update/revert`, `/config` and `/reboot`, or
/// `None` — which takes those routes off the table entirely (see
/// [`crate::http`]).
pub fn ota_token() -> Option<&'static str> {
    values().and_then(|values| values.get(Key::OtaToken))
}

/// The MQTT broker to publish brew events to, split into host and port, or
/// `None` when no broker is configured — which is what switches the publisher
/// off entirely (see [`crate::mqtt`]).
///
/// Already parsed, because [`check`] refuses anything [`parse_broker`] cannot
/// take apart: a stored value that reached this point *is* a host and a port,
/// so the caller has no syntax error left to handle. The `and_then` still
/// exists for the one case that outlives a stored value's validation — a key
/// written by an older firmware whose rules differed — and answering `None`
/// there is the same "no broker" the accessor already has a meaning for.
pub fn mqtt_broker() -> Option<(&'static str, u16)> {
    values()
        .and_then(|values| values.get(Key::MqttBroker))
        .and_then(parse_broker)
}

/// The configured MQTT topic prefix, or `None` for the default.
///
/// The default is `coffee/<hostname>` and is **not** returned here: it is two
/// strings joined, and this module hands out `&'static str`s that live in
/// [`Values`]' slots. [`crate::mqtt::topic_prefix`] is where the join happens,
/// which is also where the buffer that holds the result belongs.
pub fn mqtt_topic() -> Option<&'static str> {
    values().and_then(|values| values.get(Key::MqttTopic))
}

/// Where the value in force for `key` came from — flash, the build, or nowhere.
///
/// The accessors above hand back a value that reads the same either way, which
/// is the point of the merge; this is how a caller asks the question the value
/// itself cannot answer.
pub fn source(key: Key) -> Source {
    values().map_or(Source::Unset, |values| values.source(key))
}

/// Whether the board has a Wi-Fi SSID to join at all.
///
/// Keyed on the SSID alone, not the password: an SSID with no password is an
/// open network, a real and useful configuration, not a half-set one. So a
/// board given only an SSID — over `POST /config` or through the setup form —
/// is fully configured, and nothing here waits for a password that is never
/// coming.
///
/// A predicate rather than a screen or a metric, so that whatever wants to
/// surface it can, without this module knowing what that is — [`crate::net`]
/// uses it (through [`crate::net::WifiConfig::from_config`]) to decide
/// whether to bring up a station at all, and the status screen uses it to
/// show "no wi-fi".
#[must_use]
pub fn wifi_configured() -> bool {
    wifi_ssid().is_some()
}

/// Writes the plain-text listing `GET /config` returns.
///
/// Lives here rather than in [`crate::http`] so that the one place that knows
/// which keys are secret is also the one place that formats them: a value is
/// printed only when [`Key::secret`] is false, and everything else is
/// `(set)`/`(unset)`. Each line names where the value came from, which is the
/// question the endpoint actually exists to answer — "is this board still
/// running on what was compiled into it?".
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
