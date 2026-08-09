// Clawd the barista — genuine pixel art for a 480x112 1-bit e-paper stage.
// Art-pixel scale S = 4  ->  120 x 28 art-pixel grid. Everything is a bitmap
// blitted at that scale; the only non-blit drawing is the header text line.
//
//   '#' = black   'o' = forced white (punches out whatever is underneath)
//   '.' = transparent

export const meta = { name: "Clawd the barista (pixel)", id: "clawd" };

const S = 4;
const GW = 120; // art px wide
const GH = 28; // art px tall

/* ------------------------------------------------------------------ blit */

function blit(ctx, grid, ax, ay) {
  for (let r = 0; r < grid.length; r++) {
    const row = grid[r];
    const y = ay + r;
    if (y < 0 || y >= GH) continue;
    for (let c = 0; c < row.length; c++) {
      const ch = row[c];
      if (ch === ".") continue;
      const x = ax + c;
      if (x < 0 || x >= GW) continue;
      ctx.fillStyle = ch === "o" ? "#fff" : "#000";
      ctx.fillRect(x * S, y * S, S, S);
    }
  }
}

const solid = (w, h, ch) => Array.from({ length: h }, () => ch.repeat(w));
const blank = (w, h) => solid(w, h, ".");
const mirror = (g) => g.map((r) => [...r].reverse().join(""));

function paste(canvas, part, x, y) {
  const g = canvas.map((r) => r.split(""));
  for (let r = 0; r < part.length; r++) {
    for (let c = 0; c < part[r].length; c++) {
      const ch = part[r][c];
      if (ch === ".") continue;
      const yy = y + r;
      const xx = x + c;
      if (yy < 0 || yy >= g.length || xx < 0 || xx >= g[0].length) continue;
      g[yy][xx] = ch;
    }
  }
  return g.map((r) => r.join(""));
}

/* --------------------------------------------------------- Clawd's parts */

// Big mitten claw, 10x10. The pincer notch opens outward (left).
const CLAW_L = [
  "..######..",
  ".#oooooo#.",
  "#oooooooo#",
  "#oooooooo#",
  ".###ooooo#",
  "...#ooooo#",
  ".###ooooo#",
  "#oooooooo#",
  ".#oooooo#.",
  "..######..",
];

// Rounded shell, 14x10, with a 6px smile baked in.
const BODY = [
  "..##########..",
  ".#oooooooooo#.",
  "#oooooooooooo#",
  "#oooooooooooo#",
  "#oooooooooooo#",
  "#ooo#oooo#ooo#",
  "#oooo####oooo#",
  "#oooooooooooo#",
  ".#oooooooooo#.",
  "..##########..",
];

// 4x4 eye + 2px stalk. Glint punched into the top-left of the pupil.
const EYE_OPEN = [".##.", "#o##", "####", ".##.", ".##.", ".##."];
const EYE_SHUT = ["....", "....", "####", ".##.", ".##.", ".##."];
const EYE_HAPPY = [".##.", "#..#", "....", ".##.", ".##.", ".##."];

// 3 stubby legs per side; outer pair splays outward on the last row.
const LEGS = [".#..........#.", ".#.#.#..#.#.#.", "#..#.#..#.#..#"];

// Compose one 36x18 Clawd frame.
function clawdFrame(eyes, dyL, dyR) {
  const clampArm = (v) => Math.max(7, Math.min(14, v));
  let g = blank(36, 18);
  g = paste(g, CLAW_L, 0, 6 + dyL);
  g = paste(g, mirror(CLAW_L), 26, 6 + dyR);
  g = paste(g, ["#"], 10, clampArm(11 + dyL));
  g = paste(g, ["#"], 25, clampArm(11 + dyR));
  g = paste(g, BODY, 11, 6);
  g = paste(g, eyes, 13, 0);
  g = paste(g, eyes, 19, 0);
  g = paste(g, LEGS, 11, 15);
  return g;
}

