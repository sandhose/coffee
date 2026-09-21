//! Render every screen of `coffee-screens` into `target/screens/`.
//!
//! ```text
//! cargo run -p coffee-preview --bin gallery
//! ```
//!
//! What it writes:
//!
//! - `<screen>-bw.png` and `<screen>-gray4.png` for each static screen, i.e.
//!   the same view drawn into both of the panel's depths. Looking at the pair
//!   is the only way to see what the 1bpp fold actually costs a screen, since
//!   the two light tones collapse into paper and the two dark ones into ink.
//! - `dashboard-busy-gray4-linear.png`, the one calibration image: the same
//!   frame through [`LINEAR`] instead of [`PANEL`], so the four levels can be
//!   told apart by eye rather than admired.
//! - `brewing/<scene>-<variant>-<phase>-p<pct>-b<beat>.png`, the whole
//!   animation space — every scene in the gallery, both faces, every phase —
//!   all of it in the mug, which is the cup a plain coffee comes in.
//! - `brewing/<scene>-vessel-<product>-pouring-p<pct>.png` and
//!   `...-vessel-<product>-done.png`, one cup per product family at three
//!   fills and at the celebration: the demitasse, the twin pair, the tall
//!   glass and the carafe.
//! - `brewing/<scene>-doppio-t<nn>.png`, one Espresso Doppio second by second,
//!   which is the one product whose *timeline* is the picture — the level
//!   climbs, drops back for the second pull, and climbs again.
//! - `brewing-<scene>-<variant>-strip.png`, a contact sheet of one brew — and
//!   drawn through the *partial window*, i.e. the 8.4 KiB the panel actually
//!   receives per tick.
//! - `brewing-<scene>-<variant>.gif`, the same brew at roughly the rate it
//!   happens. One per scene, because a real brew only ever plays one of them.
//! - `care-<fixture>-strip.png` and `care-<fixture>.gif`, one whole cycle of
//!   the maintenance screen's animation — the strip through the same partial
//!   window the brewing strips use, the GIF as full frames.
//! - `golden/brewing-clawd-blind-b0.png`, the candidate for the committed
//!   golden.
//!
//! Everything lands under `target/`, which `.gitignore` already covers — the
//! sole exception being the golden, which is copied into the repository by
//! hand and on purpose (see the render suite).

use std::fs;
use std::io::BufWriter;
use std::path::{Path, PathBuf};

use coffee_preview::{
    self as preview, GOLDEN, LINEAR, NATIVE_SCALE, PANEL, Palette, SCALE, brew_timeline,
    brewing_matrix, bw_frame, bw_to_image, care_timeline, draw_screen, gray4_frame,
    gray4_to_image, l10n, screens, stage_window, window_to_image,
};
use coffee_screens::{brewing, care, fixtures};
use coffee_screens::fixtures::{BrewVariant, Scene};
// `RgbColor`'s channel accessors, for the contact sheet's separator colour.
use embedded_graphics::prelude::RgbColor;
use image::codecs::gif::{GifEncoder, Repeat};
use image::{Delay, Frame, Rgb, RgbImage};

/// Milliseconds each GIF frame is held.
///
/// The brewing screen's own tick is one second, and a GIF that ran at exactly
/// that looks like a slideshow of unrelated pictures; 700 ms keeps the stream
/// and steam reading as motion while staying close enough to the real cadence
/// that "does this animation feel right" is a question the file can answer.
const GIF_DELAY_MS: u32 = 700;

/// Pixels of separator between two frames of a contact sheet.
const STRIP_GAP: u32 = 2;

