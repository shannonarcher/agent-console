// Writes a release's manifest.json and notes.md (used by .github/workflows/release.yml).
//
//   bun tools/release-manifest.ts --channel nightly --dist dist [--prev <commit or tag>]
//
// The manifest names the build (version from Cargo.toml, commit, channel, commit date), the
// changes since the previous release of the channel (commit subjects, newest first), and
// each platform's archive (dist/agent-console-<target>.tar.gz) with its sha256. The console's
// updater (src/updater.rs) reads it.
import { createHash } from "node:crypto";
import { readdirSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { spawnSync } from "node:child_process";

function arg(name: string, def = ""): string {
  const i = process.argv.indexOf(`--${name}`);
  return i > 0 && process.argv[i + 1] ? process.argv[i + 1] : def;
}

function git(...args: string[]): string {
  const r = spawnSync("git", args, { encoding: "utf8" });
  return r.status === 0 ? r.stdout.trim() : "";
}

const channel = arg("channel", "nightly");
const dist = arg("dist", "dist");
const prev = arg("prev");
const commit = git("rev-parse", "--short=7", "HEAD");
const date = Number(git("log", "-1", "--format=%ct")) || Math.floor(Date.now() / 1000);
const version = /^version\s*=\s*"([^"]+)"/m.exec(readFileSync("Cargo.toml", "utf8"))?.[1] ?? "0.0.0";

// changes since the previous release (when git knows it), else the last 20 commits
const known = !!prev && spawnSync("git", ["cat-file", "-e", `${prev}^{commit}`]).status === 0;
const range = known ? [`${prev}..HEAD`] : ["-n", "20", "HEAD"];
const changes = git("log", "--no-merges", "--format=%s", ...range)
  .split("\n")
  .map((s) => s.trim())
  .filter(Boolean)
  .slice(0, 50);

const assets: Record<string, { name: string; sha256: string; size: number }> = {};
for (const f of readdirSync(dist)) {
  const m = /^agent-console-(.+)\.tar\.gz$/.exec(f);
  if (!m) continue;
  const buf = readFileSync(join(dist, f));
  assets[m[1]] = { name: f, sha256: createHash("sha256").update(buf).digest("hex"), size: buf.length };
}
if (!Object.keys(assets).length) {
  console.error(`no agent-console-<target>.tar.gz in ${dist}`);
  process.exit(1);
}

const manifest = { version, commit, channel, date, changes, assets };
writeFileSync(join(dist, "manifest.json"), JSON.stringify(manifest, null, 2) + "\n");

const day = new Date(date * 1000).toISOString().slice(0, 10);
const title = channel === "stable" ? `v${version}` : `Nightly ${day}`;
const notes = [
  `${title} (${commit})`,
  "",
  changes.length ? "Changes:" : "No changes listed.",
  ...changes.map((c) => `- ${c}`),
  "",
  "Agent Console updates itself from these files (Settings > Updates). Each archive's sha256 is in manifest.json.",
].join("\n");
writeFileSync(join(dist, "notes.md"), notes + "\n");
console.log(`${title}: ${changes.length} changes, ${Object.keys(assets).join(", ")}`);
