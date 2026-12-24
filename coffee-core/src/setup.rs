//! The string handling the Wi-Fi provisioning fallback needs, kept here
//! because this is the crate that can host-test it.
//!
//! PROVISIONING.md is the design; the firmware side of it is
//! `firmware::provisioning` (the HTTP form, the softAP, the DHCP server) and
//! `firmware::display`'s provisioning screen. What lives here is everything
//! that is pure `&str` -> bytes and therefore has edge cases worth arguing
//! about on a laptop rather than on the glass:
//!
//! - [`wifi_qr_payload`] builds the `WIFI:` URI a phone camera turns into a
//!   "join this network?" prompt. Its escaping rules are the reason it is not
//!   a `write!`.
//! - [`fields`] plus [`percent_decode`] are the `application/x-www-form-
//!   urlencoded` reader the setup form posts through. Both are allocation-free
//!   and neither panics: a malformed body is a `Result`, never a slice index
//!   out of range.
//! - [`collect_form`] and [`check_form`] turn that body into the values to
//!   store, or into the [`FormRefusal`] to answer with.
//!
//! None of it knows what a `config::Key` is. The firmware passes the matching
//! and the validation in, because the keys, their length limits and their
//! rules live with the store (CONFIG.md).

use core::fmt;

use heapless::{String, Vec};

/// Why a percent-decode or a payload build did not produce a string.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum DecodeError {
    /// A `%` was not followed by two hexadecimal digits — including the case
    /// of a `%` at the very end of the input.
    BadEscape,
    /// A `%XX` pair decoded to a byte sequence that is not valid UTF-8.
    ///
    /// Percent-encoding is defined over bytes, so a form can legitimately
    /// carry any octet; a configuration *value* cannot, since the store holds
    /// `&str`. Rejecting here rather than replacing keeps the failure at the
    /// edge, where there is still a request to answer with a 400.
    NotUtf8,
    /// The decoded value does not fit the destination buffer.
    ///
    /// Not the same as "too long for this key": the buffer is the transport's
    /// ceiling and the key's limit is the store's. Both refuse, one after the
    /// other.
    TooLong,
}

impl DecodeError {
    /// One line of plain text, for a response body and a log line.
    pub const fn message(self) -> &'static str {
        match self {
            Self::BadEscape => "a % escape is not followed by two hex digits",
            Self::NotUtf8 => "a % escape decodes to something that is not UTF-8",
            Self::TooLong => "the value is longer than this form accepts",
        }
    }
}

impl fmt::Display for DecodeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.message())
    }
}

// -- the Wi-Fi join payload --------------------------------------------------

/// Characters that carry structure inside a `WIFI:` payload and therefore have
/// to be backslash-escaped inside a field.
///
/// `;` separates fields and `:` separates a field's tag from its value, so
/// both are unavoidable. `,` and `"` are in the same list purely because the
/// de-facto grammar (ZXing's, which is what every phone camera implements)
/// says they are, and a scanner that follows it would mis-split on an
/// unescaped one. `\` is here because it is the escape character itself.
const WIFI_QR_ESCAPES: [char; 5] = ['\\', ';', ':', ',', '"'];

/// Writes the `WIFI:` URI that joins a phone to a WPA2 network.
///
/// ```text
/// WIFI:T:WPA;S:coffee-setup;P:pour-me-a-cup;;
/// ```
///
/// This is the payload of the panel's first QR code (PROVISIONING.md). iOS and
/// Android both recognise it from the camera app with no third-party scanner
/// involved, which is why the provisioning screen shows a code rather than a
/// passphrase to type.
///
/// WPA2 only: the access point this describes is always
/// WPA2-Personal with a compile-time passphrase, so an `nopass` branch would be
/// a code path no build can reach. `out` is appended to, not cleared, so a
/// caller can build a payload into a buffer it already owns.
///
/// # Errors
///
/// [`DecodeError::TooLong`] if the payload does not fit `out`, which leaves
/// `out` holding a *truncated* payload — a caller that cares must treat the
/// error as "throw the buffer away", not as "use what is there".
pub fn wifi_qr_payload<const N: usize>(
    ssid: &str,
    passphrase: &str,
    out: &mut String<N>,
) -> Result<(), DecodeError> {
    push(out, "WIFI:T:WPA;S:")?;
    push_escaped(out, ssid)?;
    push(out, ";P:")?;
    push_escaped(out, passphrase)?;
    // Two: one ends the `P` field, one ends the payload.
    push(out, ";;")
}

