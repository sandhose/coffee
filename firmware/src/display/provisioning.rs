//! The setup screen: two QR codes and the four strings behind them.
//!
//! What goes on the glass while [`crate::net`] is beaconing the setup hotspot
//! (PROVISIONING.md). It is the one screen in this firmware that is an
//! *instruction* rather than a report, and it is laid out as one: a numbered
//! code to join the network, a numbered code to open the page, and the same
//! four facts in text beside them for anyone whose camera will not play along.
//!
//! # Honesty
//!
//! The first line under the band says **why** the hotspot is up, in those
//! words — "no Wi-Fi credentials are stored" and "cannot reach `<ssid>`" are
//! different problems with different remedies, and a screen that only said
//! "setup" would leave a reader guessing which one they have. The SSID comes
//! from [`crate::config::wifi_ssid`], i.e. from the store, not from anything
//! this module knows.
//!
//! # The codes
//!
//! Encoded once, on the first render of this screen, into three static
//! buffers ([`codes`]) — not per redraw. The payloads cannot change while the
//! firmware runs: the hotspot's name comes from the hostname, which is
//! read-only after boot, and the passphrase and URL are constants.
//!
//! Modules are drawn as filled rectangles through the ordinary
//! `embedded-graphics` path, at the largest whole number of pixels per module
//! that fits [`QR_BOX`] — whole numbers because a QR scanner reading a code
//! whose modules alternate between three and four pixels is a scanner reading
//! noise. The mandatory four-module quiet zone is part of that budget rather
//! than something the surrounding layout is trusted to provide.
//!
//! # Stack discipline
//!
//! One `#[inline(never)]` function per section, as [`epd_ui`]'s docs require
//! of callers and as [`super::status`] does.

use core::fmt::Write as _;
use core::sync::atomic::{AtomicBool, Ordering};

use coffee_l10n::L10n;
use defmt::warn;
use embassy_sync::once_lock::OnceLock;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use epd_ui::{HorizontalAlignment, Theme, Tone, layout};
use epd3in7::BwFrame;
use heapless::String;
use qrcodegen_no_heap::{QrCode, QrCodeEcc, Version};
use static_cell::ConstStaticCell;

use super::{ProvisioningView, band};
use crate::net::{self, Provisioning};

// -- geometry ----------------------------------------------------------------
//
// Read off the same 480x280 the other screens are: band, one honesty line,
// then a row of two code panels with a text column beside them.

/// Inset from the glass to the content, matching [`super::status`]'s.
const MARGIN_X: i32 = 10;
/// Inset under the band and above the bottom edge.
const MARGIN_Y: i32 = 6;

/// Height the honesty line takes off the top of the body.
const REASON_H: i32 = 20;
/// Baseline of that line, below the body's top.
const REASON_DY: i32 = 11;

/// Side of the square a code is fitted into, quiet zone included.
///
/// 150 px takes the URL code (25 modules plus 8 of quiet zone) to 4 px per
/// module and the Wi-Fi one (33 or 37 plus 8) to 3 — both comfortably above
/// the ~2 px per module a phone camera needs at arm's length, and both leaving
/// room for the text column beside them.
const QR_BOX: i32 = 150;
/// Gap between the two code panels, and between the second and the text
/// column.
const QR_GAP: i32 = 12;
/// Height a caption takes under a code panel.
const CAPTION_H: i32 = 16;
/// Baseline of that caption, below the caption band's top.
const CAPTION_DY: i32 = 11;

/// Pitch between two lines of the text column.
const TEXT_PITCH: i32 = 15;
/// Baseline of its first line, below the column's top.
const TEXT_DY: i32 = 10;

/// Quiet zone the QR specification requires around a code, in modules. Not
/// optional and not the layout's job — a code drawn flush against a caption is
/// a code that does not scan.
const QUIET: i32 = 4;

/// Paint the whole screen into `frame`.
#[inline(never)]
pub(crate) fn draw(frame: &mut BwFrame, l10n: &L10n, view: &ProvisioningView) {
    frame.fill(Tone::Paper.color());

    let theme = &epd_ui::SERIF;
    let (top, rest) = layout::take_top(frame.bounding_box(), band::height(theme));
    band::draw(frame, theme, l10n, top, &view.band);

    let body = layout::inset_xy(rest, MARGIN_X, MARGIN_Y);
    let (reason, rest) = layout::take_top(body, REASON_H);
    draw_reason(frame, theme, reason, view);

    // The codes are only absent if the encoder refused both payloads, which
    // takes an SSID far longer than the store accepts. The text column below
    // still says everything the codes do, so the screen degrades to "type it
    // in" rather than to a blank panel.
    let codes = codes(view.ap_ssid.as_str());

    let panels = layout::take_top(rest, QR_BOX + CAPTION_H).0;
    draw_panel(
        frame,
        theme,
        panel_at(panels, 0),
        codes.map(|codes| &codes.join),
        "1 \u{b7} join the hotspot",
    );
    draw_panel(
        frame,
        theme,
        panel_at(panels, 1),
        codes.map(|codes| &codes.url),
        "2 \u{b7} open the page",
    );

    let text = Rectangle::new(
        Point::new(panel_at(panels, 2).top_left.x, rest.top_left.y),
        Size::new(
            (layout::right(rest) - panel_at(panels, 2).top_left.x).max(0) as u32,
            rest.size.height,
        ),
    );
    draw_details(frame, theme, text, view);
}