const CLAWD = {
  idle: clawdFrame(EYE_OPEN, 0, 0),
  blink: clawdFrame(EYE_SHUT, 0, 0),
  crankUp: clawdFrame(EYE_OPEN, 0, -3),
  crankDown: clawdFrame(EYE_OPEN, 0, 2),
  crankUpBlink: clawdFrame(EYE_SHUT, 0, -3),
  pourA: clawdFrame(EYE_OPEN, 0, -1),
  pourB: clawdFrame(EYE_OPEN, -1, -2),
  pourBlink: clawdFrame(EYE_SHUT, 0, -1),
  celebA: clawdFrame(EYE_HAPPY, -5, -5),
  celebB: clawdFrame(EYE_HAPPY, -3, -3),
};

/* ---------------------------------------------------------------- props */

// Mug, 19x14. Interior is cols 1..14, rows 1..12 (12 fillable rows).
const CUP = [
  "################...",
  "#oooooooooooooo#...",
  "#oooooooooooooo####",
  "#oooooooooooooo#oo#",
  "#oooooooooooooo#oo#",
  "#oooooooooooooo#oo#",
  "#oooooooooooooo####",
  "#oooooooooooooo#...",
  "#oooooooooooooo#...",
  "#oooooooooooooo#...",
  "#oooooooooooooo#...",
  "#oooooooooooooo#...",
  "#oooooooooooooo#...",
  ".##############....",
];

// Upright kettle, 20x13. Spout tip pokes up-right around local (16..19, 5).
const KETTLE = [
  "....######..........",
  "...#oooooo#.........",
  "..#oooooooo#........",
  "..############......",
  ".#oooooooooo#.......",
  "#oooooooooooo#..####",
  "#oooooooooooo#.##oo#",
  "#oooooooooooo###ooo#",
  "#ooooooooooooooooo#.",
  "#oooooooooooooo###..",
  "#oooooooooooooo#....",
  ".##############.....",
  "..############......",
];

// Tilted gooseneck kettle, 30x14. The neck rises out of the pot, arcs right
// and turns down; its tip is local (26..27, 2) so the stream falls clear of
// the pot and lands in the middle of the mug.
const KETTLE_TILT = [
  "..............############....",
  "............##...........##...",
  "...........##.............##..",
  ".....###...##.................",
  "....#####..##.................",
  "...#############..............",
  "..#ooooooooooooo#.............",
  ".#ooooooooooooooo#............",
  "#ooooooooooooooooo#...........",
  "#ooooooooooooooooo#...........",
  "#ooooooooooooooooo#...........",
  ".#ooooooooooooooo#............",
  "..###############.............",
  "....###########...............",
];

// Hand grinder, 22x15: hopper, funnel, burr collar, body, base.
const GRINDER = [
  "....################..",
  "....#oooooooooooooo#..",
  ".....#oooooooooooo#...",
  "......#oooooooooo#....",
  ".......##########.....",
  "......############....",
  "......#oooooooooo#....",
  "......#oooooooooo#....",
  "......#oooooooooo#....",
  "......#oooooooooo#....",
  "......#oooooooooo#....",
  "......#oooooooooo#....",
  ".....##############...",
  ".....#oooooooooooo#...",
  "....################..",
];

// Crank, 9x14. Hub sits at local rows 6..7 in BOTH frames so the axle never
// moves; only the arm and knob swing.
const CRANK_UP = [
  "####.....",
  "#oo#.....",
  "#oo#.....",
  "####.....",
  "..##.....",
  "....##...",
  "......###",
  "......###",
  ".........",
  ".........",
  ".........",
  ".........",
  ".........",
  ".........",
];
const CRANK_DOWN = [
  ".........",
  ".........",
  ".........",
  ".........",
  ".........",
  ".........",
  "......###",
  "......###",
  "....##...",
  "..##.....",
  "####.....",
  "#oo#.....",
  "#oo#.....",
  "####.....",
];

// Steam wisp 5x5, two frames.
const STEAM_A = ["..#..", ".#...", "..#..", "...#.", "..#.."];
const STEAM_B = [".#...", "..#..", "...#.", "..#..", ".#..."];

