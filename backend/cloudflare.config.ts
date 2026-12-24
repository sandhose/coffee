import { bindings, defineConfig } from "cf/config";

export default defineConfig({
  worker: {
    name: "coffee-log",
    entrypoint: "src/index.ts",
    compatibilityDate: "2026-12-17",
    workersDev: true,
    previewUrls: false,
    observability: { enabled: true },
    env: {
      DB: bindings.d1({ name: "coffee-log", id: "7ffed791-f4cd-4fd1-b4e7-7054aaf2796a" }),
      DEVICE_TOKEN: bindings.secret(),
      READ_TOKEN: bindings.secret(),
    },
  },
});
