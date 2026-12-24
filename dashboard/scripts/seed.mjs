// Replaces the local D1 state with seed/prod.sql, plus the backend's migrations it lacks.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const DATABASE_ID = "7ffed791-f4cd-4fd1-b4e7-7054aaf2796a";

// Local `cf d1 raw` applies the statement size limit to all of --sql, so each statement is a batch item.
// A comment after a statement counts as an empty statement, so the migrations lose theirs.
const dump = readFileSync("seed/prod.sql", "utf8");
const pending = readdirSync("../backend/migrations")
  .filter((name) => !dump.includes(`'${name}'`))
  .sort()
  .map((name) => readFileSync(join("../backend/migrations", name), "utf8").replace(/^\s*--.*\n/gm, ""));
const batch = [dump, ...pending]
  .join("\n")
  .split(/^(?=(?:PRAGMA|CREATE|INSERT|DELETE|DROP|ALTER) )/m)
  .filter((sql) => sql.trim())
  .map((sql) => ({ sql }));

const dir = mkdtempSync(join(tmpdir(), "coffee-seed-"));
try {
  const file = join(dir, "batch.json");
  writeFileSync(file, JSON.stringify(batch));
  rmSync(".cloudflare/state", { recursive: true, force: true });
  execFileSync("cf", ["d1", "raw", DATABASE_ID, "--local", "--batch:file", file], {
    stdio: ["ignore", "ignore", "inherit"],
  });
} finally {
  rmSync(dir, { recursive: true, force: true });
}
