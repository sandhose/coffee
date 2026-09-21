//! The host-side preview harness: the bridge from a panel framebuffer to an
//! image, and the catalogue of what is worth drawing into one.
//!
//! Every screen in `coffee-screens` is generic over `D: DrawTarget` with a
//! `ToneColor` bound on its colour, and both of `epd3in7`'s framebuffers build
//! and draw perfectly well on a host. Put those two facts together and the
//! panel's own pixels are available to a `cargo test` — which is all this
//! crate is. It adds no rendering of its own: it fills a real [`BwFrame`] or
//! [`Gray4Frame`], reads the bits back out through their `pixel` accessors and
//! paints each one a colour.
//!
//! # What that buys
//!
//! - **Review without hardware.** `cargo run --bin gallery` writes every
//!   screen, at both depths, into `target/screens/`.
//! - **Regression tests with eyes.** The render suite in `tests/` asserts the
//!   things a person would otherwise have to notice: that a screen is not
//!   blank, not solid black, and — the one that has been asserted in prose for
//!   as long as the brewing screen has existed — that its animated stage lands
//!   on exactly the same pixels whether it arrives as a full frame or through
//!   the partial window.
//!
//! # The inversion trap
//!
//! [`BinaryColor::On`] means **ink** in this stack: `epd_ui`'s `ToneColor` maps
//! the two dark tones onto `On`, and `epd3in7` packs `On` as a cleared bit,
//! which the panel prints black. `embedded-graphics`' own
//! `From<BinaryColor> for Rgb888` goes the other way — `On` is `WHITE` there,
//! because in the usual LED-matrix reading a lit pixel is a bright one. Letting
//! that conversion anywhere near this pipeline produces a photographic negative
//! of every screen, which is exactly wrong and just plausible enough to be
//! committed. So the mapping here is spelled out by hand, in [`shade`], and is
//! never obtained by `.into()`.

use coffee_l10n::L10n;
use coffee_screens::fixtures::{self, BrewStage, BrewVariant, Scene};
use coffee_screens::provisioning::{BUFFER_LEN, Codes};
use coffee_screens::view::{BrewingView, CareView, NfcView, ProvisioningView, StatusView, View};
use coffee_screens::{brewing, care, dashboard, nfc, provisioning, status};
use embedded_graphics::pixelcolor::{BinaryColor, Gray2, Rgb888};
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::Rectangle;
use embedded_graphics_simulator::{OutputSettingsBuilder, SimulatorDisplay};
use epd_ui::ToneColor;
use epd3in7::{BwFrame, Gray4Frame, PartialFrame, Rotation};
use image::RgbImage;

// -- palettes ----------------------------------------------------------------

/// The four tones, as colours to look at.
///
/// A preview palette, not a panel one: the hardware has exactly four levels
/// and no say in what they look like on an LCD. Two of these exist so that
/// "what does this screen look like" and "which level is this pixel actually
/// on" are separate questions with separate pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// The background: `Tone::Paper`, level 3.
    pub paper: Rgb888,
    /// `Tone::Faint`, level 2 — and, on a 1bpp frame, folded into paper.
    pub faint: Rgb888,
    /// `Tone::Muted`, level 1 — folded into ink at 1bpp.
    pub muted: Rgb888,
    /// `Tone::Ink`, level 0.
    pub ink: Rgb888,
}

/// What the panel roughly looks like across a kitchen.
///
/// Warm off-white rather than `#FFFFFF`, near-black rather than `#000000`, and
/// two mids weighted towards the light end — which is where they sit on real
/// e-paper, whose grey levels are much closer to its white than a linear ramp
/// suggests. This is the palette the gallery uses, because the question it
/// answers is "would a person read this".
pub const PANEL: Palette = Palette {
    paper: Rgb888::new(0xF2, 0xF0, 0xEA),
    faint: Rgb888::new(0xC8, 0xC4, 0xB8),
    muted: Rgb888::new(0x6E, 0x6A, 0x60),
    ink: Rgb888::new(0x1A, 0x1A, 0x1A),
};

