//! The runtime configuration's keys and value rules. The firmware's `config`
//! module owns the flash map and the values in force.

use core::fmt::Write;

/// The name a board goes by when nothing else says otherwise.
pub const DEFAULT_HOSTNAME: &str = "coffee";

/// Longest value any key accepts, i.e. the width of one stored slot.
/// Per-key limits are [`Key::max_len`] and are all `<=` this.
pub const MAX_VALUE_LEN: usize = 64;

/// One configurable value.
///
/// The discriminant is the map key on flash: renumbering silently
/// reinterprets stored values. Adding a variant is free (an unknown key is
/// never fetched).
///
/// Ids 4 and 5 are reserved: boards in the field hold values under them that a
/// new key would inherit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
#[repr(u8)]
pub enum Key {
    /// DHCP option 12 and the mDNS name (see the firmware's `net` and `mdns`).
    Hostname = 0,
    /// Wi-Fi station SSID.
    WifiSsid = 1,
    /// Wi-Fi station password. Unset — never stored, or cleared with an empty
    /// value — is an open network: the firmware's
    /// `net::WifiConfig::from_config` collapses it to an empty password.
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

    /// The position in [`Key::ALL`], for per-key arrays.
    pub const fn index(self) -> usize {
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
    pub const fn id(self) -> u8 {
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

    /// Whether the setup hotspot's form may store this key, given whether the
    /// board holds an OTA token.
    ///
    /// Whoever can join the hotspot can submit the form, so it reaches neither
    /// the push keys, which decide where the device token goes, nor a token
    /// that is already set, which guards the firmware.
    pub const fn settable_in_setup(self, has_ota_token: bool) -> bool {
        match self {
            Self::Hostname | Self::WifiSsid | Self::WifiPassword => true,
            Self::OtaToken => !has_ota_token,
            Self::PushUrl | Self::PushToken => false,
        }
    }

    /// Whether the value must never be printed back out. No log line or listing
    /// formats a secret value.
    pub const fn secret(self) -> bool {
        matches!(self, Self::WifiPassword | Self::OtaToken | Self::PushToken)
    }
}

const _: () = {
    let mut i = 0;
    while i < Key::ALL.len() {
        // Every per-key limit has to fit a `MAX_VALUE_LEN` slot.
        assert!(Key::ALL[i].max_len() <= MAX_VALUE_LEN);
        assert!(Key::ALL[i].index() == i);
        i += 1;
    }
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
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Source {
    /// Read out of the `nvs` map at boot.
    Flash,
    /// The compile-time fallback: a build-time value, or
    /// [`DEFAULT_HOSTNAME`].
    Baked,
    /// Neither: flash had nothing and the key has no compile-time fallback
    /// either. True for the token whenever `OTA_TOKEN` was unset or empty, and true
    /// for the Wi-Fi credentials on any board nothing has provisioned yet:
    /// they have no compile-time fallback at all.
    Unset,
}

impl Source {
    /// How [`describe`] and the boot log spell this.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Flash => "flash",
            Self::Baked => "baked in",
            Self::Unset => "unset",
        }
    }
}

/// Why a `POST /config` value was refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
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

/// Whether `value` may be stored under `key`.
///
/// - It must fit [`Key::max_len`].
/// - It may not be empty; that is a clear.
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
    if key == Key::PushUrl && crate::push::endpoint::Endpoint::parse(value).is_err() {
        return Err(SetError::Invalid);
    }
    // The backend's token grammar: printable ASCII, no space.
    if key == Key::PushToken && !value.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err(SetError::Invalid);
    }
    Ok(())
}

