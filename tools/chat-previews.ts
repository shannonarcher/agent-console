// Offline only. Register snapshots chosen by the operator, never paths from chat.
// bun tools/chat-previews.ts <new private bundle.json> <screenshot.png> [...]
import { createHash, randomUUID } from "node:crypto";
import { existsSync, lstatSync, readFileSync, realpathSync, renameSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { pathToFileURL } from "node:url";

function snapshot(file: string, media: boolean) {
    const path = resolve(file);
    const url = pathToFileURL(path);
    const video = media && /\.mp4$/i.test(path);
    if (url.host || (!video && !/\.png$/i.test(path)) || /^(?:\\\\|\/\/)/.test(file)) throw new Error("Expected local media");
    for (let p = path; ; p = dirname(p)) {
      if (lstatSync(p).isSymbolicLink()) throw new Error("Links and junctions are not allowed");
      if (p === dirname(p)) break;
    }
    const info = lstatSync(path);
    if (realpathSync.native(path) !== path || !info.isFile() || info.nlink !== 1 || info.size > (video ? 256 : 8) * 1024 * 1024)
      throw new Error("Expected a regular local PNG or MP4 within size limits");
    const id = createHash("sha256").update(url.href).digest("hex");
    if (video) {
      const data = readFileSync(path);
      if (data.length < 24 || data.readUInt32BE(0) < 16 || data.readUInt32BE(0) > data.length ||
          !/^ftyp(isom|iso2|mp41|mp42|avc1)$/.test(data.subarray(4, 12).toString("latin1"))) throw new Error("Invalid MP4");
      return { id, data };
    }
    const png = readFileSync(path);
    if (png.length < 45 || png.subarray(0, 16).toString("hex") !== "89504e470d0a1a0a0000000d49484452" ||
        png.subarray(-12).toString("hex") !== "0000000049454e44ae426082") throw new Error("Invalid PNG");
    const width = png.readUInt32BE(16);
    const height = png.readUInt32BE(20);
    if (!width || !height || width > 8192 || height > 8192 || width * height > 16_777_216)
      throw new Error("Invalid preview dimensions");
    return { id, data: png };
}

export function pack(files: string[]) {
  const images: Record<string, string> = {};
  let size = 2;
  for (const file of files) {
    const { id, data } = snapshot(file, false);
    images[id] = data.toString("base64");
    size += 70 + images[id].length;
    if (size > 32 * 1024 * 1024) throw new Error("Bundle exceeds 32 MiB");
  }
  return images;
}

// Publish the entire allowlist in one rename, including deletions. Never follow
// filenames supplied by a chat or expose a directory to the web server.
export function publish(out: string, files: string[]) {
  if (!out.endsWith(".pack") || files.length > 1024) throw new Error("Expected a .pack and up to 1024 files");
  if (existsSync(out) && (lstatSync(out).isSymbolicLink() || !lstatSync(out).isFile() ||
    readFileSync(out).subarray(0, 8).toString() !== "ACMEDIA1")) throw new Error("Refusing to overwrite unrelated file");
  const chunks = [Buffer.from("ACMEDIA1")];
  const ids = new Set<string>();
  let size = 8;
  for (const file of files) {
    const { id, data } = snapshot(file, true);
    if (ids.has(id)) throw new Error("Duplicate file");
    ids.add(id);
    size += 68 + data.length;
    if (size > 512 * 1024 * 1024) throw new Error("Pack exceeds 512 MiB");
    const header = Buffer.alloc(68);
    header.write(id);
    header.writeUInt32BE(data.length, 64);
    chunks.push(header, data);
  }
  const tmp = out + "." + randomUUID() + ".tmp";
  writeFileSync(tmp, Buffer.concat(chunks), { flag: "wx", mode: 0o600 });
  renameSync(tmp, out);
}

if (import.meta.main) {
  const [out, ...files] = process.argv.slice(2);
  if (!out || !files.length) throw new Error("Provide a private bundle path and explicit media files");
  if (out.endsWith(".pack")) publish(out, files);
  else writeFileSync(out, JSON.stringify(pack(files)), { flag: "wx", mode: 0o600 });
}
