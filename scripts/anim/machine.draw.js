// "The glass machine" (pixel edition) — a cutaway pixel-art coffee
// contraption for a 480x112 1-bit e-paper stage. Redone from scratch as
// GENUINE PIXEL ART after a vector-path version was rejected as ugly.
//
// Technique: everything is authored on a 120x28 ART-PIXEL grid (art-pixel
// scale S = 4, so 120*4 x 28*4 = 480x112 exactly). Every shape is a sprite
// — an array of equal-length strings ('#' = black, '.' = transparent,
// 'o' = forced white) — blitted through the single fillRect-based blit()
// function at S x S per art-pixel. There is no ctx.arc/lineTo/path use
// anywhere. Animation is frame swaps (gear, flame, gauge, steam, flag) and
// whole-art-pixel movement (beans, bubbles, drips, trickle) — nothing
// rotates or scales. The one exception is a single small header text line
// (productName + percent + ml), which is allowed to use ctx.font.
//
// Scene, left to right (see concept.md for the full storyboard):
//   bean hopper -> grinder (gear frame-swap) -> chute -> brew chamber
//   (window showing grounds/bubbles/drips, flame underneath, gauge on top)
//   -> a stepped Manhattan pipe run whose interior fills black in step
//   with the real `percent` -> cup (fills bottom-up with dispensedMl).

export const meta = { name: "The glass machine (pixel)", id: "machine" };

const ART_W = 120;
const ART_H = 28;
const S = 4;
const W = ART_W * S; // 480
const H = ART_H * S; // 112

export function draw(ctx, s) {
  const state = s || {};
  const beat = normalizeBeat(state.beat);
  const phase = state.phase || "";
  const percent = clamp(state.percent, 0, 100);
  const dispensedMl = numOr(state.dispensedMl, 0);
  const targetMl = numOr(state.targetMl, 0);
  const productName = state.productName || "";

  const isGrinding = phase === "grinding";
  const isHeating = phase === "heating up";
  const isBrewing = phase === "brewing";
  const isEnjoy = phase === "enjoy";

  // White-fill first.
  ctx.fillStyle = "#fff";
  ctx.fillRect(0, 0, W, H);
  ctx.fillStyle = "#000";

  drawHeader(ctx, productName, percent, dispensedMl, targetMl);
  fillBlock(ctx, COUNTER_X, COUNTER_Y, COUNTER_W, 1);

  drawHopper(ctx, beat, isGrinding);
  drawGrinder(ctx, beat, isGrinding);
  fillBlock(ctx, CHUTE_X, CHUTE_Y, CHUTE_W, CHUTE_H);
  if (isGrinding) {
    const ty = 13 + (beat % 3);
    blit(ctx, TRICKLE, CHUTE_X + 1, ty);
  }

  drawPipe(ctx, percent);

  blit(ctx, chamberBox(), CHAMBER_X, CHAMBER_Y);
  for (let i = 0; i < GROUNDS_DOTS.length; i++) {
    blit(ctx, DOT, GROUNDS_DOTS[i][0], GROUNDS_DOTS[i][1]);
  }

  if (isHeating) {
    for (let i = 0; i < BUBBLE_X.length; i++) {
      const travel = (beat + i * 2) % 4;
      const by = CHAMBER_INTERIOR_Y1 - 1 - travel * 3;
      if (by >= CHAMBER_INTERIOR_Y0) blit(ctx, DOT, BUBBLE_X[i], by);
    }
    const flame = beat % 2 === 0 ? FLAME_A : FLAME_B;
    blit(ctx, flame, FLAME_X, FLAME_Y);
  }

  if (isBrewing) {
    for (let i = 0; i < DRIP_X.length; i++) {
      const travel = (beat + i * 2) % 4;
      const dy = CHAMBER_INTERIOR_Y0 + 1 + travel * 2;
      if (dy <= CHAMBER_INTERIOR_Y1 - 2) blit(ctx, DRIP, DRIP_X[i], dy);
    }
  }

  const gaugeFrames = GAUGE_TABLE[phase] || GAUGE_TABLE.grinding;
  blit(ctx, gaugeFrames[beat], GAUGE_X, GAUGE_Y);

  blit(ctx, cupBox(), CUP_X, CUP_Y);
  blit(ctx, CUP_HANDLE, CUP_X + CUP_W - 1, CUP_Y + 4);
  fillBlock(ctx, CUP_X - 2, CUP_SAUCER_Y, CUP_W + 4, 1);

  const ratio = clamp(
    targetMl > 0 ? dispensedMl / targetMl : percent / 100,
    0,
    1
  );
  const interiorH = CUP_H - 3;
  const fillH = Math.round(ratio * interiorH);
  if (fillH > 0) {
    fillBlock(ctx, CUP_X + 1, CUP_Y + CUP_H - 2 - fillH, CUP_W - 2, fillH);
  }

  if (isEnjoy) {
    const steam = beat % 2 === 0 ? STEAM_A : STEAM_B;
    blit(ctx, steam, CUP_X + 3, STEAM_Y);
    blit(ctx, steam, CUP_X + 8, STEAM_Y);
    fillBlock(ctx, FLAG_X, FLAG_POLE_Y, 1, FLAG_POLE_H);
    const flag = beat % 2 === 0 ? FLAG_A : FLAG_B;
    blit(ctx, flag, FLAG_X + 1, FLAG_POLE_Y);
  }
}

