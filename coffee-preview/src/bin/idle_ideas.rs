//! Candidate idle screens, drawn from made-up days into the panel's four greys.
//!
//! ```text
//! cargo run -p coffee-preview --bin idle_ideas -- docs/panel-ideas
//! ```
//!
//! Nothing here is wired into the firmware.

use std::path::PathBuf;

use coffee_preview::{PANEL, gray4_frame, gray4_to_image};
use embedded_graphics::pixelcolor::Gray2;
use embedded_graphics::prelude::*;
use embedded_graphics::primitives::{
    Circle, Ellipse, Line, PrimitiveStyle, Rectangle, RoundedRectangle,
};
use epd_ui::{HorizontalAlignment as Align, SERIF, Tone, text, text_width};
use u8g2_fonts::{FontRenderer, fonts};

static HUGE: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso92_tn>();
static BIG: FontRenderer = FontRenderer::new::<fonts::u8g2_font_logisoso62_tn>();

const W: i32 = 480;
const H: i32 = 280;
/// The day drawn, in minutes since midnight.
const OPEN: i32 = 7 * 60;
const CLOSE: i32 = 19 * 60;

/// Median brews per half hour from 7:00 on a Friday, in tenths.
const USUAL: [i32; 24] = [
    2, 5, 12, 26, 38, 34, 24, 18, 14, 12, 16, 26, 30, 24, 18, 14, 12, 12, 10, 8, 6, 4, 2, 1,
];
const RUSH: [i32; 24] = [
    0, 1, 3, 5, 7, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];
const QUIET: [i32; 24] = [
    0, 0, 1, 2, 4, 3, 2, 1, 1, 1, 1, 2, 4, 2, 1, 1, 0, 1, 0, 0, 0, 0, 0, 0,
];
const FULL: [i32; 24] = [
    0, 1, 2, 3, 4, 3, 2, 2, 1, 2, 1, 3, 3, 3, 2, 1, 2, 1, 1, 0, 1, 1, 0, 0,
];
const RECORD: [i32; 24] = [
    1, 1, 3, 5, 6, 4, 3, 2, 3, 2, 2, 4, 5, 3, 3, 2, 2, 1, 0, 0, 0, 0, 0, 0,
];

struct Day {
    counts: [i32; 24],
    now: i32,
}

impl Day {
    fn total(&self) -> i32 {
        self.counts.iter().sum()
    }

    /// Brews by minute `m`, in tenths, spread evenly within a half hour.
    fn by(counts: impl Fn(usize) -> i32, m: i32) -> i32 {
        (0..24)
            .map(|i| counts(i) * (m - OPEN - i as i32 * 30).clamp(0, 30) / 30)
            .sum()
    }

    fn ahead(&self) -> i32 {
        self.total() - (Self::by(|i| USUAL[i], self.now) + 5) / 10
    }

    fn verdict(&self) -> String {
        match self.ahead() {
            0 => "right on the usual pace".into(),
            n if n > 0 => format!("{n} more than usual by now"),
            n => format!("{} fewer than usual by now", -n),
        }
    }
}

fn fill(tone: Tone) -> PrimitiveStyle<Gray2> {
    PrimitiveStyle::with_fill(tone.color())
}

fn stroke(tone: Tone, width: u32) -> PrimitiveStyle<Gray2> {
    PrimitiveStyle::with_stroke(tone.color(), width)
}

struct Page<D>(D);

impl<D: DrawTarget<Color = Gray2>> Page<D> {
    fn rect(&mut self, x: i32, y: i32, w: i32, h: i32, tone: Tone) {
        let size = Size::new(w.max(0) as u32, h.max(0) as u32);
        let _ = Rectangle::new(Point::new(x, y), size)
            .into_styled(fill(tone))
            .draw(&mut self.0);
    }

    fn line(&mut self, a: (i32, i32), b: (i32, i32), tone: Tone, width: u32) {
        let _ = Line::new(a.into(), b.into())
            .into_styled(stroke(tone, width))
            .draw(&mut self.0);
    }

