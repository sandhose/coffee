import type { D1Migration } from "@cloudflare/vitest-plugin";

declare global {
  namespace Cloudflare {
    interface GlobalProps {
      mainModule: typeof import("../src/index");
    }
    interface Env {
      DB: D1Database;
      DEVICE_TOKEN: string;
      READ_TOKEN: string;
      TEST_MIGRATIONS: D1Migration[];
    }
  }
}
