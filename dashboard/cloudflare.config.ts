import { bindings, defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "coffee-dashboard",
    entrypoint: "src/server.ts",
    compatibilityDate: "2026-12-17",
    compatibilityFlags: ["nodejs_compat"],
    workersDev: true,
    previewUrls: false,
    observability: { enabled: true },
    env: {
      // The coffee-log Worker's database; this app only ever runs SELECTs on it.
      DB: bindings.d1({ name: "coffee-log", id: "7ffed791-f4cd-4fd1-b4e7-7054aaf2796a" }),
    },
  },
});
