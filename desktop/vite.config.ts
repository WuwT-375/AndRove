import { defineConfig } from "vite";
import react from "@vitejs/plugin-react";
import { fileURLToPath } from "node:url";

// Tauri serves the built files from disk; the dev server is only for `tauri dev`
// and for browser previews of the UI.
export default defineConfig({
  plugins: [react()],
  // ui/ lives outside desktop/, so resolve shared packages from desktop/node_modules.
  resolve: {
    alias: [
      { find: /^three\/addons\//, replacement: fileURLToPath(new URL("./node_modules/three/examples/jsm/", import.meta.url)) },
      { find: /^three$/, replacement: fileURLToPath(new URL("./node_modules/three/build/three.module.js", import.meta.url)) },
    ],
  },
  clearScreen: false,
  server: { port: 1420, strictPort: true },
  envPrefix: ["VITE_", "TAURI_ENV_"],
  build: {
    target: "safari16",
    outDir: "dist",
    chunkSizeWarningLimit: 4096,
    sourcemap: false,
  },
});