/// The four levels as an even ramp: 255, 170, 85, 0.
///
/// Deliberately unflattering. [`PANEL`] compresses the mids, which is honest
/// about the hardware and useless for the one question a calibration image has
/// to answer — *which of the four levels is this pixel on* — so the gallery
/// emits one screen through this as well, and a tone that is hard to tell from
/// its neighbour here is a tone that will be impossible to tell apart on glass.
pub const LINEAR: Palette = Palette {
    paper: Rgb888::new(0xFF, 0xFF, 0xFF),
    faint: Rgb888::new(0xAA, 0xAA, 0xAA),
    muted: Rgb888::new(0x55, 0x55, 0x55),
    ink: Rgb888::new(0x00, 0x00, 0x00),
};

/// Pixel scale the gallery renders at.
///
/// Two, because a 480x280 panel is a postage stamp on a modern display and the
/// dashboard's captions are 8 px tall. Whole-number scaling only — every pixel
/// becomes exactly a 2x2 block, so nothing is resampled and a hairline stays a
/// hairline.
pub const SCALE: u32 = 2;

/// Pixel scale the golden image and the contact sheets are rendered at.
///
/// One. A golden is compared byte for byte and committed to the repository, so
/// it has no business being four times larger than the pixels it is asserting.
pub const NATIVE_SCALE: u32 = 1;

// -- the bridge --------------------------------------------------------------

/// One 1bpp pixel's colour. **The inversion trap lives here** — see the module
/// docs.
const fn shade(color: BinaryColor, palette: Palette) -> Rgb888 {
    match color {
        // `On` is ink. Not white. Never `.into()`.
        BinaryColor::On => palette.ink,
        BinaryColor::Off => palette.paper,
    }
}

/// One 2bpp pixel's colour.
///
/// [`Gray2`]'s luma *is* the panel's level, which is the same identity
/// `epd_ui`'s `ToneColor for Gray2` is written against: 3 is paper and 0 is
/// ink.
fn level(color: Gray2, palette: Palette) -> Rgb888 {
    match color.luma() {
        3 => palette.paper,
        2 => palette.faint,
        1 => palette.muted,
        _ => palette.ink,
    }
}

/// A full-screen black & white frame, in the rotation the firmware uses.
///
/// [`Rotation::Rotate90`], exactly as `firmware::display::run` builds it: the
/// 280x480 portrait panel presented as a 480x280 landscape surface. Every
/// screen's geometry is read off that landscape, so a preview built any other
/// way would be a preview of a layout nobody ships.
#[must_use]
pub fn bw_frame() -> BwFrame {
    BwFrame::with_rotation(Rotation::Rotate90)
}

/// A full-screen 4-level grayscale frame, in the same rotation.
#[must_use]
pub fn gray4_frame() -> Gray4Frame {
    Gray4Frame::with_rotation(Rotation::Rotate90)
}

/// The brewing screen's animated stage, as its own partial window.
///
/// The same four constants and the same constructor `firmware::display::run`
/// uses, and it `expect`s on the same bargain: `new_landscape` refuses a
/// window that is empty, out of bounds, or whose `y` and `h` are not multiples
/// of 8, and `brewing`'s own docs pin all three properties to those constants.
///
/// # Panics
///
/// If the brewing screen's stage geometry stops being a byte-aligned,
/// in-bounds window — which is a thing the render suite would rather fail on
/// than paper over.
#[must_use]
pub fn stage_window() -> PartialFrame {
    PartialFrame::new_landscape(
        brewing::STAGE_X,
        brewing::STAGE_Y,
        brewing::STAGE_W,
        brewing::STAGE_H,
    )
    .expect("the brewing stage is not a byte-aligned, in-bounds window")
}

/// A black & white frame as an image, scaled `scale`x.
#[must_use]
pub fn bw_to_image(frame: &BwFrame, palette: Palette, scale: u32) -> RgbImage {
    let size = frame.size();
    render(
        &paint(size, |point| {
            shade(frame.pixel(point).unwrap_or(BinaryColor::Off), palette)
        }),
        scale,
    )
}

/// A grayscale frame as an image, scaled `scale`x.
#[must_use]
pub fn gray4_to_image(frame: &Gray4Frame, palette: Palette, scale: u32) -> RgbImage {
    let size = frame.size();
    render(
        &paint(size, |point| {
            level(frame.pixel(point).unwrap_or(Gray2::new(3)), palette)
        }),
        scale,
    )
}