fn main() {
    let out = out_dir();
    let mut written = Vec::new();

    let l10n = l10n();

    // -- the static screens, at both depths ----------------------------------
    for screen in screens() {
        let mut bw = bw_frame();
        draw_screen(&mut bw, &l10n, &screen.view);
        written.push(save(
            &out,
            &format!("{}-bw.png", screen.name),
            &bw_to_image(&bw, PANEL, SCALE),
        ));

        let mut gray4 = gray4_frame();
        draw_screen(&mut gray4, &l10n, &screen.view);
        written.push(save(
            &out,
            &format!("{}-gray4.png", screen.name),
            &gray4_to_image(&gray4, PANEL, SCALE),
        ));

        // The calibration image: one screen, one palette, for comparison.
        if screen.name == CALIBRATION_SCREEN {
            written.push(save(
                &out,
                &format!("{}-gray4-linear.png", screen.name),
                &gray4_to_image(&gray4, LINEAR, SCALE),
            ));
        }
    }

    // -- the brewing animation space -----------------------------------------
    let brewing_dir = out.join("brewing");
    for (name, view) in brewing_matrix() {
        let mut frame = bw_frame();
        brewing::draw(&mut frame, &l10n, &view);
        written.push(save(
            &brewing_dir,
            &format!("{name}.png"),
            &bw_to_image(&frame, PANEL, SCALE),
        ));
    }

    // -- one whole brew, once per scene and face -----------------------------
    for scene in Scene::ALL {
        for variant in BrewVariant::ALL {
            let timeline = brew_timeline(scene, variant);
            let name = format!("{}-{}", scene.name(), variant.name());

            // The GIF is full frames: the band and the footer are part of what
            // a person is judging when they ask whether the animation reads.
            let frames: Vec<RgbImage> = timeline
                .iter()
                .map(|view| {
                    let mut frame = bw_frame();
                    brewing::draw(&mut frame, &l10n, view);
                    bw_to_image(&frame, PANEL, NATIVE_SCALE)
                })
                .collect();
            written.push(save_gif(&out, &format!("brewing-{name}.gif"), &frames));

            // The strip is windows: exactly the bytes the panel receives for a
            // repeat frame, side by side, so a stage that drifts between ticks
            // is visible as a step in the row.
            let stages: Vec<RgbImage> = timeline
                .iter()
                .map(|view| {
                    let mut window = stage_window();
                    brewing::draw_window(&mut window, view);
                    window_to_image(&window, PANEL, NATIVE_SCALE)
                })
                .collect();
            written.push(save(
                &out,
                &format!("brewing-{name}-strip.png"),
                &strip(&stages, STRIP_GAP, PANEL),
            ));
        }
    }

    // -- one sheet of crockery per scene --------------------------------------
    //
    // The same frames as the per-vessel PNGs above, laid out as a grid so that
    // five silhouettes can be compared with one another rather than one at a
    // time: a carafe has to read as a carafe *beside* a mug, and a demitasse
    // has to be visibly the smaller of the two.
    for scene in Scene::ALL {
        let stages: Vec<RgbImage> = preview::vessel_matrix()
            .into_iter()
            .filter(|(name, _)| name.starts_with(scene.name()))
            .map(|(_, view)| {
                let mut window = stage_window();
                brewing::draw_window(&mut window, &view);
                window_to_image(&window, PANEL, NATIVE_SCALE)
            })
            .collect();
        written.push(save(
            &out,
            &format!("brewing-{}-vessels.png", scene.name()),
            &sheet(&stages, VESSEL_COLUMNS, STRIP_GAP, PANEL),
        ));
    }

    // -- the maintenance screen's cycle --------------------------------------
    //
    // One whole cycle rather than a sample of it: the picture's three frames
    // and the beacon's two states only come back round together after twice the
    // picture's cycle, and "does this read as a site at work" is a question
    // about the run rather than about any frame of it.
    for (name, view) in [
        ("care-descaling", fixtures::care_descaling_solution()),
        ("care-cleaning-rinse", fixtures::care_cleaning_rinse()),
    ] {
        let timeline = care_timeline(view);

        let frames: Vec<RgbImage> = timeline
            .iter()
            .map(|view| {
                let mut frame = bw_frame();
                care::draw(&mut frame, &l10n, view);
                bw_to_image(&frame, PANEL, NATIVE_SCALE)
            })
            .collect();
        written.push(save_gif(&out, &format!("{name}.gif"), &frames));

        let windows: Vec<RgbImage> = timeline
            .iter()
            .map(|view| {
                let mut window = stage_window();
                care::draw_window(&mut window, view);
                window_to_image(&window, PANEL, NATIVE_SCALE)
            })
            .collect();
        written.push(save(
            &out,
            &format!("{name}-strip.png"),
            &strip(&windows, STRIP_GAP, PANEL),
        ));
    }

    // -- the golden's candidate ----------------------------------------------
    written.push(save(
        &out.join("golden"),
        &format!("{GOLDEN}.png"),
        &preview::golden_image(),
    ));

    report(&out, &written);
}