/// Appends `text` with [`WIFI_QR_ESCAPES`] backslash-escaped.
fn push_escaped<const N: usize>(out: &mut String<N>, text: &str) -> Result<(), DecodeError> {
    for c in text.chars() {
        if WIFI_QR_ESCAPES.contains(&c) {
            out.push('\\').map_err(|_| DecodeError::TooLong)?;
        }
        out.push(c).map_err(|_| DecodeError::TooLong)?;
    }
    Ok(())
}

/// `push_str` with this module's error type.
fn push<const N: usize>(out: &mut String<N>, text: &str) -> Result<(), DecodeError> {
    out.push_str(text).map_err(|_| DecodeError::TooLong)
}

// -- the form page -----------------------------------------------------------

/// Writes `text` with the five characters that can escape an HTML attribute or
/// a text node replaced by their entities.
///
/// The setup form prefills the SSID and the hostname it already holds, and
/// both come off the configuration store rather than out of this firmware —
/// `config::check` rejects control characters but has no opinion about `<`,
/// and an SSID is allowed to contain one. Escaping five characters is the
/// whole of what a page with no scripts and no user-supplied markup needs; the
/// alternative is a page that a network called `"><script>` rewrites.
///
/// Both `<`/`>` (text nodes) and `&`/`"`/`'` (attribute values) are covered by
/// one function, so no call site can pick the wrong escaper.
///
/// # Errors
///
/// The writer's own — a full `heapless::String` — passed straight through, so
/// the caller decides what a truncated page is worth.
pub fn write_html_escaped(out: &mut impl fmt::Write, text: &str) -> fmt::Result {
    for c in text.chars() {
        match c {
            '&' => out.write_str("&amp;")?,
            '<' => out.write_str("&lt;")?,
            '>' => out.write_str("&gt;")?,
            '"' => out.write_str("&quot;")?,
            '\'' => out.write_str("&#39;")?,
            other => out.write_char(other)?,
        }
    }
    Ok(())
}

// -- the form body -----------------------------------------------------------

/// One `name=value` pair of a form body, still percent-encoded.
///
/// Both halves are borrowed out of the body and neither is decoded yet:
/// decoding needs a destination buffer, and whose buffer that is (and how big)
/// is the caller's business. Run each half through [`percent_decode`].
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Field<'a> {
    /// The field name as it appeared on the wire.
    pub name: &'a str,
    /// The field value as it appeared on the wire. Empty for `name=` and for a
    /// bare `name` with no `=` at all — a browser only ever sends the former,
    /// and both mean the same thing to a form.
    pub value: &'a str,
}

/// Splits an `application/x-www-form-urlencoded` body into its fields.
///
/// Empty segments are skipped, so a trailing `&` and a `&&` typo cost nothing.
/// Nothing is decoded and nothing is validated here; this is the `&` and `=`
/// half of the format, and [`percent_decode`] is the other one.
pub fn fields(body: &str) -> Fields<'_> {
    Fields { rest: body }
}

/// The iterator [`fields`] returns.
#[derive(Clone)]
pub struct Fields<'a> {
    rest: &'a str,
}

impl<'a> Iterator for Fields<'a> {
    type Item = Field<'a>;

    fn next(&mut self) -> Option<Field<'a>> {
        loop {
            if self.rest.is_empty() {
                return None;
            }
            let segment = match self.rest.split_once('&') {
                Some((segment, rest)) => {
                    self.rest = rest;
                    segment
                }
                None => core::mem::take(&mut self.rest),
            };
            if segment.is_empty() {
                continue;
            }
            // The *first* `=`: a value may contain more (a base64 token, a
            // passphrase), and a field name never can.
            return Some(match segment.split_once('=') {
                Some((name, value)) => Field { name, value },
                None => Field {
                    name: segment,
                    value: "",
                },
            });
        }
    }
}