/// A partial window as an image, scaled `scale`x.
///
/// The window's own coordinate space, i.e. what the panel would receive over
/// SPI for one animation tick and nothing else.
#[must_use]
pub fn window_to_image(window: &PartialFrame, palette: Palette, scale: u32) -> RgbImage {
    let size = window.size();
    render(
        &paint(size, |point| {
            shade(window.pixel(point).unwrap_or(BinaryColor::Off), palette)
        }),
        scale,
    )
}

/// Every point of `size`, coloured by `shade`.
fn paint<F>(size: Size, shade: F) -> SimulatorDisplay<Rgb888>
where
    F: Fn(Point) -> Rgb888,
{
    let mut display = SimulatorDisplay::new(size);
    let _ = display.draw_iter(
        Rectangle::new(Point::zero(), size)
            .points()
            .map(|point| Pixel(point, shade(point))),
    );
    display
}

/// A painted display as an owned RGB image.
fn render(display: &SimulatorDisplay<Rgb888>, scale: u32) -> RgbImage {
    let output = display.to_rgb_output_image(&OutputSettingsBuilder::new().scale(scale).build());
    let buffer = output.as_image_buffer();
    let (width, height) = (buffer.width(), buffer.height());

    RgbImage::from_raw(width, height, buffer.as_raw().to_vec())
        .expect("the simulator's own buffer is RGB8 and exactly this size")
}

// -- coverage ----------------------------------------------------------------

/// The fraction of a 1bpp frame that is ink, in 0.0..=1.0.
#[must_use]
pub fn bw_ink(frame: &BwFrame) -> f64 {
    coverage(frame.size(), |point| {
        frame.pixel(point) == Some(BinaryColor::On)
    })
}

/// The fraction of a 2bpp frame that is anything other than paper.
#[must_use]
pub fn gray4_ink(frame: &Gray4Frame) -> f64 {
    coverage(frame.size(), |point| {
        frame.pixel(point).is_some_and(|color| color.luma() != 3)
    })
}

/// The fraction of `size`'s points that `marked` says yes to.
fn coverage<F>(size: Size, marked: F) -> f64
where
    F: Fn(Point) -> bool,
{
    let total = f64::from(size.width) * f64::from(size.height);
    let marked = Rectangle::new(Point::zero(), size)
        .points()
        .filter(|point| marked(*point))
        .count();

    f64::from(u32::try_from(marked).unwrap_or(u32::MAX)) / total
}

// -- the catalogue -----------------------------------------------------------

/// The formatter every screen in this crate draws through.
///
/// # Panics
///
/// If `coffee-l10n` was built without its en-GB data, which is the one way its
/// constructor fails — and the same `expect` the firmware's display task makes.
#[must_use]
pub fn l10n() -> L10n {
    L10n::new().expect("coffee-l10n has no en-GB data in this build")
}

/// One of the four screens that do not animate, with the fixture behind it.
///
/// An enum rather than a boxed closure so that both consumers — the gallery
/// and the render suite — draw through the same [`draw_screen`] and cannot
/// drift apart on, say, whether the setup screen got its QR codes.
#[allow(
    clippy::large_enum_variant,
    reason = "the variants are the view models themselves, whose whole point \
    is to be flat snapshots; boxing them to even out an enum that only ever \
    exists as eight entries in one `Vec` would put an indirection between a \
    fixture and the `draw` it is handed to, for no measurable saving on a host"
)]
pub enum ScreenView {
    /// [`dashboard::draw`].
    Dashboard(View),
    /// [`status::draw`].
    Status(StatusView),
    /// [`nfc::draw`].
    Nfc(NfcView),
    /// [`provisioning::draw`].
    Provisioning(ProvisioningView),
    /// [`care::draw`].
    Care(CareView),
}

impl ScreenView {
    /// Whether this screen is drawn paper on ink rather than ink on paper.
    ///
    /// [`care`] fills the glass below the band with ink so that a machine in
    /// the middle of a descale is unmistakable across a room, which puts its
    /// coverage at the far end of the scale from every other screen's. The
    /// render suite reads its sanity band off this rather than loosening one
    /// band until it covers both.
    #[must_use]
    pub const fn inverted(&self) -> bool {
        matches!(self, Self::Care(_))
    }
}

/// A named static screen.
pub struct Screen {
    /// What the gallery calls its files and the tests call their failures.
    /// The fixture function's own name, in kebab case.
    pub name: &'static str,
    /// The view, and which screen draws it.
    pub view: ScreenView,
}