    fn write(&mut self, font: &FontRenderer, s: &str, x: i32, y: i32, align: Align, tone: Tone) {
        text(&mut self.0, font, s, Point::new(x, y), align, tone);
    }

    /// One coffee bean, 16 px high, its crease in `crease`.
    fn bean(&mut self, x: i32, y: i32, body: Tone, crease: Tone) {
        let _ = Ellipse::new(Point::new(x + 1, y), Size::new(14, 16))
            .into_styled(fill(body))
            .draw(&mut self.0);
        for (dx, dy) in [(9, 1), (8, 3), (7, 5), (7, 7), (8, 9), (8, 11), (7, 13)] {
            self.rect(x + dx, y + dy, 2, 2, crease);
        }
    }
}

fn clock(m: i32) -> String {
    format!("{}:{:02}", m / 60, m % 60)
}

// -- beans: the day as a pile, one bean a brew -------------------------------

enum Mood {
    Plain,
    Off(&'static str),
    Attention(&'static str, &'static str),
    Record,
}

const FLOOR: i32 = 250;
const COL: i32 = 19;
const LEFT: i32 = 12;
const PITCH: i32 = 17;

fn beans<D: DrawTarget<Color = Gray2>>(p: &mut Page<D>, day: &Day, mood: &Mood) {
    let night = matches!(mood, Mood::Off(_));
    let (paper, ink) = if night {
        (Tone::Ink, Tone::Paper)
    } else {
        (Tone::Paper, Tone::Ink)
    };
    let shade = if night { Tone::Muted } else { Tone::Faint };
    p.rect(0, 0, W, H, paper);

    // The usual day: a skyline in the same unit as the beans.
    let mut last = FLOOR;
    for (i, usual) in USUAL.iter().enumerate() {
        let x = LEFT + i as i32 * COL;
        let top = FLOOR - usual * PITCH / 10;
        p.rect(x, top, COL, FLOOR - top, shade);
        let edge = if night { Tone::Faint } else { Tone::Muted };
        p.line((x, last), (x, top), edge, 1);
        p.line((x, top), (x + COL, top), edge, 1);
        last = top;
    }

    for (i, count) in day.counts.iter().enumerate() {
        let x = LEFT + i as i32 * COL + 1;
        for n in 0..*count {
            p.bean(x, FLOOR - (n + 1) * PITCH, ink, paper);
        }
    }

    p.rect(0, FLOOR, W, 2, ink);
    let now = LEFT + (day.now - OPEN) * COL / 30;
    for hour in (8..=18).step_by(2) {
        let x = LEFT + (hour * 60 - OPEN) * COL / 30;
        p.rect(x, FLOOR + 2, 1, 4, ink);
        if night || (x - now).abs() > 34 {
            p.write(SERIF.caption, &hour.to_string(), x, 271, Align::Center, ink);
        }
    }
    if !night {
        // The time, on a tab hanging from the floor.
        p.rect(now - 24, FLOOR + 2, 48, 20, ink);
        p.write(
            SERIF.caption,
            &clock(day.now),
            now,
            267,
            Align::Center,
            paper,
        );
    }

    let right = W - 14;
    let total = day.total().to_string();
    match mood {
        Mood::Attention(title, detail) => {
            p.rect(0, 0, W, 104, Tone::Ink);
            p.write(SERIF.title, title, 16, 46, Align::Left, Tone::Paper);
            p.write(SERIF.subtitle, detail, 16, 80, Align::Left, Tone::Paper);
            p.write(&BIG, &total, right, 82, Align::Right, Tone::Paper);
        }
        Mood::Record => {
            let _ = Circle::new(Point::new(W - 168, 6), 158)
                .into_styled(fill(Tone::Ink))
                .draw(&mut p.0);
            let _ = Circle::new(Point::new(W - 162, 12), 146)
                .into_styled(stroke(Tone::Paper, 2))
                .draw(&mut p.0);
            p.write(&BIG, &total, W - 89, 112, Align::Center, Tone::Paper);
            p.write(
                SERIF.label,
                "NEW RECORD",
                W - 89,
                134,
                Align::Center,
                Tone::Paper,
            );
            p.write(SERIF.subtitle, "Friday", 14, 28, Align::Left, ink);
            p.write(
                SERIF.caption,
                "the old record, 48, fell at 15:52",
                14,
                48,
                Align::Left,
                ink,
            );
        }
        Mood::Plain | Mood::Off(_) => {
            p.write(&HUGE, &total, right, 104, Align::Right, ink);
            let (head, below) = match mood {
                Mood::Off(since) => ("That was Friday", (*since).to_string()),
                _ => ("Friday", "coffees so far".to_string()),
            };
            p.write(SERIF.subtitle, head, 14, 28, Align::Left, ink);
            p.write(SERIF.caption, &below, 14, 48, Align::Left, ink);
            let line = if night {
                day.verdict().replace("usual by now", "a usual Friday")
            } else {
                day.verdict()
            };
            p.write(SERIF.caption, &line, right, 126, Align::Right, ink);
        }
    }
}

// -- race: today's running total against the usual one -----------------------

fn race<D: DrawTarget<Color = Gray2>>(p: &mut Page<D>, day: &Day, record: Option<i32>) {
    p.rect(0, 0, W, H, Tone::Paper);
    let floor = 256;
    let x = |m: i32| (m - OPEN) * W / (CLOSE - OPEN);
    let end =
        (day.total() * 10 + USUAL.iter().sum::<i32>() - Day::by(|i| USUAL[i], day.now) + 5) / 10;
    // The day's end stays under the headline.
    let top = (end * 27 / 2).max(560);
    let y = |tenths: i32| floor - tenths * 236 / top;
    let usual = |m: i32| Day::by(|i| USUAL[i], m);
    let mine = |m: i32| Day::by(|i| day.counts[i] * 10, m);

    for px in 0..W {
        let m = OPEN + px * (CLOSE - OPEN) / W;
        let mid = usual(m);
        p.rect(
            px,
            y(mid * 124 / 100),
            1,
            y(mid * 78 / 100) - y(mid * 124 / 100),
            Tone::Faint,
        );
        if m <= day.now {
            p.rect(px, y(mine(m)), 1, floor - y(mine(m)), Tone::Ink);
        }
        // The usual line stays visible across today's black.
        let tone = if m <= day.now && mine(m) > mid {
            Tone::Paper
        } else {
            Tone::Ink
        };
        p.rect(px, y(mid), 1, 2, tone);
        if m > day.now && px % 10 < 5 {
            let ahead = mine(day.now) + (usual(m) - usual(day.now));
            p.rect(px, y(ahead) - 1, 1, 3, Tone::Ink);
        }
    }
    if let Some(record) = record {
        for px in (300..W).step_by(6) {
            p.rect(px, y(record * 10), 3, 1, Tone::Ink);
        }
        let label = format!("record {record}");
        p.write(
            SERIF.caption,
            &label,
            W - 8,
            y(record * 10) - 4,
            Align::Right,
            Tone::Ink,
        );
    }
    let (nx, ny) = (x(day.now), y(mine(day.now)));
    let _ = Circle::with_center(Point::new(nx, ny), 17)
        .into_styled(fill(Tone::Paper))
        .draw(&mut p.0);
    let _ = Circle::with_center(Point::new(nx, ny), 13)
        .into_styled(fill(Tone::Ink))
        .draw(&mut p.0);

    p.rect(0, floor, W, 2, Tone::Ink);
    for hour in (8..=18).step_by(2) {
        p.write(
            SERIF.caption,
            &hour.to_string(),
            x(hour * 60),
            273,
            Align::Center,
            Tone::Ink,
        );
    }

    let ahead = day.ahead();
    let digits = ahead.abs().to_string();
    p.write(&HUGE, &digits, 14, 106, Align::Left, Tone::Ink);
    let tx = 14 + text_width(&HUGE, &digits) + 12;
    let word = if ahead >= 0 { "ahead" } else { "behind" };
    p.write(SERIF.title, word, tx, 44, Align::Left, Tone::Ink);
    p.write(
        SERIF.caption,
        "of a usual Friday",
        tx,
        64,
        Align::Left,
        Tone::Ink,
    );
    let detail = format!("{} coffees by {}", day.total(), clock(day.now));
    p.write(SERIF.caption, &detail, tx, 82, Align::Left, Tone::Ink);
    p.write(
        SERIF.caption,
        &format!("heading for {end}"),
        tx,
        100,
        Align::Left,
        Tone::Ink,
    );
}

// -- drawer: the grounds drawer seen from the front --------------------------

fn drawer<D: DrawTarget<Color = Gray2>>(p: &mut Page<D>, pucks: i32) {
    p.rect(0, 0, W, H, Tone::Paper);
    let (left, right, floor) = (18, 318, 258);
    for n in 0..24 {
        let (row, col) = (n / 4, n % 4);
        let shift = if row % 2 == 0 { 0 } else { 6 };
        let at = Point::new(left + 12 + col * 70 + shift, floor - 6 - (row + 1) * 37);
        let puck = RoundedRectangle::with_equal_corners(
            Rectangle::new(at, Size::new(62, 32)),
            Size::new(9, 9),
        );
        if n < pucks {
            let _ = puck.into_styled(fill(Tone::Ink)).draw(&mut p.0);
            p.rect(at.x + 9, at.y + 6, 44, 2, Tone::Muted);
        } else {
            let _ = puck.into_styled(stroke(Tone::Muted, 1)).draw(&mut p.0);
        }
    }
    p.rect(left, 20, 5, floor - 20, Tone::Ink);
    p.rect(right, 20, 5, floor - 20, Tone::Ink);
    p.rect(left, floor, right - left + 5, 6, Tone::Ink);
    let left_over = (24 - pucks).to_string();
    p.write(&HUGE, &left_over, 402, 130, Align::Center, Tone::Ink);
    p.write(
        SERIF.subtitle,
        "coffees until",
        402,
        164,
        Align::Center,
        Tone::Ink,
    );
    p.write(
        SERIF.subtitle,
        "the drawer",
        402,
        188,
        Align::Center,
        Tone::Ink,
    );
    p.write(
        SERIF.subtitle,
        "is full",
        402,
        212,
        Align::Center,
        Tone::Ink,
    );
}

// -- week: seven days as strips, a stroke a brew -----------------------------

fn week<D: DrawTarget<Color = Gray2>>(p: &mut Page<D>, day: &Day) {
    p.rect(0, 0, W, H, Tone::Paper);
    let x = |m: i32| 58 + (m - OPEN) * 356 / (CLOSE - OPEN);
    let days: [(&str, i32); 5] = [("Mon", 8), ("Tue", 11), ("Wed", 10), ("Thu", 9), ("Fri", 0)];
    for (row, (name, scale)) in days.iter().enumerate() {
        let today = row == 4;
        let (y, h) = if today {
            (184, 68)
        } else {
            (10 + row as i32 * 43, 34)
        };
        let mut total = 0;
        for i in 0..24usize {
            let n = if today {
                day.counts[i]
            } else {
                (USUAL[(i + row) % 24 - (row.min((i + row) % 24))] * scale / 100
                    + (i as i32 * 7 + row as i32 * 5) % 3 / 2)
                    .max(0)
            };
            total += n;
            for k in 0..n {
                let m = OPEN + i as i32 * 30 + (k * 2 + 1) * 30 / (2 * n);
                p.rect(x(m), y, if today { 3 } else { 2 }, h, Tone::Ink);
            }
        }
        p.rect(58, y + h, 356, 1, Tone::Muted);
        let font = if today { SERIF.title } else { SERIF.subtitle };
        let base = y + h - if today { 20 } else { 9 };
        let label = if today { SERIF.subtitle } else { SERIF.caption };
        p.write(label, name, 10, base, Align::Left, Tone::Ink);
        p.write(font, &total.to_string(), 470, base, Align::Right, Tone::Ink);
    }
    p.rect(x(day.now), 180, 1, 76, Tone::Ink);
    for hour in (8..=18).step_by(2) {
        p.write(
            SERIF.caption,
            &hour.to_string(),
            x(hour * 60),
            272,
            Align::Center,
            Tone::Ink,
        );
    }
}

// -- dial: the half hours of the day around a clock --------------------------

fn dial<D: DrawTarget<Color = Gray2>>(p: &mut Page<D>, day: &Day) {
    p.rect(0, 0, W, H, Tone::Paper);
    let (cx, cy) = (150.0f32, 140.0f32);
    let at = |i: f32, r: f32| {
        let a = (i / 24.0 * 360.0 + 120.0).to_radians();
        ((cx + r * a.cos()) as i32, (cy + r * a.sin()) as i32)
    };
    for (i, count) in day.counts.iter().enumerate() {
        let mid = i as f32 + 0.5;
        let usual = 50.0 + USUAL[i] as f32 * 1.15;
        p.line(at(mid, 50.0), at(mid, usual), Tone::Faint, 13);
        for n in 0..*count {
            let (x, y) = at(mid, 56.0 + n as f32 * 11.5);
            let _ = Circle::with_center(Point::new(x, y), 10)
                .into_styled(fill(Tone::Ink))
                .draw(&mut p.0);
        }
    }
    p.line(
        at((day.now - OPEN) as f32 / 30.0, 0.0),
        at((day.now - OPEN) as f32 / 30.0, 44.0),
        Tone::Ink,
        4,
    );
    let _ = Circle::with_center(Point::new(150, 140), 13)
        .into_styled(fill(Tone::Ink))
        .draw(&mut p.0);
    p.write(
        &HUGE,
        &day.total().to_string(),
        466,
        140,
        Align::Right,
        Tone::Ink,
    );
    p.write(
        SERIF.caption,
        "coffees today",
        466,
        166,
        Align::Right,
        Tone::Ink,
    );
    p.write(
        SERIF.caption,
        &day.verdict(),
        466,
        186,
        Align::Right,
        Tone::Ink,
    );
}

fn main() {
    let out = PathBuf::from(
        std::env::args()
            .nth(1)
            .unwrap_or_else(|| "target/idle".into()),
    );
    std::fs::create_dir_all(&out).expect("create the output directory");

    let rush = Day {
        counts: RUSH,
        now: 9 * 60 + 52,
    };
    let quiet = Day {
        counts: QUIET,
        now: 15 * 60 + 50,
    };
    let full = Day {
        counts: FULL,
        now: 18 * 60 + 42,
    };
    let noon = Day {
        counts: core::array::from_fn(|i| if i < 14 { FULL[i] } else { 0 }),
        now: 13 * 60 + 55,
    };
    let record = Day {
        counts: RECORD,
        now: 15 * 60 + 56,
    };

    macro_rules! page {
        ($name:literal, $draw:expr) => {{
            let mut page = Page(gray4_frame());
            #[allow(clippy::redundant_closure_call)]
            ($draw)(&mut page);
            let path = out.join(concat!("idle-", $name, ".png"));
            gray4_to_image(&page.0, PANEL, 2)
                .save(&path)
                .expect("write a PNG");
            println!("{}", path.display());
        }};
    }
    page!("beans-1-rush", |p: &mut _| beans(p, &rush, &Mood::Plain));
    page!("beans-2-quiet", |p: &mut _| beans(p, &quiet, &Mood::Plain));
    page!("beans-3-attention", |p: &mut _| beans(
        p,
        &noon,
        &Mood::Attention("Empty the drawer", "blocked since 13:51")
    ));
    page!("beans-4-record", |p: &mut _| beans(
        p,
        &record,
        &Mood::Record
    ));
    page!("beans-5-off", |p: &mut _| beans(
        p,
        &full,
        &Mood::Off("machine off since 18:42")
    ));
    page!("race-1-rush", |p: &mut _| race(p, &rush, None));
    page!("race-2-quiet", |p: &mut _| race(p, &quiet, None));
    page!("race-3-record", |p: &mut _| race(p, &record, Some(48)));
    page!("drawer", |p: &mut _| drawer(p, 19));
    page!("week", |p: &mut _| week(p, &quiet));
    page!("dial", |p: &mut _| dial(p, &quiet));
}
