// Pixel diff of two screenshot folders: `bun tools/shotdiff.ts e2e/out-vanilla e2e/out-solid`.
// Prints, per PNG, how many pixels differ and their bounding box. No dependencies:
// a minimal decoder for the 8-bit, non-interlaced RGB/RGBA PNGs Playwright writes.
import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { inflateSync } from "node:zlib";

function decode(buf: Buffer) {
  let p = 8;
  let w = 0, h = 0, ch = 4;
  const idat: Buffer[] = [];
  while (p < buf.length) {
    const len = buf.readUInt32BE(p);
    const type = buf.toString("ascii", p + 4, p + 8);
    const data = buf.subarray(p + 8, p + 8 + len);
    if (type === "IHDR") {
      w = data.readUInt32BE(0);
      h = data.readUInt32BE(4);
      if (data[8] !== 8 || data[12] !== 0) throw new Error("only 8-bit non-interlaced PNGs");
      ch = data[9] === 6 ? 4 : data[9] === 2 ? 3 : 0;
      if (!ch) throw new Error("only RGB/RGBA PNGs");
    } else if (type === "IDAT") idat.push(data);
    p += 12 + len;
  }
  const raw = inflateSync(Buffer.concat(idat));
  const stride = w * ch;
  const px = new Uint8Array(h * stride);
  for (let y = 0; y < h; y++) {
    const f = raw[y * (stride + 1)];
    const src = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let x = 0; x < stride; x++) {
      const a = x >= ch ? px[y * stride + x - ch] : 0;
      const b = y ? px[(y - 1) * stride + x] : 0;
      const c = x >= ch && y ? px[(y - 1) * stride + x - ch] : 0;
      let v = src[x];
      if (f === 1) v += a;
      else if (f === 2) v += b;
      else if (f === 3) v += (a + b) >> 1;
      else if (f === 4) {
        const pp = a + b - c, pa = Math.abs(pp - a), pb = Math.abs(pp - b), pc = Math.abs(pp - c);
        v += pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
      }
      px[y * stride + x] = v & 255;
    }
  }
  return { w, h, ch, px };
}

const [a, b] = process.argv.slice(2);
if (!a || !b) {
  console.error("usage: bun tools/shotdiff.ts <dirA> <dirB>");
  process.exit(2);
}
for (const f of readdirSync(a).filter((x) => x.endsWith(".png")).sort()) {
  let B;
  try {
    B = decode(readFileSync(join(b, f)));
  } catch {
    console.log(`${f}: missing in ${b}`);
    continue;
  }
  const A = decode(readFileSync(join(a, f)));
  if (A.w !== B.w || A.h !== B.h) {
    console.log(`${f}: size ${A.w}x${A.h} vs ${B.w}x${B.h}`);
    continue;
  }
  let n = 0, x0 = A.w, y0 = A.h, x1 = -1, y1 = -1;
  for (let y = 0; y < A.h; y++)
    for (let x = 0; x < A.w; x++) {
      const ia = (y * A.w + x) * A.ch, ib = (y * B.w + x) * B.ch;
      if (A.px[ia] !== B.px[ib] || A.px[ia + 1] !== B.px[ib + 1] || A.px[ia + 2] !== B.px[ib + 2]) {
        n++;
        if (x < x0) x0 = x;
        if (y < y0) y0 = y;
        if (x > x1) x1 = x;
        if (y > y1) y1 = y;
      }
    }
  console.log(n ? `${f}: ${n} px differ in x ${x0}-${x1}, y ${y0}-${y1}` : `${f}: identical`);
}

// `--crop name.png x y w h out.png`: side-by-side crop (A left, B right, 4x zoom) for eyeballing.
import { deflateSync } from "node:zlib";
import { writeFileSync } from "node:fs";
function crc32(buf: Uint8Array) {
  let c, crc = 0xffffffff;
  for (let n = 0; n < buf.length; n++) {
    c = (crc ^ buf[n]) & 0xff;
    for (let k = 0; k < 8; k++) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    crc = (crc >>> 8) ^ c;
  }
  return (crc ^ 0xffffffff) >>> 0;
}
function chunk(type: string, data: Uint8Array) {
  const out = Buffer.alloc(12 + data.length);
  out.writeUInt32BE(data.length, 0);
  out.write(type, 4, "ascii");
  Buffer.from(data).copy(out, 8);
  out.writeUInt32BE(crc32(out.subarray(4, 8 + data.length)), 8 + data.length);
  return out;
}
export function encode(w: number, h: number, rgb: Uint8Array) {
  const raw = Buffer.alloc(h * (w * 3 + 1));
  for (let y = 0; y < h; y++) Buffer.from(rgb.subarray(y * w * 3, (y + 1) * w * 3)).copy(raw, y * (w * 3 + 1) + 1);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(w, 0);
  ihdr.writeUInt32BE(h, 4);
  ihdr[8] = 8;
  ihdr[9] = 2;
  return Buffer.concat([Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]), chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw)), chunk("IEND", new Uint8Array())]);
}
const ci = process.argv.indexOf("--crop");
if (ci > 0) {
  const [name, xs, ys, ws, hs, out] = process.argv.slice(ci + 1);
  const [x, y, w, h, Z] = [+xs, +ys, +ws, +hs, 4];
  const imgs = [decode(readFileSync(join(a, name))), decode(readFileSync(join(b, name)))];
  const W = (w * 2 + 2) * Z, H = h * Z;
  const rgb = new Uint8Array(W * H * 3).fill(255);
  imgs.forEach((im, k) => {
    for (let yy = 0; yy < h * Z; yy++)
      for (let xx = 0; xx < w * Z; xx++) {
        const sx = x + Math.floor(xx / Z), sy = y + Math.floor(yy / Z);
        const si = (sy * im.w + sx) * im.ch, di = (yy * W + xx + k * (w + 2) * Z) * 3;
        rgb[di] = im.px[si];
        rgb[di + 1] = im.px[si + 1];
        rgb[di + 2] = im.px[si + 2];
      }
  });
  writeFileSync(out, encode(W, H, rgb));
  console.log("wrote", out);
}

// `--bands name.png`: list horizontal bands of differing rows with their x extent and pixel count.
const bi = process.argv.indexOf("--bands");
if (bi > 0) {
  const name = process.argv[bi + 1];
  const A = decode(readFileSync(join(a, name))), B = decode(readFileSync(join(b, name)));
  let band: { y0: number; y1: number; x0: number; x1: number; n: number } | null = null;
  const flush = () => band && console.log(`  y ${band.y0}-${band.y1}  x ${band.x0}-${band.x1}  ${band.n} px`);
  for (let y = 0; y < A.h; y++) {
    let n = 0, x0 = A.w, x1 = -1;
    for (let x = 0; x < A.w; x++) {
      const ia = (y * A.w + x) * A.ch, ib = (y * B.w + x) * B.ch;
      if (A.px[ia] !== B.px[ib] || A.px[ia + 1] !== B.px[ib + 1] || A.px[ia + 2] !== B.px[ib + 2]) {
        n++;
        x0 = Math.min(x0, x);
        x1 = Math.max(x1, x);
      }
    }
    if (n && band && y - band.y1 <= 2) {
      band.y1 = y;
      band.x0 = Math.min(band.x0, x0);
      band.x1 = Math.max(band.x1, x1);
      band.n += n;
    } else if (n) {
      flush();
      band = { y0: y, y1: y, x0, x1, n };
    }
  }
  flush();
}