/// Every static screen worth a picture, in the order a reader should meet
/// them.
///
/// The catalogue, and the one place a new fixture has to be mentioned to reach
/// both the gallery and the tests.
#[must_use]
pub fn screens() -> Vec<Screen> {
    vec![
        Screen {
            name: "dashboard-busy",
            view: ScreenView::Dashboard(fixtures::dashboard_busy()),
        },
        Screen {
            name: "dashboard-watched-day",
            view: ScreenView::Dashboard(fixtures::dashboard_watched_day()),
        },
        Screen {
            name: "dashboard-day-one",
            view: ScreenView::Dashboard(fixtures::dashboard_day_one()),
        },
        Screen {
            name: "status-healthy",
            view: ScreenView::Status(fixtures::status_healthy()),
        },
        Screen {
            name: "status-faulty",
            view: ScreenView::Status(fixtures::status_faulty()),
        },
        Screen {
            name: "nfc-presented",
            view: ScreenView::Nfc(fixtures::nfc_presented()),
        },
        Screen {
            name: "nfc-reader-dead",
            view: ScreenView::Nfc(fixtures::nfc_reader_dead()),
        },
        Screen {
            name: "provisioning-no-credentials",
            view: ScreenView::Provisioning(fixtures::provisioning_no_credentials()),
        },
        Screen {
            name: "provisioning-unreachable",
            view: ScreenView::Provisioning(fixtures::provisioning_unreachable()),
        },
        Screen {
            name: "care-descaling-solution",
            view: ScreenView::Care(fixtures::care_descaling_solution()),
        },
        Screen {
            name: "care-descaling-waiting",
            view: ScreenView::Care(fixtures::care_descaling_waiting()),
        },
        Screen {
            name: "care-cleaning-rinse",
            view: ScreenView::Care(fixtures::care_cleaning_rinse()),
        },
        Screen {
            name: "care-unknown-started",
            view: ScreenView::Care(fixtures::care_unknown_started()),
        },
        Screen {
            name: "care-done",
            view: ScreenView::Care(fixtures::care_done()),
        },
    ]
}

/// Paint a static screen into any target the panel's frames satisfy.
///
/// Generic for the reason every `draw` in `coffee-screens` is: the same call
/// composes into a 1bpp frame and a 2bpp one, which is what makes "the same
/// screen at both depths" two lines rather than two code paths.
pub fn draw_screen<D>(target: &mut D, l10n: &L10n, screen: &ScreenView)
where
    D: DrawTarget,
    D::Color: ToneColor,
{
    match screen {
        ScreenView::Dashboard(view) => dashboard::draw(target, l10n, view),
        ScreenView::Status(view) => status::draw(target, l10n, view),
        ScreenView::Nfc(view) => nfc::draw(target, l10n, view),
        ScreenView::Provisioning(view) => {
            // Encoded per draw rather than memoised the way the firmware does
            // it: the encoder is pure, three 408-byte buffers are nothing on a
            // host stack, and a harness that cached them would be a harness
            // that could show a stale code.
            let mut temp = [0u8; BUFFER_LEN];
            let mut join = [0u8; BUFFER_LEN];
            let mut url = [0u8; BUFFER_LEN];
            let codes = Codes::encode(
                view.ap_ssid.as_str(),
                view.ap_passphrase,
                fixtures::AP_URL,
                &mut temp,
                &mut join,
                &mut url,
            )
            .ok();

            provisioning::draw(target, l10n, view, codes.as_ref());
        }
        ScreenView::Care(view) => care::draw(target, l10n, view),
    }
}

/// A care programme's first few ticks, for the animated preview.
///
/// Eighteen of them, which is the whole of the screen's cycle: the picture runs
/// through three frames three ticks apart and the beacon blinks on every tick,
/// so the composition only repeats after twice the picture's cycle. The
/// elapsed minute is held fixed across the run, because what this is a picture
/// of is the animation and a figure that ticked over halfway through would be
/// the one thing in it a reader looked at.
#[must_use]
pub fn care_timeline(view: CareView) -> Vec<CareView> {
    (0..18).map(|beat| CareView { beat, ..view }).collect()
}

