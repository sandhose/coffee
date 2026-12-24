// Replaces the local D1 state with seed/prod.sql.
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const DATABASE_ID = "7ffed791-f4cd-4fd1-b4e7-7054aaf2796a";

// Local `cf d1 raw` applies the statement size limit to all of --sql, so each statement is a batch item.
const batch = readFileSync("seed/prod.sql", "utf8")
  .split(/^(?=(?:PRAGMA|CREATE|INSERT|DELETE) )/m)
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