/// The `index`-th slot of the code row, counting the text column as slot 2.
const fn panel_at(row: Rectangle, index: i32) -> Rectangle {
    Rectangle::new(
        Point::new(row.top_left.x + index * (QR_BOX + QR_GAP), row.top_left.y),
        Size::new(QR_BOX as u32, row.size.height),
    )
}

/// The one line that says why this screen is up at all.
///
/// Deliberately a sentence rather than a label: whoever is reading it has
/// walked over to a coffee machine that is showing them a QR code, and the
/// question they have is "why", not "what".
#[inline(never)]
fn draw_reason(frame: &mut BwFrame, theme: &Theme, area: Rectangle, view: &ProvisioningView) {
    // Short on purpose: one line of `theme.caption` across the body is about
    // eighty characters, and a sentence that runs off the glass is worse than
    // a terse one. ASCII only, for the reason `super::screen` documents at
    // length — the `_tf` font cuts stop at Latin-1.
    let mut line = String::<96>::new();
    match view.reason {
        Provisioning::NoCredentials => {
            let _ = line.push_str("No Wi-Fi credentials are stored.");
        }
        Provisioning::Unreachable => {
            let _ = line.push_str("Cannot reach ");
            // The store's SSID, never a guess. `None` here would mean the
            // credentials vanished between the failure and this render, which
            // cannot happen — the store is read-only after boot.
            let _ = line.push_str(view.ssid.unwrap_or("the stored network"));
            let _ = line.push_str(" - still trying.");
        }
    }

    epd_ui::text(
        frame,
        theme.caption,
        line.as_str(),
        Point::new(area.top_left.x, area.top_left.y + REASON_DY),
        HorizontalAlignment::Left,
        Tone::Ink,
    );
}

/// One numbered code panel: the code, then its caption underneath.
#[inline(never)]
fn draw_panel(
    frame: &mut BwFrame,
    theme: &Theme,
    area: Rectangle,
    code: Option<&QrCode<'static>>,
    caption: &str,
) {
    let (box_area, caption_area) = layout::take_top(area, QR_BOX);
    match code {
        Some(code) => draw_code(frame, box_area, code),
        // Says so rather than leaving a hole: a blank square beside a caption
        // that says "join the hotspot" is a screen lying by omission.
        None => epd_ui::text(
            frame,
            theme.caption,
            "(no code)",
            Point::new(layout::centre_x(box_area), box_area.top_left.y + QR_BOX / 2),
            HorizontalAlignment::Center,
            Tone::Muted,
        ),
    }

    epd_ui::text(
        frame,
        theme.label,
        caption,
        Point::new(layout::centre_x(area), caption_area.top_left.y + CAPTION_DY),
        HorizontalAlignment::Center,
        Tone::Ink,
    );
}

/// Paints one QR code, centred in `area`, at whole pixels per module.
#[inline(never)]
fn draw_code(frame: &mut BwFrame, area: Rectangle, code: &QrCode<'static>) {
    let modules = code.size() + 2 * QUIET;
    // At least one pixel per module: a code drawn at zero is nothing at all,
    // and one that overruns its box is still a code somebody can point a
    // camera at. Only reachable if `QR_BOX` is cut below ~45 px.
    let scale = (QR_BOX / modules).max(1);
    let side = modules * scale;
    let origin = Point::new(
        area.top_left.x + (QR_BOX - side) / 2,
        area.top_left.y + (QR_BOX - side) / 2,
    );

    let style = PrimitiveStyle::with_fill(Tone::Ink.color());
    let size = Size::new(scale as u32, scale as u32);
    for y in 0..code.size() {
        for x in 0..code.size() {
            if !code.get_module(x, y) {
                continue;
            }
            let at = Point::new(
                origin.x + (x + QUIET) * scale,
                origin.y + (y + QUIET) * scale,
            );
            let _ = Rectangle::new(at, size).into_styled(style).draw(frame);
        }
    }
}

/// The same four facts as text, for a reader with no camera.
///
/// `<hostname>.local` is offered under the address rather than instead of it:
/// the codes carry the literal IP because Android's `.local` resolution is
/// unreliable, and this is where the name that does work on Apple devices gets
/// said (see [`crate::mdns`]).
///
/// The address is formatted from [`crate::net::AP_ADDRESS`] rather than
/// written out, so the glass cannot disagree with the radio.
#[inline(never)]
fn draw_details(frame: &mut BwFrame, theme: &Theme, area: Rectangle, view: &ProvisioningView) {
    let mut address = String::<16>::new();
    let _ = write!(address, "{}", net::AP_ADDRESS);

    let mut local = String::<48>::new();
    let _ = local.push_str(crate::config::hostname());
    let _ = local.push_str(".local");

    let rows: [(&str, &str); 4] = [
        ("network", view.ap_ssid.as_str()),
        ("password", net::AP_PASSPHRASE),
        ("address", address.as_str()),
        ("or", local.as_str()),
    ];

    let mut y = area.top_left.y + TEXT_DY;
    for (label, value) in rows {
        // Small caps label over the value rather than beside it: the column is
        // ~136 px wide and a passphrase beside its own label would not fit.
        epd_ui::text(
            frame,
            theme.label,
            label,
            Point::new(area.top_left.x, y),
            HorizontalAlignment::Left,
            Tone::Muted,
        );
        y += TEXT_PITCH;
        epd_ui::text(
            frame,
            theme.caption,
            value,
            Point::new(area.top_left.x, y),
            HorizontalAlignment::Left,
            Tone::Ink,
        );
        y += TEXT_PITCH + 4;
    }
}