// ---- small utils -----------------------------------------------------

function clamp(v, min, max) {
  const n = typeof v === "number" && !isNaN(v) ? v : 0;
  return Math.max(min, Math.min(max, n));
}

function numOr(v, fallback) {
  return typeof v === "number" && !isNaN(v) ? v : fallback;
}

function normalizeBeat(b) {
  const n = typeof b === "number" && !isNaN(b) ? Math.floor(b) : 0;
  return ((n % 4) + 4) % 4;
}

function fitText(ctx, text, maxWidth) {
  if (!text) return "";
  if (ctx.measureText(text).width <= maxWidth) return text;
  let t = text;
  while (t.length > 1 && ctx.measureText(t + "…").width > maxWidth) {
    t = t.slice(0, -1);
  }
  return t + "…";
}

// ---- the one blitter ---------------------------------------------------

// Blits a sprite grid (array of equal-length strings) at art-pixel (ox,oy).
// '#' -> black, '.' -> transparent (leaves whatever is underneath),
// 'o' -> forced white. This is the ONLY drawing primitive besides the
// header's fillText — every shape in the scene passes through here.
function blit(ctx, grid, ox, oy) {
  for (let gy = 0; gy < grid.length; gy++) {
    const row = grid[gy];
    let x = 0;
    while (x < row.length) {
      const ch = row[x];
      if (ch === ".") {
        x++;
        continue;
      }
      let runEnd = x + 1;
      while (runEnd < row.length && row[runEnd] === ch) runEnd++;
      ctx.fillStyle = ch === "#" ? "#000" : "#fff";
      ctx.fillRect(
        (ox + x) * S,
        (oy + gy) * S,
        (runEnd - x) * S,
        S
      );
      x = runEnd;
    }
  }
}

// Solid filled rectangle, expressed as a generated sprite row repeated h
// times and blitted through the same blit() path.
function fillBlock(ctx, x, y, w, h) {
  const row = "#".repeat(w);
  const grid = [];
  for (let i = 0; i < h; i++) grid.push(row);
  blit(ctx, grid, x, y);
}

// Plain rectangle border, used for the chamber and cup boxes.
function rectOutline(w, h) {
  const rows = ["#".repeat(w)];
  for (let i = 0; i < h - 2; i++) {
    rows.push("#" + ".".repeat(w - 2) + "#");
  }
  rows.push("#".repeat(w));
  return rows;
}

// ---- hand-authored sprites ---------------------------------------------

const DOT = ["#"];
const BUBBLE = DOT;
const TRICKLE = DOT;
const DRIP = ["#", "#"];

const HOPPER = [
  "#########",
  "#.......#",
  ".#.....#.",
  "..#...#..",
  "...#.#...",
];

const BEAN = ["##"];
const BEAN_POS = [
  [1, 1],
  [5, 1],
  [2, 2],
  [5, 2],
];
const BEAN_BOUNCE = [0, -1, -1, 0];