// Flame 7x4, two frames.
const FLAME_A = ["...#...", "..#o#..", ".#ooo#.", ".#####."];
const FLAME_B = ["..#....", "...#o#.", ".#ooo#.", ".#####."];

// Coffee bean 4x3.
const BEAN = [".##.", "####", ".##."];

/* --------------------------------------------------------------- layout */
// Anchors shared by every phase (e-paper ghosting discipline).
const CLAWD_Y = 8; // Clawd occupies rows 8..25
const CUP_X = 86;
const CUP_Y = 12; // mug rows 12..25
// Coffee is inset 1px from the mug walls so the silhouette still reads at 100%.
const FILL_X = CUP_X + 2; // cols 88..99
const FILL_W = 12;
const FILL_BOT = CUP_Y + 12; // last fillable row = 24
const FILL_ROWS = 12;
const GROUND_Y = 26;

const STREAM_X = 93; // directly under the gooseneck tip
const GRINDER_X = 52;
const GRINDER_Y = 11;
const CRANK_X = 52; // hub lands on the grinder's left wall (col 58)
const CRANK_Y = 11;
const KETTLE_X = 58;
const KETTLE_Y = 9;
const TILT_X = 67;
const TILT_Y = 8;

/* ----------------------------------------------------------------- draw */

export function draw(ctx, s) {
  const beat = ((s && s.beat) | 0) & 3;
  const phase = (s && s.phase) || "brewing";
  const pctRaw = s && typeof s.percent === "number" ? s.percent : 0;
  const pct = Math.max(0, Math.min(100, pctRaw));
  const blinkNow = beat === 3;

  // background
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, GW * S, GH * S);

  // ---- header text (the one non-blit element) ----
  ctx.fillStyle = "#000";
  ctx.font = 'bold 12px ui-monospace, "SF Mono", Menlo, Consolas, monospace';
  ctx.textBaseline = "alphabetic";
  ctx.textAlign = "left";
  const name = String((s && s.productName) || "coffee").slice(0, 22);
  ctx.fillText(name, 4, 12);
  ctx.textAlign = "right";
  const ml = `${Math.round((s && s.dispensedMl) || 0)}/${Math.round((s && s.targetMl) || 0)}ml`;
  ctx.fillText(`${Math.round(pct)}%  ${ml}`, GW * S - 4, 12);
  ctx.textAlign = "left";

  // ---- ground ----
  blit(ctx, solid(GW, 1, "#"), 0, GROUND_Y);
  blit(ctx, [".#".repeat(GW / 2)], 0, GROUND_Y + 1);

  // ---- the mug is always in the same place ----
  const filled = phase === "enjoy" ? FILL_ROWS : Math.round((pct / 100) * FILL_ROWS);
  const fillRows = Math.max(0, Math.min(FILL_ROWS, filled));
  const surface = FILL_BOT - fillRows + 1; // topmost coffee row

  blit(ctx, CUP, CUP_X, CUP_Y);
  if (fillRows > 0) blit(ctx, solid(FILL_W, fillRows, "#"), FILL_X, surface);

  if (phase === "grinding") drawGrinding(ctx, beat, blinkNow);
  else if (phase === "heating up") drawHeating(ctx, beat, blinkNow);
  else if (phase === "enjoy") drawEnjoy(ctx, beat);
  else drawBrewing(ctx, beat, blinkNow, fillRows, surface);
}

/* --------------------------------------------------------- phase: grind */