// -- the codes ---------------------------------------------------------------

/// Largest QR version the encoder may grow to.
///
/// Ten is far past what either payload needs (the URL is version 2, the Wi-Fi
/// one version 3 or 4) and is what sizes the three static buffers: 408 bytes
/// each, against 3918 at version 40.
const MAX_VERSION: Version = Version::new(10);

/// Bytes each of the encoder's buffers needs at [`MAX_VERSION`].
const BUFFER_LEN: usize = MAX_VERSION.buffer_len();

/// Error-correction level asked for. `Medium` is the usual choice for a code
/// that is read off a clean surface at close range; `boostecl` below raises it
/// for free whenever the payload leaves room.
const ECC: QrCodeEcc = QrCodeEcc::Medium;

/// Longest `WIFI:` payload built here: a 32-character SSID with every
/// character escaped, plus the passphrase and the fixed frame.
const PAYLOAD_MAX: usize = 128;

/// The two encoded codes, borrowing the static out-buffers below.
struct Codes {
    /// `WIFI:T:WPA;S:<ssid>;P:<passphrase>;;`
    join: QrCode<'static>,
    /// [`crate::net::AP_URL`].
    url: QrCode<'static>,
}

static CODES: OnceLock<Codes> = OnceLock::new();

/// Whether [`codes`] has already taken the static buffers.
///
/// Separate from [`CODES`] because the two answers differ: a failed encode
/// leaves the cells taken and the lock empty, and taking a
/// [`ConstStaticCell`] twice panics. This is what makes the first call the
/// only one either way.
static ENCODED: AtomicBool = AtomicBool::new(false);

/// The encoded codes, built on the first call and returned from a static
/// afterwards.
///
/// `None` only if a payload did not fit [`MAX_VERSION`], which for these two
/// payloads means an SSID the configuration store would not have accepted in
/// the first place. The screen draws the text column regardless.
fn codes(ap_ssid: &str) -> Option<&'static Codes> {
    if let Some(codes) = CODES.try_get() {
        return Some(codes);
    }
    if ENCODED.swap(true, Ordering::Relaxed) {
        return None;
    }

    static TEMP: ConstStaticCell<[u8; BUFFER_LEN]> = ConstStaticCell::new([0; BUFFER_LEN]);
    static JOIN_OUT: ConstStaticCell<[u8; BUFFER_LEN]> = ConstStaticCell::new([0; BUFFER_LEN]);
    static URL_OUT: ConstStaticCell<[u8; BUFFER_LEN]> = ConstStaticCell::new([0; BUFFER_LEN]);
    // Static rather than a local: 408 bytes on the stack of a function that
    // already holds two `&'static mut` buffers is exactly the kind of frame
    // the panel code is written to avoid.
    let temp = TEMP.take();

    let mut payload: String<PAYLOAD_MAX> = String::new();
    if coffee_core::setup::wifi_qr_payload(ap_ssid, net::AP_PASSPHRASE, &mut payload).is_err() {
        warn!(
            "display: the Wi-Fi QR payload does not fit {=usize} bytes",
            PAYLOAD_MAX
        );
        return None;
    }

    let join = encode(payload.as_str(), temp, JOIN_OUT.take())?;
    let url = encode(net::AP_URL, temp, URL_OUT.take())?;
    // Infallible: `ENCODED` above means nothing else has reached this line.
    let _ = CODES.init(Codes { join, url });
    CODES.try_get()
}

/// One `encode_text` call with this module's parameters, logging a refusal.
///
/// Never panics — an oversized payload is the `Err` arm — which is the whole
/// reason this crate was chosen over the ones that allocate.
fn encode(
    text: &str,
    temp: &mut [u8; BUFFER_LEN],
    out: &'static mut [u8; BUFFER_LEN],
) -> Option<QrCode<'static>> {
    QrCode::encode_text(
        text,
        temp,
        out,
        ECC,
        Version::MIN,
        MAX_VERSION,
        // No forced mask: let the encoder pick the one with the best penalty
        // score, which is what a scanner has an easier time with.
        None,
        // Raise the ECC level for free whenever the chosen version has room.
        true,
    )
    .inspect_err(|e| {
        warn!(
            "display: a QR payload did not fit: {}",
            defmt::Debug2Format(e)
        )
    })
    .ok()
}
