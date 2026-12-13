/// <reference types="vitest/config" />
import { defineConfig } from "vite";
import preact from "@preact/preset-vite";

export default defineConfig({
  plugins: [preact()],
  clearScreen: false,
  server: { port: 1420, strictPort: true, host: "127.0.0.1" },
  build: { target: "es2022" },
  // Tauri names the system it builds for; empty in a plain `pnpm build` or test.
  define: { __PLATFORM__: JSON.stringify(process.env.TAURI_ENV_PLATFORM ?? "") },
  // The app loads only the language in use; tests check text in both.
  test: { setupFiles: ["./vitest.setup.ts"], exclude: ["**/node_modules/**", "target/**", "src-tauri/target/**"] },
});
