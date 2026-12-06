//! What the pusher's TLS connector reports on `/metrics`.

/// Why a TLS connection failed, for `jura_push_tls_error`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum TlsError {
    /// The server's certificate did not validate: unknown issuer, wrong name,
    /// expired, or a bad signature.
    Cert,
    /// The server sent a fatal alert.
    Alert,
    /// The server broke or did not support the protocol as offered.
    Peer,
    /// A record did not fit the inbound buffer.
    RecordTooLarge,
    /// The TCP connection failed or closed under the TLS layer.
    Io,
    /// Anything else, including the client's own limits.
    Other,
}

impl TlsError {
    /// Every class, in label order.
    pub const ALL: [Self; 6] = [
        Self::Cert,
        Self::Alert,
        Self::Peer,
        Self::RecordTooLarge,
        Self::Io,
        Self::Other,
    ];

    /// The `class` label value.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Cert => "cert",
            Self::Alert => "alert",
            Self::Peer => "peer",
            Self::RecordTooLarge => "record_too_large",
            Self::Io => "io",
            Self::Other => "other",
        }
    }
}

/// Counters and gauges of the TLS connector.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TlsStats {
    /// Completed full handshakes.
    pub full: u32,
    /// Completed handshakes that resumed a stored session.
    pub resumed: u32,
    /// Duration of the last completed handshake, in milliseconds.
    pub last_handshake_ms: Option<u32>,
    /// How the last connection failed; cleared by the next completed handshake.
    pub last_error: Option<TlsError>,
    /// The lowest free heap seen while a TLS connection was open, in bytes.
    pub heap_free_min: Option<u32>,
}

impl TlsStats {
    /// The longest rendering: every field set to its widest.
    pub const fn worst_case() -> Self {
        Self {
            full: u32::MAX,
            resumed: u32::MAX,
            last_handshake_ms: Some(u32::MAX),
            last_error: Some(TlsError::RecordTooLarge),
            heap_free_min: Some(u32::MAX),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_worst_case_error_is_the_longest_label() {
        let longest = TlsError::ALL.iter().map(|e| e.label().len()).max().unwrap();
        assert_eq!(
            TlsStats::worst_case().last_error.unwrap().label().len(),
            longest
        );
    }
}
