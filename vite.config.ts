/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import preact from "@preact/preset-vite";
import tauri from "./src-tauri/tauri.conf.json" with { type: "json" };

const dev = new URL(tauri.build.devUrl);

export default defineConfig({
  plugins: [preact()],
  clearScreen: false,
  server: { port: Number(dev.port), strictPort: true, host: dev.hostname },
  build: { target: "es2022" },
  // Tauri names the system it builds for; empty in a plain `pnpm build` or test.
  define: { __PLATFORM__: JSON.stringify(process.env.TAURI_ENV_PLATFORM ?? "") },
  // The app loads only the language in use; tests check text in both.
  test: { setupFiles: ["./vitest.setup.ts"], exclude: ["**/node_modules/**", "target/**", "src-tauri/target/**"] },
});