const GRINDER_BOX = [
  "####.####",
  "#.......#",
  "#.......#",
  "#........", // right-edge gap: chute exit
  "#.......#",
  "#.......#",
  "#########",
];

// Two rotation frames: a "+" spoke pattern and an "x" spoke pattern.
// Alternating them each beat reads as a spinning burr at this scale.
const GEAR_A = [
  "..###..",
  ".#.#.#.",
  "#######",
  ".#.#.#.",
  "..###..",
];
const GEAR_B = [
  "#.....#",
  ".#...#.",
  "..#.#..",
  ".#...#.",
  "#.....#",
];

// Three needle frames sharing a common rim + hub; only the needle pixel
// moves (down-left / up / up-right), reading as a gauge sweep.
const GAUGE_LOW = [".###.", "##..#", "#.#.#", "#...#", ".###."];
const GAUGE_MID = [".###.", "#.#.#", "#.#.#", "#...#", ".###."];
const GAUGE_HIGH = [".###.", "#..##", "#.#.#", "#...#", ".###."];
const GAUGE_TABLE = {
  grinding: [GAUGE_LOW, GAUGE_LOW, GAUGE_LOW, GAUGE_LOW],
  "heating up": [GAUGE_LOW, GAUGE_MID, GAUGE_MID, GAUGE_HIGH],
  brewing: [GAUGE_HIGH, GAUGE_HIGH, GAUGE_HIGH, GAUGE_HIGH],
  enjoy: [GAUGE_LOW, GAUGE_LOW, GAUGE_LOW, GAUGE_LOW],
};

// Two flicker frames: three tufts, tall/short pattern swaps each beat.
const FLAME_A = [
  "....#.........#....",
  "...###...#...###...",
];
const FLAME_B = [
  "..........#........",
  "...#.....###...#...",
];

const STEAM_A = [".#.", "#..", ".#."];
const STEAM_B = [".#.", "..#", ".#."];

const FLAG_A = ["####", "###.", "##.."];
const FLAG_B = ["##..", "###.", "####"];

const CUP_HANDLE = [
  ".##.",
  "#..#",
  "#..#",
  "#..#",
  "#..#",
  "#..#",
  ".##.",
];

// ---- layout (art px) ----------------------------------------------------

const HOPPER_X = 5, HOPPER_Y = 6;
const GRINDER_X = 5, GRINDER_Y = 11;
const GEAR_X = GRINDER_X + 1, GEAR_Y = GRINDER_Y + 1;
const CHUTE_X = 13, CHUTE_Y = 13, CHUTE_W = 4, CHUTE_H = 3;

const CHAMBER_X = 17, CHAMBER_Y = 10, CHAMBER_W = 24, CHAMBER_H = 14;
const CHAMBER_INTERIOR_X0 = CHAMBER_X + 1;
const CHAMBER_INTERIOR_X1 = CHAMBER_X + CHAMBER_W - 2;
const CHAMBER_INTERIOR_Y0 = CHAMBER_Y + 1;
const CHAMBER_INTERIOR_Y1 = CHAMBER_Y + CHAMBER_H - 2;

const GAUGE_X = 27, GAUGE_Y = 6;
const FLAME_X = 19, FLAME_Y = 24;

const CUP_X = 97, CUP_Y = 9, CUP_W = 15, CUP_H = 15;
const CUP_SAUCER_Y = 24;
const STEAM_Y = 6;
const FLAG_X = 114, FLAG_POLE_Y = 6, FLAG_POLE_H = 8;

const COUNTER_X = 3, COUNTER_Y = 26, COUNTER_W = 114;

const GROUNDS_DOTS = [
  [20, 21], [23, 22], [26, 21], [29, 22], [32, 21], [35, 22], [37, 21],
];
const BUBBLE_X = [23, 28, 34];
const DRIP_X = [25, 33];

function chamberBox() {
  const rows = rectOutline(CHAMBER_W, CHAMBER_H);
  // Left-edge gap: chute intake (rows 3-5 local).
  for (const ly of [3, 4, 5]) {
    rows[ly] = "." + rows[ly].slice(1);
  }
  // Right-edge gap: pipe exit (row 6 local).
  rows[6] = rows[6].slice(0, -1) + ".";
  return rows;
}