/// Percent-decodes one form field into `out`, turning `+` into a space.
///
/// `out` is cleared first: this is a "give me the value" call, not an append,
/// and every caller uses a fresh buffer per field.
///
/// The `+`-for-space rule is the one thing that makes this *form* decoding
/// rather than URI decoding — it is a `application/x-www-form-urlencoded`
/// invention and a literal `+` arrives as `%2B`.
///
/// # Errors
///
/// [`DecodeError::BadEscape`] for a `%` that is not followed by two hex
/// digits, [`DecodeError::NotUtf8`] for escapes that decode to non-UTF-8
/// bytes, and [`DecodeError::TooLong`] when the result does not fit `out`.
/// `out`'s contents are unspecified after an error.
pub fn percent_decode<const N: usize>(raw: &str, out: &mut String<N>) -> Result<(), DecodeError> {
    // Decoded byte-wise and validated as UTF-8 at the end, because a
    // multi-byte character can legitimately arrive as a run of `%XX` escapes
    // (a `£` in an SSID is `%C2%A3`) and no single one of those bytes is a
    // `char`.
    let mut bytes: heapless::Vec<u8, N> = heapless::Vec::new();
    let raw = raw.as_bytes();
    let mut at = 0;

    while at < raw.len() {
        let byte = match raw[at] {
            b'+' => {
                at += 1;
                b' '
            }
            b'%' => {
                let hex = raw.get(at + 1..at + 3).ok_or(DecodeError::BadEscape)?;
                at += 3;
                (hex_digit(hex[0])? << 4) | hex_digit(hex[1])?
            }
            other => {
                at += 1;
                other
            }
        };
        bytes.push(byte).map_err(|_| DecodeError::TooLong)?;
    }

    let text = core::str::from_utf8(&bytes).map_err(|_| DecodeError::NotUtf8)?;
    out.clear();
    push(out, text)
}

/// One hexadecimal digit's value, in either case.
fn hex_digit(byte: u8) -> Result<u8, DecodeError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(DecodeError::BadEscape),
    }
}

/// Longest decoded field name [`collect_form`] looks up. A name that does not
/// fit is treated like one `lookup` does not know, so every key's name must.
pub const FIELD_NAME_MAX: usize = 32;

/// Why a submitted form cannot be applied. Every variant is a `400`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FormRefusal {
    /// A recognised field appeared twice.
    Repeated,
    /// A recognised field's value does not decode.
    Undecodable(DecodeError),
    /// The required field is absent or empty.
    MissingRequired,
    /// A value its key does not accept, with the store's reason.
    BadValue(&'static str),
}

/// Decodes a form body into one `(key, value)` per recognised field, in
/// arrival order. `out` is cleared first.
///
/// `lookup` resolves a decoded name to a key. A field it does not know, or
/// whose name will not decode, goes to `ignored` rather than failing the
/// submission: a portal browser may add fields of its own.
///
/// `N` must be at least the number of keys `lookup` can return.
///
/// # Errors
///
/// [`FormRefusal::Repeated`] or [`FormRefusal::Undecodable`], whichever comes
/// first in the body. `out` then holds the fields before it.
pub fn collect_form<K: Copy + PartialEq, const V: usize, const N: usize>(
    body: &str,
    out: &mut Vec<(K, String<V>), N>,
    lookup: impl Fn(&str) -> Option<K>,
    mut ignored: impl FnMut(),
) -> Result<(), FormRefusal> {
    out.clear();
    for field in fields(body) {
        let mut name: String<FIELD_NAME_MAX> = String::new();
        let named = match percent_decode(field.name, &mut name) {
            Ok(()) => lookup(&name),
            Err(_) => None,
        };
        let Some(key) = named else {
            ignored();
            continue;
        };
        if out.iter().any(|(seen, _)| *seen == key) {
            return Err(FormRefusal::Repeated);
        }

        let mut value = String::new();
        percent_decode(field.value, &mut value).map_err(FormRefusal::Undecodable)?;
        // Infallible: at most one entry per key, and `N` covers the keys.
        let _ = out.push((key, value));
    }
    Ok(())
}