function drawGrinding(ctx, beat, blinkNow) {
  const up = beat % 2 === 0;
  blit(ctx, GRINDER, GRINDER_X, GRINDER_Y);

  // beans hopping over the hopper mouth (row 11)
  const hop = [
    [57, 7, 6],
    [63, 5, 7],
    [68, 6, 5],
  ];
  for (let i = 0; i < hop.length; i++) {
    const [bx, a, b] = hop[i];
    blit(ctx, BEAN, bx, (beat + i) % 2 === 0 ? a : b);
  }

  // grounds piling up in the catch drawer (interior row 24, cols 58..71)
  let pile = "";
  for (let i = 0; i < 12; i++) pile += (i + beat) % 3 === 0 ? "." : "#";
  blit(ctx, [pile], 58, 24);

  // a couple of grains that missed the drawer
  const spill = [
    [74, 25],
    [77, 24],
    [79, 25],
  ];
  for (let i = 0; i < spill.length; i++) {
    if ((i + beat) % 3 !== 0) blit(ctx, ["#"], spill[i][0], spill[i][1]);
  }

  // Clawd first, then the crank on top, so the knob reads as held in his claw
  const f = blinkNow ? CLAWD.crankUpBlink : up ? CLAWD.crankUp : CLAWD.crankDown;
  blit(ctx, f, 20, CLAWD_Y);
  blit(ctx, up ? CRANK_UP : CRANK_DOWN, CRANK_X, CRANK_Y);
}

/* --------------------------------------------------------- phase: heat  */

function drawHeating(ctx, beat, blinkNow) {
  blit(ctx, KETTLE, KETTLE_X, KETTLE_Y);

  // flames licking the kettle bottom (kettle base row = 21)
  const even = beat % 2 === 0;
  blit(ctx, even ? FLAME_A : FLAME_B, 60, 22);
  blit(ctx, even ? FLAME_B : FLAME_A, 67, 22);

  // steam curling off the spout tip (cols 73..77, row 14)
  blit(ctx, even ? STEAM_A : STEAM_B, 73, 9);
  blit(ctx, even ? STEAM_B : STEAM_A, 76, 5);

  // Clawd stands at the stove, right claw against the kettle
  blit(ctx, blinkNow ? CLAWD.blink : CLAWD.idle, 22, CLAWD_Y);
}

/* --------------------------------------------------------- phase: brew  */

function drawBrewing(ctx, beat, blinkNow, fillRows, surface) {
  // Clawd goes down first so the kettle sits in front of his grip
  const f = blinkNow ? CLAWD.pourBlink : beat % 2 === 0 ? CLAWD.pourA : CLAWD.pourB;
  blit(ctx, f, 33, CLAWD_Y);
  blit(ctx, KETTLE_TILT, TILT_X, TILT_Y);

  // pour: dashed 2px column from under the tip (row 11) down to the coffee
  const top = TILT_Y + 3; // row 11
  const stop = fillRows > 0 ? surface - 1 : FILL_BOT;
  const off = beat % 2 === 0 ? 0 : 2;
  for (let y = top; y <= stop; y++) {
    if ((y - top + off) % 4 < 2) blit(ctx, ["##"], STREAM_X, y);
  }

  // splash at the surface on odd beats
  if (beat % 2 === 1 && stop >= top) {
    blit(ctx, ["#"], STREAM_X - 3, stop);
    blit(ctx, ["#"], STREAM_X + 4, stop);
    blit(ctx, ["#"], STREAM_X - 5, stop - 1);
    blit(ctx, ["#"], STREAM_X + 6, stop - 1);
  }
}

/* --------------------------------------------------------- phase: enjoy */

function drawEnjoy(ctx, beat) {
  const even = beat % 2 === 0;

  // three wisps rising off a full mug (rim is row 12)
  blit(ctx, even ? STEAM_A : STEAM_B, 88, 7);
  blit(ctx, even ? STEAM_B : STEAM_A, 93, 6);
  blit(ctx, even ? STEAM_A : STEAM_B, 98, 7);

  // hop: Clawd rises a pixel on the up-beat
  blit(ctx, even ? CLAWD.celebA : CLAWD.celebB, 30, CLAWD_Y + (even ? 0 : 1));

  // confetti beans, staggered on/off
  const conf = [
    [16, 5],
    [24, 9],
    [69, 6],
    [76, 11],
    [8, 13],
    [72, 17],
  ];
  for (let i = 0; i < conf.length; i++) {
    if ((i + beat) % 3 !== 2) blit(ctx, BEAN, conf[i][0], conf[i][1]);
  }
}
