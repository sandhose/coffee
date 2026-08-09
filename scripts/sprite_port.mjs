#!/usr/bin/env node
// Port the two pixel-art brewing-scene prototypes into Rust sprite data.
//
//   node scripts/sprite_port.mjs
//
// The prototypes in `scripts/anim/` are the ones the scenes were designed and
// reviewed in: a 120x28 art-pixel grid at scale 4, which is exactly the
// brewing screen's 480x112 stage. Both are self-contained ES modules, so this
// script *runs* them rather than parsing them — it imports each `draw.js` with
// its private sprite tables re-exported, lets the module's own load-time code
// compose what it composes (Clawd's ten poses are pasted together from a claw,
// a shell, an eye and some legs; the machine's chamber and cup boxes come out
// of `rectOutline()`, and its pipe interior is a walked path), and prints the
// *result* as Rust `const`s. Nothing composes anything at runtime on the
// board: every Clawd pose is one literal you can read in the source.
//
// This is provenance, not a build step. It is committed so the answer to
// "where did these 3,000 characters of '#' come from" is a command rather than
// a story, and it is not wired into the build: each generated file is
// hand-edited afterwards — the scene logic above the sentinel line is written
// by a person and preserved on a rerun, only the sprite data below it is
// rewritten.

import { readFile, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath } from "node:url";

const HERE = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(HERE, "..");
const PROTO = path.join(HERE, "anim");
const OUT = path.join(ROOT, "coffee-screens", "src", "brewing", "scenes");

// Everything *between* these two lines is ours to rewrite; the scene logic
// above the first and the tests below the second belong to whoever wrote them.
// (The data sits in the middle rather than at the end because clippy's
// `items_after_test_module` is right: a `#[cfg(test)] mod tests` should be the
// last thing in a file.)
const BEGIN = "// ---- generated sprite data (scripts/sprite_port.mjs) ----";
const END = "// ---- end of generated sprite data ----";

/* --------------------------------------------------------------- loading */

// Import a prototype with its module-private tables re-exported. A `data:`
// URL is enough because both prototypes are self-contained — they import
// nothing, so there is no specifier for the loader to resolve relative to.
async function load(file, names) {
  const src = await readFile(path.join(PROTO, file), "utf8");
  const augmented = `${src}\nexport { ${names.join(", ")} };\n`;
  const url = `data:text/javascript;charset=utf-8,${encodeURIComponent(augmented)}`;
  return import(url);
}

/* --------------------------------------------------------------- emitting */

