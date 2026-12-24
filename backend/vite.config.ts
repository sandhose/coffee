import { cloudflare } from "@cloudflare/vite-plugin";
import { defineConfig } from "vite";

export default defineConfig({
  // The port the README's local-run instructions and tools/tls-proof use.
  server: { port: 8787 },
  plugins: [cloudflare()],
});