/// The screen the calibration image is made from.
///
/// The busiest one: it is the only fixture that uses all four tones densely
/// enough for the mids to be worth comparing.
const CALIBRATION_SCREEN: &str = "dashboard-busy";

/// `target/screens`, beside the workspace's own build output.
fn out_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("..")
        .join("target")
        .join("screens")
}

/// Write one image, creating its directory, and return where it went.
fn save(dir: &Path, name: &str, image: &RgbImage) -> PathBuf {
    fs::create_dir_all(dir).expect("cannot create the output directory");
    let path = dir.join(name);
    image.save(&path).expect("cannot write a PNG");
    path
}

/// Write one looping GIF and return where it went.
fn save_gif(dir: &Path, name: &str, frames: &[RgbImage]) -> PathBuf {
    fs::create_dir_all(dir).expect("cannot create the output directory");
    let path = dir.join(name);
    let file = fs::File::create(&path).expect("cannot create a GIF");

    let mut encoder = GifEncoder::new(BufWriter::new(file));
    encoder
        .set_repeat(Repeat::Infinite)
        .expect("cannot set the GIF's loop flag");
    for image in frames {
        let rgba = image::DynamicImage::ImageRgb8(image.clone()).to_rgba8();
        encoder
            .encode_frame(Frame::from_parts(
                rgba,
                0,
                0,
                Delay::from_numer_denom_ms(GIF_DELAY_MS, 1),
            ))
            .expect("cannot encode a GIF frame");
    }
    drop(encoder);

    path
}

/// Lay images out left to right, separated by `gap` pixels of the palette's
/// muted tone.
fn strip(images: &[RgbImage], gap: u32, palette: Palette) -> RgbImage {
    let height = images.iter().map(RgbImage::height).max().unwrap_or(1);
    let width = images.iter().map(RgbImage::width).sum::<u32>()
        + gap * u32::try_from(images.len().saturating_sub(1)).unwrap_or(0);

    let separator = palette.muted;
    let mut sheet = RgbImage::from_pixel(
        width.max(1),
        height,
        Rgb([separator.r(), separator.g(), separator.b()]),
    );

    let mut x = 0i64;
    for image in images {
        image::imageops::replace(&mut sheet, image, x, 0);
        x += i64::from(image.width() + gap);
    }
    sheet
}

/// How many frames of the vessel sheet share a row: one product's whole
/// entry in [`preview::vessel_matrix`], which is three fills and a
/// celebration.
const VESSEL_COLUMNS: usize = 4;

/// Lay images out in a grid `columns` wide, separated by `gap` pixels of the
/// palette's muted tone.
///
/// [`strip`]'s two-dimensional twin, and it exists for the one question a row
/// of frames cannot answer: whether five *different* cups read as five
/// different cups, which needs them stacked as well as lined up.
fn sheet(images: &[RgbImage], columns: usize, gap: u32, palette: Palette) -> RgbImage {
    let rows: Vec<RgbImage> = images
        .chunks(columns)
        .map(|row| strip(row, gap, palette))
        .collect();

    let width = rows.iter().map(RgbImage::width).max().unwrap_or(1);
    let height = rows.iter().map(RgbImage::height).sum::<u32>()
        + gap * u32::try_from(rows.len().saturating_sub(1)).unwrap_or(0);

    let separator = palette.muted;
    let mut sheet = RgbImage::from_pixel(
        width.max(1),
        height.max(1),
        Rgb([separator.r(), separator.g(), separator.b()]),
    );

    let mut y = 0i64;
    for row in &rows {
        image::imageops::replace(&mut sheet, row, 0, y);
        y += i64::from(row.height() + gap);
    }
    sheet
}

/// Print what was written, and how big it is.
fn report(root: &Path, written: &[PathBuf]) {
    let mut total = 0u64;
    let mut lines: Vec<(String, u64)> = Vec::new();

    for path in written {
        let size = fs::metadata(path).map(|meta| meta.len()).unwrap_or(0);
        total += size;
        let name = path
            .strip_prefix(root)
            .unwrap_or(path)
            .display()
            .to_string();
        lines.push((name, size));
    }
    lines.sort();

    println!("{}", root.display());
    for (name, size) in &lines {
        println!("  {name:<52} {size:>9}");
    }
    println!("  {:<52} {:>9}", format!("{} files", lines.len()), total);
}
