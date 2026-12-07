import { defineConfig } from "@playwright/test";

export default defineConfig({
  testDir: ".",
  // BENCH=1 runs the browser benchmark (*.bench.ts) instead of the functional suite.
  testMatch: process.env.BENCH ? /.*\.bench\.ts$/ : /.*\.spec\.ts$/,
  timeout: 60_000,
  retries: 0,
  workers: 1,
  outputDir: "/tmp/results/artifacts",
  reporter: [["list"], ["html", { outputFolder: "/tmp/results/report", open: "never" }]],
  use: {
    baseURL: `http://127.0.0.1:${process.env.PORT ?? 4810}`,
    viewport: { width: 1280, height: 800 },
    // dark first: "System" follows this; light-mode screenshots pick a light preset
    colorScheme: "dark",
    screenshot: "only-on-failure",
    trace: "retain-on-failure",
  },
});
