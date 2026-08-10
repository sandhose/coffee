//! The render suite: every screen, drawn for real, checked for the things a
//! person would otherwise have to notice.
//!
//! # Why these live here and not in `coffee-screens/tests/`
//!
//! They are tests *of* `coffee-screens`, and the natural home for them would
//! be that crate's own `tests/` directory. Putting them there costs a
//! dev-dependency from `coffee-screens` onto itself — the only way a crate's
//! test target can switch on that crate's own `fixtures` feature — which puts
//! two differently-featured copies of the library in one dependency graph and
//! makes every type in the fixtures a stranger to the same type in the
//! screens. The tests also need `epd3in7` (for real framebuffers) and `image`
//! (for the golden), neither of which `coffee-screens` should grow a
//! dev-dependency on to be tested.
//!
//! This crate already has all four: the fixtures feature, both framebuffers,
//! the bridge and the image codecs. So the suite lives beside them, and
//! `cargo test -p coffee-screens -p coffee-preview` runs it either way.

use coffee_preview::{
    GOLDEN, LINEAR, NATIVE_SCALE, PANEL, brewing_matrix, bw_frame, bw_ink, bw_to_image,
    doppio_timeline, draw_screen, golden_image, gray4_frame, gray4_ink, l10n, screens,
    stage_window,
};
use coffee_screens::brewing::{self, STAGE_H, STAGE_W, STAGE_X, STAGE_Y};
use coffee_screens::fixtures::Scene;
use coffee_screens::view::BrewingView;
use embedded_graphics::pixelcolor::BinaryColor;
use embedded_graphics::prelude::*;
use image::Rgb;

/// Least ink a screen may have and still be a screen.
///
/// Half a percent of 134 400 pixels is 672 — well under the band alone, which
/// every screen wears and which is a solid bar of ink. A screen that comes in
/// below this did not draw: its view model collapsed, its layout put
/// everything off-glass, or its clear ran last.
const MIN_INK: f64 = 0.005;

/// Most ink a screen may have and still be readable.
///
/// The busiest fixture measures around a fifth. Sixty percent is not a design
/// budget, it is a floor-through detector: a fill that escaped its rectangle,
/// an inverted region, or a `clear` to the wrong tone all land far above it.
const MAX_INK: f64 = 0.60;

// -- the mapping itself ------------------------------------------------------

/// `BinaryColor::On` is **ink**, and the preview must not invert it.
///
/// The one test in this file that is about this crate rather than about the
/// screens. `embedded-graphics`' own `From<BinaryColor> for Rgb888` maps `On`
/// to white, which is the opposite of what this stack means by it, and a
/// preview that quietly used it would produce a photographic negative of every
/// screen — wrong, but plausible enough to survive a review. So the two
/// extremes are pinned here.
#[test]
fn on_is_ink_and_off_is_paper() {
    let mut frame = bw_frame();

    frame.fill(BinaryColor::Off);
    let paper = bw_to_image(&frame, PANEL, NATIVE_SCALE);
    assert_eq!(
        paper.get_pixel(0, 0),
        &Rgb([PANEL.paper.r(), PANEL.paper.g(), PANEL.paper.b()]),
        "a cleared frame must render as paper, not ink"
    );

    frame.fill(BinaryColor::On);
    let ink = bw_to_image(&frame, PANEL, NATIVE_SCALE);
    assert_eq!(
        ink.get_pixel(0, 0),
        &Rgb([PANEL.ink.r(), PANEL.ink.g(), PANEL.ink.b()]),
        "a filled frame must render as ink, not paper"
    );
}

/// Both palettes have to keep the four levels apart, or a grayscale preview
/// says nothing.
#[test]
fn palettes_separate_all_four_tones() {
    for (name, palette) in [("PANEL", PANEL), ("LINEAR", LINEAR)] {
        let tones = [palette.paper, palette.faint, palette.muted, palette.ink];
        for (index, tone) in tones.iter().enumerate() {
            for other in &tones[index + 1..] {
                assert_ne!(tone, other, "{name} maps two tones onto one colour");
            }
        }
    }
}

// -- every screen draws, and draws something ---------------------------------

