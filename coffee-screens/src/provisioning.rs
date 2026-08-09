//! The setup screen: two QR codes and the four strings behind them.
//!
//! What goes on the glass while the board is beaconing the setup hotspot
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
//! "setup" would leave a reader guessing which one they have. The SSID is on
//! the [`ProvisioningView`], i.e. it comes from the store by way of the
//! firmware's builder, not from anything this module knows.
//!
//! # The codes
//!
//! [`Codes`] is the encoder and nothing else: payloads in, [`QrCode`]s in the
//! caller's buffers out. It is called once per boot, from the firmware's `qr`
//! module, which owns those buffers and the memoisation — the payloads cannot
//! change while the firmware runs, so a redraw never re-encodes. This module is
//! handed the result through [`draw`]'s `codes` argument.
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

use coffee_l10n::L10n;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{PrimitiveStyle, Rectangle};
use epd_ui::{HorizontalAlignment, Theme, Tone, ToneColor, layout};
use heapless::String;
use qrcodegen_no_heap::{DataTooLong, QrCode, QrCodeEcc, Version};

use crate::band;
use crate::view::{ProvisioningView, SetupReason};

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
///
/// `codes` is what the firmware's `qr` module made of this view's hotspot
/// name, once per boot; `None` means the encoder refused a payload and the
/// text column below is the whole of the screen's answer.
#[inline(never)]
pub fn draw<D>(
    frame: &mut D,
    l10n: &L10n,
    view: &ProvisioningView,
    codes: Option<&Codes<'_>>,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let _ = frame.clear(Tone::Paper.color());

    let theme = &epd_ui::SERIF;
    let (top, rest) = layout::take_top(frame.bounding_box(), band::height(theme));
    band::draw(frame, theme, l10n, top, &view.band);

    let body = layout::inset_xy(rest, MARGIN_X, MARGIN_Y);
    let (reason, rest) = layout::take_top(body, REASON_H);
    draw_reason(frame, theme, reason, view);

    // The codes are only absent if the encoder refused a payload, which takes
    // an SSID far longer than the store accepts. The text column below still
    // says everything the codes do, so the screen degrades to "type it in"
    // rather than to a blank panel.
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
fn draw_reason<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &ProvisioningView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    // Short on purpose: one line of `theme.caption` across the body is about
    // eighty characters, and a sentence that runs off the glass is worse than
    // a terse one. ASCII only, for the reason `super::dashboard` documents at
    // length — the `_tf` font cuts stop at Latin-1.
    let mut line = String::<96>::new();
    match view.reason {
        SetupReason::NoCredentials => {
            let _ = line.push_str("No Wi-Fi credentials are stored.");
        }
        SetupReason::Unreachable => {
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
fn draw_panel<D>(
    frame: &mut D,
    theme: &Theme,
    area: Rectangle,
    code: Option<&QrCode<'_>>,
    caption: &str,
) where
    D: DrawTarget,
    D::Color: ToneColor,
{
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
fn draw_code<D>(frame: &mut D, area: Rectangle, code: &QrCode<'_>)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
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
/// said (mDNS).
///
/// The address is formatted from [`ProvisioningView::ap_address`] rather than
/// written out, so the glass cannot disagree with the radio.
#[inline(never)]
#[allow(
    clippy::large_stack_frames,
    reason = "already its own `#[inline(never)]` composition: the address and \
    local-name buffers plus the four-row label/value loop's own strings are \
    its floor rather than something a further split would shrink. Not \
    exercised while this crate lived in `firmware`, which never denied this \
    lint at the library root — only individual heavy call sites did."
)]
fn draw_details<D>(frame: &mut D, theme: &Theme, area: Rectangle, view: &ProvisioningView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    let mut address = String::<16>::new();
    let _ = write!(address, "{}", view.ap_address);

    let mut local = String::<48>::new();
    let _ = local.push_str(view.hostname);
    let _ = local.push_str(".local");

    let rows: [(&str, &str); 4] = [
        ("network", view.ap_ssid.as_str()),
        ("password", view.ap_passphrase),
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
//
// The encoder only: what a payload turns into, into buffers the caller owns.
// Where those buffers live, and the once-per-boot memoisation that fills them,
// is the firmware's `qr` module's — this half has no statics and nothing to
// log.

/// Largest QR version the encoder may grow to.
///
/// Ten is far past what either payload needs (the URL is version 2, the Wi-Fi
/// one version 3 or 4) and is what sizes the caller's three buffers: 408 bytes
/// each, against 3918 at version 40.
const MAX_VERSION: Version = Version::new(10);

/// Bytes each of the encoder's buffers needs at [`MAX_VERSION`].
pub const BUFFER_LEN: usize = MAX_VERSION.buffer_len();

/// Error-correction level asked for. `Medium` is the usual choice for a code
/// that is read off a clean surface at close range; `boostecl` below raises it
/// for free whenever the payload leaves room.
const ECC: QrCodeEcc = QrCodeEcc::Medium;

/// Longest `WIFI:` payload built here: a 32-character SSID with every
/// character escaped, plus the passphrase and the fixed frame.
pub const PAYLOAD_MAX: usize = 128;

/// Why a pair of codes could not be built. Reported rather than logged: the
/// wording of a failure belongs beside the statics that only fail once (the
/// firmware's `qr` module), not in a module that draws.
pub enum Refusal {
    /// The `WIFI:` payload did not fit [`PAYLOAD_MAX`] bytes, which takes an
    /// SSID the configuration store would not have accepted.
    Payload,
    /// The encoder refused a payload at [`MAX_VERSION`].
    Encode(DataTooLong),
}

/// The two encoded codes, borrowing the out-buffers they were built into.
pub struct Codes<'a> {
    /// `WIFI:T:WPA;S:<ssid>;P:<passphrase>;;`
    pub join: QrCode<'a>,
    /// The setup page's URL, as the caller spells it.
    pub url: QrCode<'a>,
}

impl<'a> Codes<'a> {
    /// Encode both payloads into `join_out` and `url_out`.
    ///
    /// `temp` is scratch the encoder needs and neither code keeps; the two
    /// out-buffers are what the codes then borrow, which is why they and not
    /// this call decide how long the pair lives.
    pub fn encode(
        ap_ssid: &str,
        ap_passphrase: &str,
        url: &str,
        temp: &mut [u8; BUFFER_LEN],
        join_out: &'a mut [u8; BUFFER_LEN],
        url_out: &'a mut [u8; BUFFER_LEN],
    ) -> Result<Self, Refusal> {
        let mut payload: String<PAYLOAD_MAX> = String::new();
        coffee_core::setup::wifi_qr_payload(ap_ssid, ap_passphrase, &mut payload)
            .map_err(|_| Refusal::Payload)?;

        Ok(Self {
            join: encode_one(payload.as_str(), temp, join_out)?,
            url: encode_one(url, temp, url_out)?,
        })
    }
}

/// One `encode_text` call with this module's parameters.
///
/// Never panics — an oversized payload is the `Err` arm — which is the whole
/// reason this crate was chosen over the ones that allocate.
fn encode_one<'a>(
    text: &str,
    temp: &mut [u8; BUFFER_LEN],
    out: &'a mut [u8; BUFFER_LEN],
) -> Result<QrCode<'a>, Refusal> {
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
    .map_err(Refusal::Encode)
}
