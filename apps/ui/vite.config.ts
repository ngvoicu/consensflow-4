import react from "@vitejs/plugin-react";
import tailwindcss from "@tailwindcss/vite";
import { defineConfig } from "vitest/config";
import { devBridge } from "./devBridge.ts";

// The window's pages. Nothing is fetched from the network at run time: fonts and scripts
// are all in the bundle.
export default defineConfig({
  plugins: [react(), tailwindcss(), devBridge()],
  define: { __CF4_DEV_BRIDGE__: JSON.stringify("") },
  clearScreen: false,
  server: { port: 14200, strictPort: true },
  build: { target: "es2023", outDir: "dist", emptyOutDir: true },
  test: { environment: "node", include: ["src/**/*.test.ts", "src/**/*.test.tsx"] },
});