/// Every brewing fixture worth a picture: scene x variant x stage x percentage
/// x beat.
///
/// The scene dimension is swept whole rather than sampled, because a scene is
/// not a skin over one composition: some read a volume alone and some a volume
/// *and* a second signal, they animate different regions on different beats,
/// and each one has its own way of running off the edge of the stage. Every
/// property the render suite asserts is a property of a scene as much as of
/// the screen around it — so the sweep is a loop over [`Scene::ALL`] and a new
/// gallery member is covered by everything here the moment it is in that
/// array.
///
/// Two combinations are collapsed rather than swept, because they provably
/// cannot reach the glass and five identical PNGs are worse than one:
/// [`BrewVariant::Blind`] has no percentage by definition, and
/// [`BrewStage::Done`] carries none. Beats are always swept, including where
/// nothing moves — those frames coming out identical is itself the assertion.
///
/// The product is *not* swept here: this sweep is about the animation, every
/// point of it would otherwise be multiplied by six, and one drink is enough to
/// answer the questions it asks. [`BASE_PRODUCT`] is the one it uses, and the
/// other five get their own smaller sweep in [`vessel_matrix`], which this
/// appends so that everything asserted of a frame is asserted of those too.
#[must_use]
pub fn brewing_matrix() -> Vec<(String, BrewingView)> {
    let mut frames = Vec::new();

    for scene in Scene::ALL {
        for variant in BrewVariant::ALL {
            for stage in BrewStage::ALL {
                let percents: &[u8] = match (variant, stage.takes_percent()) {
                    (BrewVariant::Measured, true) => &fixtures::PERCENTS,
                    _ => &fixtures::PERCENTS[..1],
                };
                for percent in percents {
                    for beat in 0..fixtures::BEATS {
                        frames.push((
                            format!(
                                "{}-{}-{}-p{percent:03}-b{beat}",
                                scene.name(),
                                variant.name(),
                                stage.name()
                            ),
                            fixtures::brewing(scene, variant, BASE_PRODUCT, stage, *percent, beat),
                        ));
                    }
                }
            }
        }
    }

    frames.extend(vessel_matrix());
    frames.extend(doppio_matrix());
    frames
}

/// The drink the animation sweep is drawn with: a plain coffee, in the mug.
///
/// The default vessel on purpose — it is what this screen drew before it could
/// tell one product from another, so the big sweep keeps asking the questions
/// it was written to ask and the vessels are a dimension beside it rather than
/// a change underneath it.
pub const BASE_PRODUCT: fixtures::BrewProduct = fixtures::BrewProduct::Coffee;

/// One representative sweep per vessel: scene x product x a few fills.
///
/// Deliberately not the full matrix. What a vessel frame has to answer is
/// whether the cup reads as that cup and whether the level in it is legible at
/// the two ends and the middle — which is three fills, one beat and the
/// celebration, per scene. Multiplying that by four beats and five deciles
/// would be forty times the files for nothing a person would look at.
#[must_use]
pub fn vessel_matrix() -> Vec<(String, BrewingView)> {
    /// The fills a vessel is worth a picture at: a first row, half, and full.
    const FILLS: [u8; 3] = [10, 50, 100];

    let mut frames = Vec::new();
    for scene in Scene::ALL {
        for product in fixtures::BrewProduct::ALL {
            if product == BASE_PRODUCT {
                continue;
            }
            for percent in FILLS {
                frames.push((
                    format!(
                        "{}-vessel-{}-pouring-p{percent:03}",
                        scene.name(),
                        product.name()
                    ),
                    fixtures::brewing(
                        scene,
                        BrewVariant::Measured,
                        product,
                        BrewStage::Active(coffee_core::brew::Phase::Pouring),
                        percent,
                        0,
                    ),
                ));
            }
            frames.push((
                format!("{}-vessel-{}-done", scene.name(), product.name()),
                fixtures::brewing(
                    scene,
                    BrewVariant::Measured,
                    product,
                    BrewStage::Done,
                    100,
                    0,
                ),
            ));
        }
    }
    frames
}

/// A doppio, once per scene, as a sequence of frames.
///
/// See [`doppio_timeline`] for what it is a picture of.
#[must_use]
pub fn doppio_matrix() -> Vec<(String, BrewingView)> {
    let mut frames = Vec::new();
    for scene in Scene::ALL {
        for (index, view) in doppio_timeline(scene).into_iter().enumerate() {
            frames.push((format!("{}-doppio-t{index:02}", scene.name()), view));
        }
    }
    frames
}