function checkGrid(name, grid) {
  if (!Array.isArray(grid) || grid.length === 0) {
    throw new Error(`${name}: not a non-empty array of rows`);
  }
  const width = grid[0].length;
  for (const row of grid) {
    if (typeof row !== "string" || row.length !== width) {
      throw new Error(`${name}: rows are not all ${width} characters`);
    }
    if (/[^#o.]/.test(row)) {
      throw new Error(`${name}: rows may only use '#', 'o' and '.'`);
    }
  }
  return [width, grid.length];
}

/** A doc comment, wrapped where a person would have wrapped it. */
function doc(text) {
  const lines = [];
  let line = "///";
  for (const word of text.split(" ")) {
    if (line.length + 1 + word.length > 88 && line !== "///") {
      lines.push(line);
      line = "///";
    }
    line += ` ${word}`;
  }
  lines.push(line);
  return `${lines.join("\n")}\n`;
}

// `#[rustfmt::skip]` on every one of these, and not as a formality: rustfmt
// packs a short array of short strings onto one line, and a sprite you cannot
// see in the source is the one thing this whole port is trying to avoid. It
// also keeps a rerun of this script a no-op on a formatted tree.
const SKIP = "#[rustfmt::skip]\n";

/** One sprite grid, as `pub(crate) const NAME: &[&str]`. */
function grid(name, what, rows) {
  const [w, h] = checkGrid(name, rows);
  const body = rows.map((row) => `    ${JSON.stringify(row)},`).join("\n");
  return `${doc(`${what} — ${w}x${h} art px.`)}${SKIP}pub(crate) const ${name}: &[&str] = &[\n${body}\n];\n`;
}

/** A table of four per-beat frames, as `pub(crate) const NAME: [&[&str]; 4]`. */
function frames(name, what, entries) {
  return `${doc(what)}pub(crate) const ${name}: [&[&str]; 4] = [${entries.join(", ")}];\n`;
}

/** A list of art-pixel coordinates, as `pub(crate) const NAME: &[(i32, i32)]`. */
function points(name, what, pts) {
  const cells = pts.map(([x, y]) => `(${x}, ${y})`);
  const rows = [];
  for (let i = 0; i < cells.length; i += 8) {
    rows.push(`    ${cells.slice(i, i + 8).join(", ")},`);
  }
  return `${doc(what)}${SKIP}pub(crate) const ${name}: &[(i32, i32)] = &[\n${rows.join("\n")}\n];\n`;
}

/** A list of plain numbers, as `pub(crate) const NAME: &[i32]`. */
function numbers(name, what, values) {
  return `${doc(what)}pub(crate) const ${name}: &[i32] = &[${values.join(", ")}];\n`;
}

function header(scene, source) {
  return [
    `//! The \`${scene}\` scene's sprites, and the logic that arranges them.`,
    "//!",
    `//! The sprite data below the sentinel line is generated from`,
    `//! \`scripts/anim/${source}\` by \`scripts/sprite_port.mjs\`; the scene`,
    "//! logic above it is written by hand. Hand-editing either is fine — the",
    "//! generator is provenance rather than a build step, and a rerun only",
    "//! rewrites what is below the line.",
    "",
  ].join("\n");
}

// The Rust grids have deliberately diverged from these prototypes, and this is
// the one thing a rerun of this script will quietly undo.
//
// The scenes' Rust alphabet grew two characters the prototypes do not have:
// '+' and '-', a half and a quarter *wash* — a checker resolved at the panel's
// own pixel pitch, inside an art pixel, which reads as a grey from across a
// kitchen. That is a 1-bit e-paper technique and nothing else: the prototypes
// draw on a canvas that has 256 real greys, so a checker there would be a lie
// about how the panel behaves, and teaching blit() to fake one would make the
// prototype *less* useful as the place the shapes are reviewed. The shapes are
// what these files are provenance for; the shading is the port's own.
//
// So the washes live only in the Rust, they are hand-edited there (which the
// scene headers have always allowed), and this script warns rather than
// silently reverting them — see `washedConsts` below. Re-apply by hand after a
// rerun, or don't rerun.

/** The generated consts in `source` that carry a `+` or `-` wash. */
function washedConsts(source) {
  const names = [];
  let current = null;
  for (const line of source.split("\n")) {
    const declared = /^pub\(crate\) const (\w+)/.exec(line);
    if (declared) current = declared[1];
    // Only sprite rows: a quoted run holding one of the two wash characters.
    if (current && /"[^"]*[+-][^"]*"/.test(line) && !names.includes(current)) {
      names.push(current);
    }
  }
  return names;
}

/** Write `file`, keeping whatever a person wrote outside the sentinels. */
async function emit(file, fallbackHeader, sections) {
  const target = path.join(OUT, file);
  let head = fallbackHeader;
  let tail = "";
  let washed = [];
  try {
    const existing = await readFile(target, "utf8");
    const from = existing.indexOf(BEGIN);
    const to = existing.indexOf(END);
    if (from >= 0 && to > from) {
      head = existing.slice(0, from);
      tail = existing.slice(to + END.length).replace(/^\n+/, "\n");
      washed = washedConsts(existing.slice(from, to));
    } else if (from >= 0 || to >= 0) {
      throw new Error(`${file}: one sentinel without the other — refusing to guess`);
    }
  } catch (err) {
    if (err.code !== "ENOENT") throw err;
  }
  const body = sections.join("\n");
  await writeFile(target, `${head}${BEGIN}\n\n${body}\n${END}\n${tail}`);
  if (washed.length > 0) {
    console.warn(
      `\n!! ${file}: dropped the hand-painted washes from ${washed.join(", ")}.\n` +
        `!! The prototypes cannot express '+' / '-' (see the note above\n` +
        `!! washedConsts); re-apply them by hand, or restore the file.\n`
    );
  }
  return target;
}

/* ----------------------------------------------------------------- clawd */

async function clawd() {
  const m = await load("clawd.draw.js", [
    "CLAWD",
    "CUP",
    "KETTLE",
    "KETTLE_TILT",
    "GRINDER",
    "CRANK_UP",
    "CRANK_DOWN",
    "STEAM_A",
    "STEAM_B",
    "FLAME_A",
    "FLAME_B",
    "BEAN",
  ]);

  // The ten poses, each already pasted together by the prototype's load-time
  // `clawdFrame()` calls. `dyL`/`dyR` are how far each claw is lifted.
  const poses = [
    ["CLAWD_IDLE", "idle", "Clawd at rest: eyes open, both claws down"],
    ["CLAWD_BLINK", "blink", "[`CLAWD_IDLE`] with the eyes shut"],
    ["CLAWD_CRANK_UP", "crankUp", "Right claw raised 3 px, on the crank's up-beat"],
    ["CLAWD_CRANK_DOWN", "crankDown", "Right claw dropped 2 px, on the crank's down-beat"],
    ["CLAWD_CRANK_UP_BLINK", "crankUpBlink", "[`CLAWD_CRANK_UP`] with the eyes shut"],
    ["CLAWD_POUR_A", "pourA", "Pouring, right claw up 1 px"],
    ["CLAWD_POUR_B", "pourB", "Pouring, both claws up — the kettle's other beat"],
    ["CLAWD_POUR_BLINK", "pourBlink", "[`CLAWD_POUR_A`] with the eyes shut"],
    ["CLAWD_CELEB_A", "celebA", "Celebrating: happy eyes, both claws thrown high"],
    ["CLAWD_CELEB_B", "celebB", "Celebrating, claws lower — the hop's other beat"],
  ];

  const sections = [];
  for (const [name, key, doc] of poses) {
    const pose = m.CLAWD[key];
    if (!pose) throw new Error(`clawd: no pose named ${key}`);
    sections.push(grid(name, doc, pose));
  }
  for (const [name, doc] of [
    ["CUP", "The mug. Interior cols 1..=14, rows 1..=12 — twelve fillable rows"],
    ["KETTLE", "The upright kettle, spout up-right. Stove phase"],
    ["KETTLE_TILT", "The gooseneck kettle, tilted: the neck arcs right and turns down"],
    ["GRINDER", "The hand grinder: hopper, funnel, burr collar, body, catch drawer"],
    ["CRANK_UP", "The crank, arm up. Shares its hub rows with [`CRANK_DOWN`]"],
    ["CRANK_DOWN", "The crank, arm down. See [`CRANK_UP`]"],
    ["STEAM_A", "A steam wisp, first frame"],
    ["STEAM_B", "A steam wisp, second frame"],
    ["FLAME_A", "A flame, first frame"],
    ["FLAME_B", "A flame, second frame"],
    ["BEAN", "A coffee bean: a hopping one, a spilt one, a confetti one"],
  ]) {
    sections.push(grid(name, doc, m[name]));
  }

  return emit("clawd.rs", header("Clawd the barista", "clawd.draw.js"), sections);
}

/* --------------------------------------------------------------- machine */

async function machine() {
  const m = await load("machine.draw.js", [
    "HOPPER",
    "BEAN",
    "BEAN_POS",
    "BEAN_BOUNCE",
    "GRINDER_BOX",
    "GEAR_A",
    "GEAR_B",
    "GAUGE_LOW",
    "GAUGE_MID",
    "GAUGE_HIGH",
    "GAUGE_TABLE",
    "FLAME_A",
    "FLAME_B",
    "STEAM_A",
    "STEAM_B",
    "FLAG_A",
    "FLAG_B",
    "CUP_HANDLE",
    "DOT",
    "DRIP",
    "PIPE_WAYPOINTS",
    "GROUNDS_DOTS",
    "BUBBLE_X",
    "DRIP_X",
    "chamberBox",
    "cupBox",
    "pipeInteriorCells",
  ]);

  const sections = [];
  for (const [name, doc] of [
    ["HOPPER", "The bean hopper's tapered outline"],
    ["BEAN", "A bean in the hopper"],
    ["GRINDER_BOX", "The grinder housing. Right-edge gap on row 3 is the chute exit"],
    ["GEAR_A", "The burr, `+` spokes"],
    ["GEAR_B", "The burr, `x` spokes. Alternating the two reads as rotation"],
    ["GAUGE_LOW", "The pressure dial, needle down-left"],
    ["GAUGE_MID", "The pressure dial, needle up"],
    ["GAUGE_HIGH", "The pressure dial, needle up-right"],
    ["FLAME_A", "The burner under the chamber, first flicker frame"],
    ["FLAME_B", "The burner under the chamber, second flicker frame"],
    ["STEAM_A", "A steam curl over the cup, first frame"],
    ["STEAM_B", "A steam curl over the cup, second frame"],
    ["FLAG_A", "The finish flag, first taper"],
    ["FLAG_B", "The finish flag, second taper"],
    ["CUP_HANDLE", "The cup's ring handle"],
    ["DOT", "One art pixel: a ground, a bubble, a trickle, a filled pipe cell"],
    ["DRIP", "A drip falling through the chamber window"],
  ]) {
    sections.push(grid(name, doc, m[name]));
  }

  // The two boxes the prototype builds with `rectOutline()` and then punches
  // ports into. Emitted whole so the ports are visible in the source.
  sections.push(
    grid(
      "CHAMBER_BOX",
      "The brew chamber's window. Left-edge gap rows 3..=5 is the chute intake, right-edge gap row 6 the pipe exit",
      m.chamberBox()
    )
  );
  sections.push(grid("CUP_BOX", "The cup's outline", m.cupBox()));

  // The gauge tables, by name rather than by value, so the sweep reads.
  const named = new Map([
    [m.GAUGE_LOW, "GAUGE_LOW"],
    [m.GAUGE_MID, "GAUGE_MID"],
    [m.GAUGE_HIGH, "GAUGE_HIGH"],
  ]);
  for (const [phase, konst, doc] of [
    ["grinding", "GAUGE_GRINDING", "The dial through grinding: resting, all four beats."],
    ["heating up", "GAUGE_HEATING", "The dial through heating: the needle climbs over the four beats."],
    ["brewing", "GAUGE_BREWING", "The dial through brewing: pinned high, all four beats."],
    ["enjoy", "GAUGE_ENJOY", "The dial once the coffee is poured: back to resting."],
  ]) {
    const entries = m.GAUGE_TABLE[phase].map((frame) => {
      const name = named.get(frame);
      if (!name) throw new Error(`machine: gauge frame for ${phase} is not one of the three`);
      return name;
    });
    sections.push(frames(konst, doc, entries));
  }

  sections.push(points("BEAN_POS", "Where the four hopper beans sit, relative to the hopper.", m.BEAN_POS));
  sections.push(
    numbers("BEAN_BOUNCE", "How far a bean is lifted on each of the four beats.", m.BEAN_BOUNCE)
  );
  sections.push(points("GROUNDS_DOTS", "The static pile of grounds on the chamber floor.", m.GROUNDS_DOTS));
  sections.push(
    numbers("BUBBLE_X", "The columns the heating phase's bubbles rise up.", m.BUBBLE_X)
  );
  sections.push(numbers("DRIP_X", "The columns the brewing phase's drips fall down.", m.DRIP_X));
  sections.push(
    points(
      "PIPE_WAYPOINTS",
      "The pipe's Manhattan path: chamber exit, rise, long run over the gauge, descent, run into the cup. The walls and the corner flanges are drawn from these.",
      m.PIPE_WAYPOINTS
    )
  );
  sections.push(
    points(
      "PIPE_INTERIOR",
      "Every interior cell of that path, **in path order** — the progress bar *is* the plumbing, so filling the first `n` of these is the whole of the fill.",
      m.pipeInteriorCells()
    )
  );

  return emit("machine.rs", header("glass machine", "machine.draw.js"), sections);
}

/* ------------------------------------------------------------------- main */

for (const written of await Promise.all([clawd(), machine()])) {
  console.log(`wrote ${path.relative(ROOT, written)}`);
}