/// Every static fixture paints at both of the panel's depths, and lands
/// somewhere between blank and solid.
///
/// Drawing at all is half the assertion: a `draw` that panicked — an
/// out-of-range slice on a fixture nobody had tried, a `heapless` write that
/// overflowed a capacity — fails here rather than on the glass.
#[test]
fn every_static_screen_draws_at_both_depths() {
    let l10n = l10n();

    for screen in screens() {
        let mut bw = bw_frame();
        draw_screen(&mut bw, &l10n, &screen.view);
        assert_ink(screen.name, "bw", bw_ink(&bw));

        let mut gray4 = gray4_frame();
        draw_screen(&mut gray4, &l10n, &screen.view);
        assert_ink(screen.name, "gray4", gray4_ink(&gray4));
    }
}

/// The same, for every point of the brewing screen's animation space.
#[test]
fn every_brewing_fixture_draws_at_both_depths() {
    let l10n = l10n();

    for (name, view) in brewing_matrix() {
        let mut bw = bw_frame();
        brewing::draw(&mut bw, &l10n, &view);
        assert_ink(&name, "bw", bw_ink(&bw));

        let mut gray4 = gray4_frame();
        brewing::draw(&mut gray4, &l10n, &view);
        assert_ink(&name, "gray4", gray4_ink(&gray4));
    }
}

/// One screen's coverage, against the sanity band.
fn assert_ink(name: &str, depth: &str, ink: f64) {
    assert!(
        (MIN_INK..=MAX_INK).contains(&ink),
        "{name} ({depth}) covers {:.2}% of the glass, outside {:.2}%..={:.2}% \
         — it is blank, solid, or inverted",
        ink * 100.0,
        MIN_INK * 100.0,
        MAX_INK * 100.0,
    );
}

// -- the invariant the brewing screen has always claimed ----------------------

/// The animated stage lands on identical pixels whether it arrives as a whole
/// frame or through the partial window.
///
/// This is the property `brewing::draw_window`'s docs assert in prose and that
/// nothing has ever checked. It matters because the two paths reach the glass
/// completely differently — one is a 16.8 KiB full-frame push, the other is
/// 8.4 KiB into a byte-addressed window at a different rotation offset — and
/// the only thing keeping them in step is that `stage()` and `window()` are
/// the same four constants read twice. A drift here does not crash and does
/// not show up in a single screenshot: it shows up as an animation that jumps
/// one pixel every time the panel decides it owes a full frame, on hardware,
/// in a kitchen.
///
/// Checked for every fixture rather than a representative one, because the two
/// stage faces take different code paths and the window's arithmetic is a
/// function of the pixel's position, not of what is being drawn.
#[test]
fn brewing_stage_agrees_between_full_frame_and_window() {
    let l10n = l10n();

    for (name, view) in brewing_matrix() {
        let mut full = bw_frame();
        brewing::draw(&mut full, &l10n, &view);

        let mut window = stage_window();
        brewing::draw_window(&mut window, &view);

        let mut mismatches = 0usize;
        let mut first = None;
        let mut ink = 0usize;
        for y in 0..i32::from(STAGE_H) {
            for x in 0..i32::from(STAGE_W) {
                let on_screen =
                    full.pixel(Point::new(x + i32::from(STAGE_X), y + i32::from(STAGE_Y)));
                let in_window = window.pixel(Point::new(x, y));
                if on_screen != in_window {
                    mismatches += 1;
                    first.get_or_insert((x, y));
                }
                if in_window == Some(BinaryColor::On) {
                    ink += 1;
                }
            }
        }

        // Two empty buffers agree perfectly, so the agreement above is only
        // worth anything once there is something in them to agree about.
        assert!(
            ink > 0,
            "{name}: the stage window is empty, so its agreement with the full \
             frame asserts nothing"
        );
        assert_eq!(
            mismatches, 0,
            "{name}: the stage differs between the full frame and the partial \
             window at {mismatches} pixels, first at {first:?}"
        );
    }
}

// -- the doppio ---------------------------------------------------------------