function cupBox() {
  return rectOutline(CUP_W, CUP_H);
}

// ---- hopper / grinder ----------------------------------------------------

function drawHopper(ctx, beat, active) {
  blit(ctx, HOPPER, HOPPER_X, HOPPER_Y);
  for (let i = 0; i < BEAN_POS.length; i++) {
    const idx = (beat + i) % 4;
    const dy = active ? BEAN_BOUNCE[idx] : 0;
    blit(ctx, BEAN, HOPPER_X + BEAN_POS[i][0], HOPPER_Y + BEAN_POS[i][1] + dy);
  }
}

function drawGrinder(ctx, beat, active) {
  blit(ctx, GRINDER_BOX, GRINDER_X, GRINDER_Y);
  const gear = active && beat % 2 !== 0 ? GEAR_B : GEAR_A;
  blit(ctx, gear, GEAR_X, GEAR_Y);
}

// ---- pipe / progress plumbing --------------------------------------------

// A short rise out of the chamber, a long flat run above the gauge, a
// short descent, and a final short run into the cup — a Manhattan path
// built entirely from axis-aligned waypoints.
const PIPE_WAYPOINTS = [
  [CHAMBER_X + CHAMBER_W + 1, 16],
  [46, 16],
  [46, 12],
  [91, 12],
  [91, 16],
  [CUP_X - 1, 16],
];

function pipeInteriorCells() {
  const cells = [];
  for (let i = 0; i < PIPE_WAYPOINTS.length - 1; i++) {
    const [x0, y0] = PIPE_WAYPOINTS[i];
    const [x1, y1] = PIPE_WAYPOINTS[i + 1];
    if (y0 === y1) {
      const step = x1 > x0 ? 1 : -1;
      for (let x = x0; x !== x1; x += step) cells.push([x, y0]);
    } else {
      const step = y1 > y0 ? 1 : -1;
      for (let y = y0; y !== y1; y += step) cells.push([x0, y]);
    }
  }
  cells.push(PIPE_WAYPOINTS[PIPE_WAYPOINTS.length - 1]);
  return cells;
}

function drawPipe(ctx, percent) {
  // Walls: a 1-art-px black line on both sides of every straight run.
  for (let i = 0; i < PIPE_WAYPOINTS.length - 1; i++) {
    const [x0, y0] = PIPE_WAYPOINTS[i];
    const [x1, y1] = PIPE_WAYPOINTS[i + 1];
    if (y0 === y1) {
      const xlo = Math.min(x0, x1), xhi = Math.max(x0, x1);
      fillBlock(ctx, xlo, y0 - 1, xhi - xlo + 1, 1);
      fillBlock(ctx, xlo, y0 + 1, xhi - xlo + 1, 1);
    } else {
      const ylo = Math.min(y0, y1), yhi = Math.max(y0, y1);
      fillBlock(ctx, x0 - 1, ylo, 1, yhi - ylo + 1);
      fillBlock(ctx, x0 + 1, ylo, 1, yhi - ylo + 1);
    }
  }

  // Corner fittings: always-solid 3x3 flanges at each bend.
  for (let i = 1; i < PIPE_WAYPOINTS.length - 1; i++) {
    const [wx, wy] = PIPE_WAYPOINTS[i];
    fillBlock(ctx, wx - 1, wy - 1, 3, 3);
  }

  // Interior: the real progress bar, filled in path order.
  const cells = pipeInteriorCells();
  const filledN = Math.round((percent / 100) * cells.length);
  for (let i = 0; i < filledN; i++) {
    blit(ctx, DOT, cells[i][0], cells[i][1]);
  }
}

// ---- header text (the one allowed ctx.font usage) ------------------------

function drawHeader(ctx, productName, percent, dispensedMl, targetMl) {
  ctx.fillStyle = "#000";
  ctx.font = "bold 15px monospace";
  ctx.textAlign = "left";
  ctx.textBaseline = "alphabetic";
  const tail = `  ${Math.round(percent)}%  ${Math.round(dispensedMl)}/${Math.round(targetMl)} ml`;
  const tailWidth = ctx.measureText(tail).width;
  const name = fitText(ctx, productName, W - 16 - tailWidth);
  ctx.fillText(name + tail, 8, 18);
}
