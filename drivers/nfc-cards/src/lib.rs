//! Reader-agnostic decoding of what an NFC card exposes.
//!
//! This crate sits one layer above a reader driver such as
//! [`pn532-async`](https://crates.io/crates/pn532-async). It knows nothing
//! about SPI, IRQ lines, or a particular controller's command set: everything
//! it does is expressed against the [`Transceive`] trait, whose one required
//! method sends an application-layer request to an already activated card and
//! hands back the reply. Any reader that can activate an ISO/IEC 14443 target and exchange
//! framed application data can implement it in a few lines, and then every
//! protocol module here works over that reader unchanged.
//!
//! # Where the trait lives
//!
//! There is no widely adopted async NFC trait in the Rust ecosystem the way
//! there is for buses ([`embedded-hal-async`](https://crates.io/crates/embedded-hal-async)).
//! The libnfc-based crates need `std` and a native library; the NDEF crates are
//! either GPL or not `no_std`. So the abstraction is defined here, kept tiny,
//! and left for the reader crate — or the binary wiring the two together — to
//! satisfy. Defining [`Transceive`] in this crate rather than in the reader
//! avoids a dependency cycle: the reader need not know this crate exists.
//!
//! # What "activated" means
//!
//! Every function here assumes the caller has already put a single target into
//! the activated state — for ISO/IEC 14443-4 cards that includes the
//! `RATS`/`PPS` handshake, which most readers do transparently on the first
//! exchange — and that the RF field stays up for the duration. Activation,
//! target selection and release are the reader's job, not this crate's.
//!
//! # The modules
//!
//! - [`fingerprint`] — pure classification from the anticollision result
//!   (ATQA + SAK + UID length). No card dialogue at all; it just names the chip
//!   and reports which of the other modules is worth running.
//! - [`ndef`] — decode an NDEF message (the near-universal data format: URLs,
//!   text, Wi-Fi credentials, vCards) into records. Pure parsing.
//! - [`ntag`] — NXP NTAG / MIFARE Ultralight: `GET_VERSION`, page reads,
//!   originality signature, and the NDEF payload most of these tags carry.
//! - [`mifare`] — MIFARE Classic: attempt authentication with well-known
//!   default keys and dump whatever they unlock.
//! - [`felica`] / [`type_b`] — decode the poll / activation response of FeliCa
//!   and ISO/IEC 14443 Type B cards into their identifiers.
//! - [`iso7816`] — ISO/IEC 7816-4 APDUs over an ISO/IEC 14443-4 card: discover
//!   which well-known applications (EMV payment, NDEF Type 4, eMRTD passport)
//!   are present, and read an NDEF Type 4 message. Identification only — it does
//!   not read cardholder or track data.
//!
//! # Requirements and Cargo features
//!
//! `#![no_std]`, but needs `alloc`: several modules collect card data into
//! [`alloc::vec::Vec`]. The binary must set up a global allocator.
//!
//! - **`defmt`** (off by default): derive `defmt::Format` on the public types.

#![no_std]
#![warn(missing_docs)]

extern crate alloc;

pub mod felica;
pub mod fingerprint;
pub mod iso7816;
pub mod mifare;
pub mod ndef;
pub mod ntag;
pub mod type_b;

#[cfg(test)]
mod test_util;

/// Exchange one application-layer request with an activated card.
///
/// This is the whole surface a reader has to provide. `tx` is the request as
/// the card's protocol expects it — for a PN532 that is the payload of an
/// `InDataExchange`, i.e. everything after the target number — and the reply,
/// including any card-level status byte, lands in `rx`. The implementor is
/// responsible only for the transport: it validates the reader's own status
/// (RF errors, framing) and surfaces those as [`Self::Error`], while leaving
/// every card-level status byte in `rx` for the protocol modules to interpret.
///
/// Returns the number of bytes written into `rx`.
///
/// The active target is captured by the implementor (the PN532 needs a target
/// number, for instance), so it does not appear here; that keeps this trait
/// reader-independent.
#[allow(
    async_fn_in_trait,
    reason = "the crate is used only from concrete async executors on \
    embedded targets, never behind `dyn`, so the missing `Send` bound the lint \
    warns about is not a concern — the same choice embedded-hal-async makes."
)]
pub trait Transceive {
    /// Whatever the underlying reader reports when the transport fails.
    type Error;

    /// Send `tx` to the activated card and copy its reply into `rx`.
    async fn transceive(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<usize, Self::Error>;

    /// Send `tx` to the card with no reader-side command interpretation, as
    /// raw bytes over the air.
    ///
    /// Most protocols want [`transceive`](Self::transceive), where the reader
    /// helps with framing (and, for some readers, MIFARE command semantics).
    /// But that help gets in the way for a handful of raw card commands whose
    /// opcodes collide with something the reader interprets — most notably a
    /// PN532's `InDataExchange`, which reads `0x60` as MIFARE `AUTHENTICATE`
    /// and so cannot pass an NTAG `GET_VERSION` (also `0x60`) through to the
    /// tag. [`ntag`](crate::ntag)'s extended commands (`GET_VERSION`,
    /// `READ_SIG`, `READ_CNT`) use this method for exactly that reason.
    ///
    /// The default implementation just forwards to
    /// [`transceive`](Self::transceive): a reader whose normal path does not
    /// reinterpret opcodes needs no separate raw path, and gets correct
    /// behaviour for free. A reader that does reinterpret (a PN532) should
    /// override this with its pass-through transport (`InCommunicateThru`).
    async fn transceive_raw(&mut self, tx: &[u8], rx: &mut [u8]) -> Result<usize, Self::Error> {
        self.transceive(tx, rx).await
    }
}

/// Something went wrong reading a card at the protocol layer.
///
/// The transport's own failures arrive wrapped in [`Self::Transport`]; the rest
/// describe a card that answered but not the way the protocol requires.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[cfg_attr(feature = "defmt", derive(defmt::Format))]
pub enum Error<E> {
    /// The reader's transport layer failed (an [`Transceive`] error).
    Transport(E),
    /// The card's reply was shorter than the protocol's smallest valid answer.
    ShortResponse,
    /// The reply was the right length but a field was out of range or
    /// self-inconsistent.
    BadResponse,
    /// The card returned a protocol-level status reporting failure. The value
    /// is the raw status, such as an ISO/IEC 7816-4 status word `SW1 SW2`; its
    /// meaning is protocol-specific.
    CardStatus(u16),
    /// The operation is not supported by this card, or not by this crate.
    Unsupported,
}

impl<E> From<E> for Error<E> {
    fn from(err: E) -> Self {
        Self::Transport(err)
    }
}