/// A doppio's cup fills, empties and fills again, and the screen draws it.
///
/// The one product whose *timeline* is the picture. An Espresso Doppio is one
/// cup pulled twice, and the PROGRESS payload reports each pull separately: the
/// percentage climbs to a hundred, the machine grinds again, and it starts from
/// zero. So the level goes back down partway through, and it is supposed to —
/// the number on the wire fell, and this screen's whole design is that it draws
/// the number it was given rather than the one it would prefer. A cup that held
/// its level through the second grind would be the firmware quietly editing the
/// machine.
///
/// The two frames compared are the same phase on the same beat, one in each
/// pass, so the only thing that can differ between their pictures is how much
/// coffee is on the glass.
#[test]
fn a_doppio_pours_twice_and_the_cup_says_so() {
    /// The last pouring frame of the first pass.
    const EARLIER: usize = 3;
    /// A pouring frame of the second, four beats later — the same point of the
    /// cycle, so the crank, the flame and the dashes are all where they were.
    const LATER: usize = 7;

    for scene in Scene::ALL {
        let timeline = doppio_timeline(scene);
        let name = scene.name();

        // The percentage restarts, exactly once, because there are exactly two
        // passes and one grind between them.
        // Read off the running frames alone: `Brew::Done` carries no
        // percentage at all, so the end of the timeline is not a third pass.
        let percents: Vec<u64> = timeline
            .iter()
            .filter(|view| matches!(view.brew, coffee_core::brew::Brew::Active { .. }))
            .map(percent_of)
            .collect();
        let restarts = percents.windows(2).filter(|pair| pair[1] < pair[0]).count();
        assert_eq!(
            restarts, 1,
            "{name}: a doppio is two shots, not {restarts}+1"
        );
        assert_eq!(percents[0], 0, "{name}: a doppio starts empty");
        assert_eq!(
            percents[percents.len() - 1],
            100,
            "{name}: a doppio's second shot does not finish"
        );

        // And the cup follows it down: less coffee, later in the brew, with
        // everything else about the frame identical.
        let (earlier, later) = (&timeline[EARLIER], &timeline[LATER]);
        assert_eq!(earlier.beat(), later.beat(), "{name}: not the same beat");
        assert!(percent_of(later) < percent_of(earlier));
        assert!(
            stage_ink(later) < stage_ink(earlier),
            "{name}: the second shot's cup is no emptier than the first's"
        );
    }
}

/// A brewing view's percentage, or `0` once there is none.
fn percent_of(view: &BrewingView) -> u64 {
    match view.brew {
        coffee_core::brew::Brew::Active { percent, .. } => u64::from(percent.unwrap_or(0)),
        _ => 0,
    }
}

/// How many pixels of the animated stage are ink, through the partial window
/// the panel actually receives.
fn stage_ink(view: &BrewingView) -> usize {
    let mut window = stage_window();
    brewing::draw_window(&mut window, view);
    (0..i32::from(STAGE_H))
        .flat_map(|y| (0..i32::from(STAGE_W)).map(move |x| Point::new(x, y)))
        .filter(|point| window.pixel(*point) == Some(BinaryColor::On))
        .count()
}

// -- the golden --------------------------------------------------------------

/// The committed golden still renders byte for byte.
///
/// One image, not a suite of them: goldens are a maintenance cost paid per
/// file, and what this one is buying is a tripwire on the whole pipeline —
/// the fixture, the layout, the font rasteriser, the 1bpp packing, the
/// rotation, the palette and the PNG encoder — for changes that the coverage
/// bands above are far too coarse to see.
///
/// **Regenerating it is deliberate.** Run the gallery, look at
/// `target/screens/golden/brewing-clawd-blind-b0.png` with your own eyes,
/// decide the difference is the one you meant to make, and only then copy it
/// over `coffee-preview/golden/`. A golden refreshed without that look is a
/// golden that asserts nothing.
#[test]
fn golden_brewing_scene_matches() {
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/golden/",
        "brewing-clawd-blind-b0.png"
    );
    assert_eq!(
        GOLDEN, "brewing-clawd-blind-b0",
        "the golden's name and its committed file have drifted apart"
    );

    let committed = image::open(path)
        .expect("the committed golden is missing or unreadable")
        .to_rgb8();
    let rendered = golden_image();

    assert_eq!(
        committed.dimensions(),
        rendered.dimensions(),
        "the golden's size changed: the panel's geometry or the preview scale moved"
    );

    let differing = committed
        .pixels()
        .zip(rendered.pixels())
        .filter(|(left, right)| left != right)
        .count();

    assert_eq!(
        differing,
        0,
        "{differing} of {} pixels differ from the committed golden — \
         see this test's docs before regenerating it",
        committed.pixels().len(),
    );
}