/// Whether the pairs of one request may be stored together.
///
/// A new `push_url` must come with a `push_token`: the board sends the token
/// to whatever the URL names, so a request that could change the URL alone
/// could collect a token its sender does not have.
///
/// # Errors
///
/// What is missing, for the response body.
pub fn check_together(entries: &[(Key, &str)]) -> Result<(), &'static str> {
    let has = |wanted| {
        entries
            .iter()
            .any(|(key, value)| *key == wanted && !value.is_empty())
    };
    if has(Key::PushUrl) && !entries.iter().any(|(key, _)| *key == Key::PushToken) {
        return Err("push_url needs push_token in the same request");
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

/// Writes the plain-text listing `GET /config` returns.
///
/// `lookup` answers a key's value in force and its source, or `None` when the
/// key is unset. A value is printed only when [`Key::secret`] is false, and a
/// secret is `(set)`/`(unset)`. Each set line names where the value came from.
///
/// Errors are the writer's ([`core::fmt::Write`] on a full `heapless::String`);
/// the caller decides what a truncated listing is worth.
pub fn describe<'a>(
    out: &mut impl Write,
    lookup: impl Fn(Key) -> Option<(&'a str, Source)>,
) -> core::fmt::Result {
    writeln!(
        out,
        "# runtime configuration; changes take effect on the next boot"
    )?;
    for key in Key::ALL {
        match (key.secret(), lookup(key)) {
            (false, Some((value, source))) => {
                writeln!(out, "{} = {} ({})", key.name(), value, source.label())
            }
            (true, Some((_, source))) => {
                writeln!(out, "{} = (set) ({})", key.name(), source.label())
            }
            (_, None) => writeln!(out, "{} = (unset)", key.name()),
        }?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_table() {
        let table = Key::ALL.map(|k| (k.id(), k.name(), k.max_len(), k.secret()));
        assert_eq!(
            table,
            [
                (0, "hostname", 32, false),
                (1, "wifi_ssid", 32, false),
                (2, "wifi_password", 64, true),
                (3, "ota_token", 64, true),
                (6, "push_url", 64, false),
                (7, "push_token", 64, true),
            ]
        );
        for key in Key::ALL {
            assert!(Key::from_name(key.name()) == Some(key));
        }
        assert_eq!(Key::from_name("Hostname"), None);
        assert_eq!(Key::from_name(""), None);
    }

    #[test]
    fn the_setup_form_reaches_no_secret_of_a_provisioned_board() {
        let settable = |has_token| {
            Key::ALL
                .into_iter()
                .filter(|key| key.settable_in_setup(has_token))
                .collect::<Vec<_>>()
        };
        let network = [Key::Hostname, Key::WifiSsid, Key::WifiPassword];
        assert_eq!(settable(true), network);
        assert_eq!(settable(false)[..3], network);
        assert_eq!(settable(false)[3..], [Key::OtaToken]);
    }

    #[test]
    fn length_is_checked_before_content() {
        for key in Key::ALL {
            let long = "\n".repeat(key.max_len() + 1);
            assert_eq!(check(key, &long), Err(SetError::TooLong));
            assert_eq!(check(key, ""), Err(SetError::Invalid));
            assert_eq!(check(key, "a\nb"), Err(SetError::Invalid));
            assert_eq!(check(key, "a\u{1b}b"), Err(SetError::Invalid));
        }
        assert_eq!(check(Key::WifiSsid, &"a".repeat(32)), Ok(()));
        assert_eq!(check(Key::WifiPassword, &"a".repeat(64)), Ok(()));
        // The limit counts bytes.
        assert_eq!(
            check(Key::WifiSsid, &"é".repeat(17)),
            Err(SetError::TooLong)
        );
        assert_eq!(check(Key::WifiSsid, "Café wifi 2.4"), Ok(()));
    }

    #[test]
    fn hostname_is_a_lowercase_dns_label() {
        for ok in ["coffee", "coffee-2", "2", "a--b"] {
            assert_eq!(check(Key::Hostname, ok), Ok(()), "{ok}");
        }
        for bad in ["Coffee", "-a", "a-", "a.b", "a b", "a_b", "café"] {
            assert_eq!(check(Key::Hostname, bad), Err(SetError::Invalid), "{bad}");
        }
    }

    #[test]
    fn push_values() {
        assert_eq!(check(Key::PushUrl, "https://example.com"), Ok(()));
        assert_eq!(check(Key::PushUrl, "http://10.0.0.1:8787"), Ok(()));
        assert_eq!(check(Key::PushUrl, "example.com"), Err(SetError::Invalid));
        assert_eq!(check(Key::PushToken, "!abc~123"), Ok(()));
        assert_eq!(check(Key::PushToken, "a b"), Err(SetError::Invalid));
        assert_eq!(check(Key::PushToken, "é"), Err(SetError::Invalid));
    }

    #[test]
    fn a_push_url_never_inherits_the_stored_token() {
        const URL: (Key, &str) = (Key::PushUrl, "https://example.com");
        assert!(check_together(&[URL]).is_err());
        assert!(check_together(&[(Key::Hostname, "coffee"), URL]).is_err());
        assert!(check_together(&[(Key::PushUrl, ""), URL]).is_err());
        assert_eq!(check_together(&[URL, (Key::PushToken, "t")]), Ok(()));
        assert_eq!(check_together(&[(Key::PushToken, "t"), URL]), Ok(()));
        // Clearing the token leaves nothing to send.
        assert_eq!(check_together(&[(Key::PushToken, ""), URL]), Ok(()));
        assert_eq!(check_together(&[(Key::PushUrl, "")]), Ok(()));
        assert_eq!(check_together(&[(Key::PushToken, "t")]), Ok(()));
        assert_eq!(check_together(&[(Key::OtaToken, "t")]), Ok(()));
        assert_eq!(check_together(&[]), Ok(()));
    }

    #[test]
    fn listing_redacts_secrets() {
        let mut out = heapless::String::<512>::new();
        describe(&mut out, |key| match key {
            Key::Hostname => Some(("coffee", Source::Baked)),
            Key::WifiSsid => Some(("office", Source::Flash)),
            Key::WifiPassword => Some(("hunter2", Source::Flash)),
            Key::OtaToken => Some(("s3cret", Source::Baked)),
            Key::PushUrl | Key::PushToken => None,
        })
        .unwrap();
        assert_eq!(
            out.as_str(),
            "# runtime configuration; changes take effect on the next boot\n\
             hostname = coffee (baked in)\n\
             wifi_ssid = office (flash)\n\
             wifi_password = (set) (flash)\n\
             ota_token = (set) (baked in)\n\
             push_url = (unset)\n\
             push_token = (unset)\n"
        );
    }

    #[test]
    fn error_messages() {
        assert_eq!(
            SetError::TooLong.message(),
            "value is too long for this key"
        );
        assert_eq!(
            SetError::Invalid.message(),
            "value is not allowed for this key"
        );
        assert_eq!(
            SetError::Storage.message(),
            "the config partition could not be written"
        );
    }
}