/// One Espresso Doppio, second by second: two passes into one cup.
///
/// A doppio is not two coffees, it is one — ground and pulled twice into the
/// same demitasse — and the PROGRESS payload reports it per *shot*: the
/// percentage climbs to a hundred, the machine grinds again, and the percentage
/// starts over. So the level in the cup climbs, drops back and climbs again,
/// and **that is the honest picture**: the number on the wire fell, the screen's
/// only rule is to draw the number it was given, and a cup that held its level
/// through the second grind would be the screen deciding it knew better than
/// the machine. The elapsed seconds keep climbing throughout, which is what
/// tells a reader the brew did not restart.
///
/// The vessel is a demitasse for every frame of it: the second pass is a fact
/// about the data, not about the crockery.
#[must_use]
pub fn doppio_timeline(scene: Scene) -> Vec<BrewingView> {
    use coffee_core::brew::Phase;

    let mut script: Vec<(BrewStage, u8)> = Vec::new();
    for _shot in 0..2 {
        script.push((BrewStage::Active(Phase::Grinding), 0));
        script.push((BrewStage::Active(Phase::Heating), 10));
        script.extend([40, 80, 100].map(|percent| (BrewStage::Active(Phase::Pouring), percent)));
    }
    script.push((BrewStage::Done, 100));

    script
        .into_iter()
        .enumerate()
        .map(|(index, (stage, percent))| {
            fixtures::brewing(
                scene,
                BrewVariant::Measured,
                fixtures::BrewProduct::Doppio,
                stage,
                percent,
                index as u32 % fixtures::BEATS,
            )
        })
        .collect()
}

/// A whole brew, one frame per second, for the animated preview.
///
/// Scripted rather than swept: grind, heat, pour up the deciles, finish, and
/// linger on the celebration. The beat advances with the frame index, which is
/// what the panel's own clock does to it — so a scene's cranks, flames and
/// dashes cycle at the rate a person standing at the machine would see.
///
/// One timeline per scene as well as per variant, because a real brew only
/// ever shows one scene: [`Scene::for_brew`] reads a start instant that does
/// not change, so a GIF that switched scenes halfway would be a picture of
/// something the panel cannot do.
#[must_use]
pub fn brew_timeline(scene: Scene, variant: BrewVariant) -> Vec<BrewingView> {
    use coffee_core::brew::Phase;

    let mut script: Vec<(BrewStage, u8)> = Vec::new();
    script.extend([(BrewStage::Active(Phase::Grinding), 0); 4]);
    script.extend([(BrewStage::Active(Phase::Heating), 10); 3]);
    script.extend((2..=9).map(|decile| (BrewStage::Active(Phase::Pouring), decile * 10)));
    script.extend([(BrewStage::Active(Phase::Finishing), 100); 2]);
    script.extend([(BrewStage::Done, 100); 4]);

    script
        .into_iter()
        .enumerate()
        .map(|(index, (stage, percent))| {
            fixtures::brewing(
                scene,
                variant,
                BASE_PRODUCT,
                stage,
                percent,
                index as u32 % fixtures::BEATS,
            )
        })
        .collect()
}

/// The one screen kept as a committed golden image, by name.
///
/// Clawd pouring, on the blind face, at the top of his cycle: a scene is
/// thousands of whole blocks placed by arithmetic rather than text through a
/// font, which makes it the frame where a rounding change in the drawing code
/// shows up as something a person can see rather than as a hinting difference
/// nobody can judge. The blind face because its fill is a constant, so the
/// golden asserts the composition rather than a percentage somebody may want
/// to retune; the pouring phase because it is the busiest arrangement he
/// draws.
pub const GOLDEN: &str = "brewing-clawd-blind-b0";

/// The view behind [`GOLDEN`].
#[must_use]
pub fn golden_view() -> BrewingView {
    fixtures::brewing(
        Scene::Clawd,
        BrewVariant::Blind,
        BASE_PRODUCT,
        BrewStage::Active(coffee_core::brew::Phase::Pouring),
        0,
        0,
    )
}

/// [`GOLDEN`] rendered exactly as the committed file is: full frame, black &
/// white, [`PANEL`], unscaled.
#[must_use]
pub fn golden_image() -> RgbImage {
    let mut frame = bw_frame();
    brewing::draw(&mut frame, &l10n(), &golden_view());
    bw_to_image(&frame, PANEL, NATIVE_SCALE)
}
