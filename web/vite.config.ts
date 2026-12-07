import { defineConfig } from "vite";
import solid from "vite-plugin-solid";

// `bun run build` -> ../static (committed, so `cargo run` needs no bun).
// Stable file names: the server serves them with no-cache, and hot reload fetches /app.js.
export default defineConfig({
  root: import.meta.dirname,
  plugins: [solid()],
  server: { port: 5199, strictPort: true },
  build: {
    outDir: "../static",
    emptyOutDir: true,
    target: "es2022",
    modulePreload: false,
    rollupOptions: {
      output: { entryFileNames: "app.js", assetFileNames: "app[extname]" },
    },
  },
});