/// Checks what [`collect_form`] collected: `required` has a value, and `check`
/// accepts every value. An empty value is not a value, so it is not checked.
///
/// # Errors
///
/// [`FormRefusal::MissingRequired`] before any [`FormRefusal::BadValue`].
pub fn check_form<K: Copy + PartialEq, const V: usize>(
    form: &[(K, String<V>)],
    required: K,
    check: impl Fn(K, &str) -> Result<(), &'static str>,
) -> Result<(), FormRefusal> {
    if !form
        .iter()
        .any(|(key, value)| *key == required && !value.is_empty())
    {
        return Err(FormRefusal::MissingRequired);
    }
    for (key, value) in form {
        if !value.is_empty() {
            check(*key, value).map_err(FormRefusal::BadValue)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, PartialEq, Eq, Debug)]
    enum Key {
        Ssid,
        Password,
    }

    type Form = Vec<(Key, String<8>), 2>;

    fn lookup(name: &str) -> Option<Key> {
        match name {
            "ssid" => Some(Key::Ssid),
            "password" => Some(Key::Password),
            _ => None,
        }
    }

    fn check(_: Key, value: &str) -> Result<(), &'static str> {
        assert!(!value.is_empty(), "an empty value is not checked");
        if value.contains('!') {
            return Err("not allowed");
        }
        Ok(())
    }

    /// Runs both passes, as a submission does, counting the ignored fields.
    fn submit(body: &str) -> Result<(Form, usize), FormRefusal> {
        let mut form = Form::new();
        let mut ignored = 0;
        collect_form(body, &mut form, lookup, || ignored += 1)?;
        check_form(&form, Key::Ssid, check)?;
        Ok((form, ignored))
    }

    fn pairs(form: &Form) -> std::vec::Vec<(Key, &str)> {
        form.iter().map(|(k, v)| (*k, v.as_str())).collect()
    }

    #[test]
    fn a_form_is_decoded_in_arrival_order() {
        let (form, ignored) = submit("password=a%26b&ssid=my+net").unwrap();
        assert_eq!(
            pairs(&form),
            [(Key::Password, "a&b"), (Key::Ssid, "my net")]
        );
        assert_eq!(ignored, 0);
    }

    #[test]
    fn a_field_name_is_decoded_before_it_is_looked_up() {
        let (form, _) = submit("%73sid=x").unwrap();
        assert_eq!(pairs(&form), [(Key::Ssid, "x")]);
    }

    #[test]
    fn fields_nobody_asked_for_are_ignored() {
        let long = "n".repeat(FIELD_NAME_MAX + 1);
        // Unknown, undecodable name, oversized name; none of the values
        // matters, not even one that would not decode, nor do repeats.
        let body = format!("other=1&other=%zz&%zz=1&{long}=1&ssid=x");
        let (form, ignored) = submit(&body).unwrap();
        assert_eq!(pairs(&form), [(Key::Ssid, "x")]);
        assert_eq!(ignored, 4);
    }

    #[test]
    fn an_empty_form_value_is_kept_and_not_checked() {
        let (form, _) = submit("ssid=x&password=").unwrap();
        assert_eq!(pairs(&form), [(Key::Ssid, "x"), (Key::Password, "")]);
    }

    #[test]
    fn a_repeated_form_field_is_refused_even_with_a_bad_value() {
        assert_eq!(submit("ssid=a&ssid=a"), Err(FormRefusal::Repeated));
        assert_eq!(submit("ssid=a&ssid=%zz"), Err(FormRefusal::Repeated));
    }

    #[test]
    fn an_undecodable_form_value_is_refused() {
        for (value, error) in [
            ("%zz", DecodeError::BadEscape),
            ("%ff", DecodeError::NotUtf8),
            ("123456789", DecodeError::TooLong),
        ] {
            assert_eq!(
                submit(&format!("ssid={value}")),
                Err(FormRefusal::Undecodable(error))
            );
        }
    }

    #[test]
    fn a_form_without_its_required_field_is_refused() {
        for body in ["", "password=x", "ssid=", "ssid=&password=!"] {
            assert_eq!(submit(body), Err(FormRefusal::MissingRequired), "{body}");
        }
    }

    #[test]
    fn a_form_value_its_key_does_not_accept_is_refused() {
        assert_eq!(
            submit("ssid=x&password=!"),
            Err(FormRefusal::BadValue("not allowed"))
        );
    }

    #[test]
    fn collecting_a_form_forgets_the_previous_one() {
        let mut form = Form::new();
        collect_form("ssid=a&password=b", &mut form, lookup, || {}).unwrap();
        collect_form("ssid=c", &mut form, lookup, || {}).unwrap();
        assert_eq!(pairs(&form), [(Key::Ssid, "c")]);
    }

    fn decode<const N: usize>(raw: &str) -> Result<String<N>, DecodeError> {
        let mut out = String::new();
        percent_decode(raw, &mut out)?;
        Ok(out)
    }

    #[test]
    fn wifi_payload_is_the_zxing_shape() {
        let mut out: String<96> = String::new();
        wifi_qr_payload("coffee-setup", "pour-me-a-cup", &mut out).unwrap();
        assert_eq!(out.as_str(), "WIFI:T:WPA;S:coffee-setup;P:pour-me-a-cup;;");
    }

    #[test]
    fn wifi_payload_escapes_the_structural_characters() {
        let mut out: String<96> = String::new();
        wifi_qr_payload(r#"a;b:c,d\e"f"#, "p;q", &mut out).unwrap();
        assert_eq!(out.as_str(), r#"WIFI:T:WPA;S:a\;b\:c\,d\\e\"f;P:p\;q;;"#);
    }

    #[test]
    fn wifi_payload_reports_a_buffer_it_does_not_fit() {
        // One byte short of the 42-byte payload above.
        let mut out: String<41> = String::new();
        assert_eq!(
            wifi_qr_payload("coffee-setup", "pour-me-a-cup", &mut out),
            Err(DecodeError::TooLong)
        );
    }

    #[test]
    fn wifi_payload_appends_rather_than_clears() {
        let mut out: String<64> = String::new();
        out.push_str("keep:").unwrap();
        wifi_qr_payload("n", "p", &mut out).unwrap();
        assert_eq!(out.as_str(), "keep:WIFI:T:WPA;S:n;P:p;;");
    }

    #[test]
    fn html_escaping_covers_attributes_and_text_nodes() {
        let mut out: String<128> = String::new();
        write_html_escaped(&mut out, r#"a&b<c>d"e'f"#).unwrap();
        assert_eq!(out.as_str(), "a&amp;b&lt;c&gt;d&quot;e&#39;f");
    }

    #[test]
    fn html_escaping_leaves_ordinary_text_alone() {
        let mut out: String<32> = String::new();
        write_html_escaped(&mut out, "Café 5GHz").unwrap();
        assert_eq!(out.as_str(), "Café 5GHz");
    }

    #[test]
    fn html_escaping_reports_a_writer_that_filled_up() {
        let mut out: String<4> = String::new();
        assert!(write_html_escaped(&mut out, "&&").is_err());
    }

    #[test]
    fn fields_splits_on_ampersand_and_the_first_equals() {
        let parsed: heapless::Vec<Field<'_>, 4> =
            fields("wifi_ssid=home&wifi_password=a=b=c").collect();
        assert_eq!(
            parsed.as_slice(),
            [
                Field {
                    name: "wifi_ssid",
                    value: "home"
                },
                Field {
                    name: "wifi_password",
                    value: "a=b=c"
                },
            ]
        );
    }

    #[test]
    fn fields_keeps_empty_values_and_drops_empty_segments() {
        let parsed: heapless::Vec<Field<'_>, 4> = fields("&a=&&b&").collect();
        assert_eq!(
            parsed.as_slice(),
            [
                Field {
                    name: "a",
                    value: ""
                },
                Field {
                    name: "b",
                    value: ""
                },
            ]
        );
    }

    #[test]
    fn fields_of_an_empty_body_is_empty() {
        assert_eq!(fields("").count(), 0);
        assert_eq!(fields("&&").count(), 0);
    }

    #[test]
    fn decoding_passes_ordinary_text_through() {
        assert_eq!(decode::<32>("MyNetwork").unwrap().as_str(), "MyNetwork");
    }

    #[test]
    fn decoding_turns_plus_into_a_space_and_percent_2b_into_a_plus() {
        assert_eq!(decode::<32>("a+b%2Bc").unwrap().as_str(), "a b+c");
    }

    #[test]
    fn decoding_accepts_either_hex_case() {
        assert_eq!(decode::<32>("%2f%2F").unwrap().as_str(), "//");
    }

    #[test]
    fn decoding_reassembles_a_multibyte_character() {
        assert_eq!(decode::<32>("caf%C3%A9").unwrap().as_str(), "café");
    }

    #[test]
    fn decoding_rejects_a_truncated_escape() {
        assert_eq!(decode::<32>("a%").unwrap_err(), DecodeError::BadEscape);
        assert_eq!(decode::<32>("a%4").unwrap_err(), DecodeError::BadEscape);
    }

    #[test]
    fn decoding_rejects_a_non_hex_escape() {
        assert_eq!(decode::<32>("%zz").unwrap_err(), DecodeError::BadEscape);
        assert_eq!(decode::<32>("%2g").unwrap_err(), DecodeError::BadEscape);
    }

    #[test]
    fn decoding_rejects_bytes_that_are_not_utf8() {
        assert_eq!(decode::<32>("%ff").unwrap_err(), DecodeError::NotUtf8);
    }

    #[test]
    fn decoding_rejects_a_value_that_does_not_fit() {
        assert_eq!(decode::<4>("abcde").unwrap_err(), DecodeError::TooLong);
        // The escape is what pushes it over, so the check cannot be on the
        // encoded length.
        assert_eq!(decode::<4>("abcd%20").unwrap_err(), DecodeError::TooLong);
    }

    #[test]
    fn decoding_an_empty_value_clears_the_buffer() {
        let mut out: String<8> = String::new();
        out.push_str("stale").unwrap();
        percent_decode("", &mut out).unwrap();
        assert!(out.is_empty());
    }
}
