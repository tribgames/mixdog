import { createHash } from 'node:crypto';
import { deflateSync } from 'node:zlib';
import { existsSync } from 'node:fs';
import { mkdir, readFile, writeFile } from 'node:fs/promises';
import { fileURLToPath } from 'node:url';

const cliArgs = new Set(process.argv.slice(2));
const winOnly = cliArgs.has('--win-only');
const force = cliArgs.has('--force');

const iconSizes = [16, 24, 32, 48, 64, 128, 256];
const supersample = 4;
// 23-B OS mark: near-black tile, three titanium arcs, and a silver star core, on a 256 grid.
const tile = [7, 8, 11];
const ringRadius = 68;
const ringHalfWidth = 14;
// Degrees a round line end reaches past the end of its arc.
const capAngle = ((ringHalfWidth / ringRadius) * 180) / Math.PI;
// Below 64 px the hole and dot in the star blur its centre to grey, so it is filled there; up to 32 px it is a dot
// whatever its shape, so a bright one, and the gaps of the ring are wider. `arcEnd`: degrees from an arc's end to the
// middle of the gap beyond it. `star`: reach of its points and of the corners between them.
const drawings = {
  large: { arcEnd: 20, star: [16, 5], hole: true },
  middle: { arcEnd: 20, star: [16, 7], hole: false },
  small: { arcEnd: 11.5 + capAngle, star: [17, 12], hole: false },
};

function drawingFor(size) {
  if (size >= 64) return drawings.large;
  return size > 32 ? drawings.middle : drawings.small;
}

const titanium = [
  [
    [255, 255, 255],
    [203, 213, 225],
    [255, 255, 255],
  ],
  [
    [241, 245, 249],
    [148, 163, 184],
    [241, 245, 249],
  ],
  [
    [226, 232, 240],
    [100, 116, 139],
    [226, 232, 240],
  ],
];

let crcTable;
function crc32(buffer) {
  crcTable ??= Array.from({ length: 256 }, (_, n) => {
    let c = n;
    for (let k = 0; k < 8; k += 1) c = c & 1 ? 0xedb88320 ^ (c >>> 1) : c >>> 1;
    return c >>> 0;
  });
  let crc = 0xffffffff;
  for (const byte of buffer) crc = crcTable[(crc ^ byte) & 0xff] ^ (crc >>> 8);
  return (crc ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const name = Buffer.from(type, 'ascii');
  const result = Buffer.alloc(data.length + 12);
  result.writeUInt32BE(data.length, 0);
  name.copy(result, 4);
  data.copy(result, 8);
  result.writeUInt32BE(crc32(Buffer.concat([name, data])), data.length + 8);
  return result;
}

function encodePng(size, rgba, opaque = false) {
  const channels = opaque ? 3 : 4;
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(size, 0);
  ihdr.writeUInt32BE(size, 4);
  ihdr.set([8, opaque ? 2 : 6, 0, 0, 0], 8);

  const scanlines = Buffer.alloc((size * channels + 1) * size);
  for (let y = 0; y < size; y += 1) {
    const row = y * (size * channels + 1) + 1;
    if (opaque) {
      for (let x = 0; x < size; x += 1) rgba.copy(scanlines, row + x * 3, (y * size + x) * 4, (y * size + x) * 4 + 3);
    } else {
      rgba.copy(scanlines, row, y * size * 4, (y + 1) * size * 4);
    }
  }

  return Buffer.concat([
    Buffer.from('89504e470d0a1a0a', 'hex'),
    chunk('IHDR', ihdr),
    chunk('IDAT', deflateSync(scanlines, { level: 9 })),
    chunk('IEND', Buffer.alloc(0)),
  ]);
}

function insideRoundedSquare(x, y, size) {
  const radius = size * (60 / 256);
  const inset = size / 2 - radius;
  const dx = Math.max(Math.abs(x - size / 2) - inset, 0);
  const dy = Math.max(Math.abs(y - size / 2) - inset, 0);
  return dx * dx + dy * dy <= radius * radius;
}

function rotatePoint(x, y, angle) {
  const cosine = Math.cos(angle);
  const sine = Math.sin(angle);
  return [128 + (x - 128) * cosine + (y - 128) * sine, 128 - (x - 128) * sine + (y - 128) * cosine];
}

function arcSample(x, y, size, rotation, arcEnd) {
  const scale = size / 256;
  const [localX, localY] = rotatePoint(x / scale, y / scale, -rotation);
  const dx = localX - 128;
  const dy = localY - 128;
  const angle = Math.atan2(dy, dx);
  const start = ((arcEnd - 120) * Math.PI) / 180;
  const end = (-arcEnd * Math.PI) / 180;
  const radius = ringRadius;
  const halfWidth = ringHalfWidth;
  const startX = 128 + radius * Math.cos(start);
  const startY = 128 + radius * Math.sin(start);
  const endX = 128 + radius * Math.cos(end);
  const endY = 128 + radius * Math.sin(end);
  const onCurve = angle >= start && angle <= end && Math.abs(Math.hypot(dx, dy) - radius) <= halfWidth;
  const onStartCap = Math.hypot(localX - startX, localY - startY) <= halfWidth;
  const onEndCap = Math.hypot(localX - endX, localY - endY) <= halfWidth;
  if (!onCurve && !onStartCap && !onEndCap) return null;
  return Math.max(0, Math.min(1, (localX + localY - 177) / 91));
}

function gradientColor(colors, position) {
  const segment = position <= 0.5 ? position * 2 : (position - 0.5) * 2;
  const from = position <= 0.5 ? colors[0] : colors[1];
  const to = position <= 0.5 ? colors[1] : colors[2];
  return from.map((channel, index) => Math.round(channel + (to[index] - channel) * segment));
}

function insidePolygon(x, y, points) {
  let inside = false;
  for (let i = 0, j = points.length - 1; i < points.length; j = i, i += 1) {
    const [xi, yi] = points[i];
    const [xj, yj] = points[j];
    if (yi > y !== yj > y && x < ((xj - xi) * (y - yi)) / (yj - yi) + xi) inside = !inside;
  }
  return inside;
}

function starPoints([tip, corner]) {
  return [
    [0, -tip],
    [corner, -corner],
    [tip, 0],
    [corner, corner],
    [0, tip],
    [-corner, corner],
    [-tip, 0],
    [-corner, -corner],
  ].map(([x, y]) => [128 + x, 128 + y]);
}

// shape: 'rounded' (tile), 'circle' / 'full' (the OS masks mobile icons), or
// 'none' (mark only, transparent). markScale scales the mark about the tile centre.
const shapeTests = {
  rounded: insideRoundedSquare,
  circle: (x, y, size) => Math.hypot(x - size / 2, y - size / 2) <= size / 2,
  full: () => true,
  none: () => true,
};

function renderIcon(size, { shape = 'rounded', markScale = 1, drawing = drawingFor(size) } = {}) {
  const highSize = size * supersample;
  const highPixels = new Uint8Array(highSize * highSize * 4);
  const star = starPoints(drawing.star);

  for (let y = 0; y < highSize; y += 1) {
    for (let x = 0; x < highSize; x += 1) {
      const tileX = (x + 0.5) / supersample;
      const tileY = (y + 0.5) / supersample;
      const iconX = size / 2 + (tileX - size / 2) / markScale;
      const iconY = size / 2 + (tileY - size / 2) / markScale;
      const offset = (y * highSize + x) * 4;

      if (shapeTests[shape](tileX, tileY, size)) {
        const scale = size / 256;
        const pointX = iconX / scale;
        const pointY = iconY / scale;
        let color = shape === 'none' ? null : tile;
        for (let arc = 0; arc < 3; arc += 1) {
          const sample = arcSample(iconX, iconY, size, (arc * 120 * Math.PI) / 180, drawing.arcEnd);
          if (sample !== null) color = gradientColor(titanium[arc], sample);
        }
        if (insidePolygon(pointX, pointY, star)) color = [241, 245, 249];
        if (drawing.hole) {
          if (Math.hypot(pointX - 128, pointY - 128) <= 3.5) color = tile;
          if (Math.hypot(pointX - 128, pointY - 128) <= 1.5) color = [255, 255, 255];
        }
        if (color) highPixels.set([...color, 255], offset);
      }
    }
  }

  const rgba = Buffer.alloc(size * size * 4);
  const samples = supersample * supersample;
  for (let y = 0; y < size; y += 1) {
    for (let x = 0; x < size; x += 1) {
      let red = 0;
      let green = 0;
      let blue = 0;
      let alpha = 0;
      for (let sampleY = 0; sampleY < supersample; sampleY += 1) {
        for (let sampleX = 0; sampleX < supersample; sampleX += 1) {
          const highOffset = ((y * supersample + sampleY) * highSize + x * supersample + sampleX) * 4;
          red += highPixels[highOffset];
          green += highPixels[highOffset + 1];
          blue += highPixels[highOffset + 2];
          alpha += highPixels[highOffset + 3];
        }
      }
      const offset = (y * size + x) * 4;
      // Colour is weighted by coverage so antialiased edges carry no dark fringe.
      const covered = alpha / 255 || 1;
      rgba[offset] = Math.round(red / covered);
      rgba[offset + 1] = Math.round(green / covered);
      rgba[offset + 2] = Math.round(blue / covered);
      rgba[offset + 3] = Math.round(alpha / samples);
    }
  }

  return rgba;
}

const sha256 = (value) => createHash('sha256').update(value).digest('hex');
const scriptHash = sha256(await readFile(fileURLToPath(import.meta.url)));
const desktopDir = fileURLToPath(new URL('../', import.meta.url));
const buildDir = fileURLToPath(new URL('../build/', import.meta.url));
const winCachePath = `${desktopDir}.cache/brand-icons-win.json`;
const winIcoPath = `${buildDir}mixdog.ico`;
const winPngPath = `${buildDir}mixdog.png`;

async function canSkipWindowsGeneration() {
  if (!winOnly || force) return false;
  if (!existsSync(winIcoPath) || !existsSync(winPngPath) || !existsSync(winCachePath)) return false;
  try {
    const cached = JSON.parse(await readFile(winCachePath, 'utf8'));
    if (cached.schemaVersion !== 1 || cached.scriptHash !== scriptHash) return false;
    const [icoBytes, pngBytes] = await Promise.all([readFile(winIcoPath), readFile(winPngPath)]);
    return cached.outputs?.['mixdog.ico'] === sha256(icoBytes) && cached.outputs?.['mixdog.png'] === sha256(pngBytes);
  } catch {
    return false;
  }
}

if (await canSkipWindowsGeneration()) {
  console.log('BRAND_ICONS=Mixdog; WIN_ONLY=1; CACHED=1');
  process.exit(0);
}

const pngEntries = iconSizes.map((size) => ({ size, png: encodePng(size, renderIcon(size)) }));
const icoHeaderSize = 6 + pngEntries.length * 16;
const ico = Buffer.alloc(icoHeaderSize);
ico.writeUInt16LE(0, 0);
ico.writeUInt16LE(1, 2);
ico.writeUInt16LE(pngEntries.length, 4);

let offset = icoHeaderSize;
for (const [index, entry] of pngEntries.entries()) {
  const entryOffset = 6 + index * 16;
  ico[entryOffset] = entry.size === 256 ? 0 : entry.size;
  ico[entryOffset + 1] = entry.size === 256 ? 0 : entry.size;
  ico.writeUInt16LE(1, entryOffset + 4);
  ico.writeUInt16LE(32, entryOffset + 6);
  ico.writeUInt32LE(entry.png.length, entryOffset + 8);
  ico.writeUInt32LE(offset, entryOffset + 12);
  offset += entry.png.length;
}

const icoBuffer = Buffer.concat([ico, ...pngEntries.map(({ png }) => png)]);
const png256Buffer = pngEntries.at(-1).png;
await mkdir(buildDir, { recursive: true });
await writeFile(winIcoPath, icoBuffer);
await writeFile(winPngPath, png256Buffer);
try {
  await mkdir(`${desktopDir}.cache`, { recursive: true });
  await writeFile(
    winCachePath,
    `${JSON.stringify(
      {
        schemaVersion: 1,
        scriptHash,
        outputs: {
          'mixdog.ico': sha256(icoBuffer),
          'mixdog.png': sha256(png256Buffer),
        },
      },
      null,
      2
    )}\n`
  );
} catch {}

if (winOnly) {
  console.log(`BRAND_ICONS=Mixdog; ICO_BYTES=${offset}; WIN_ONLY=1`);
  process.exit(0);
}

// macOS lays app icons on a 1024 grid with the tile inset to 824 (Big Sur
// template). A full-bleed tile looks oversized next to every other Dock icon.
function renderMacIcon(size) {
  const body = Math.round((size * 824) / 1024);
  const inset = Math.floor((size - body) / 2);
  const tileRgba = renderIcon(body);
  const rgba = Buffer.alloc(size * size * 4);
  for (let y = 0; y < body; y += 1) {
    tileRgba.copy(rgba, ((y + inset) * size + inset) * 4, y * body * 4, (y + 1) * body * 4);
  }
  return rgba;
}

// ICNS: 'icns' + total length, then one PNG per OSType (@2x types share the
// pixel size of the next 1x type).
const macPngs = new Map([16, 32, 64, 128, 256, 512, 1024].map((size) => [size, encodePng(size, renderMacIcon(size))]));
const icnsEntries = [
  ['icp4', 16],
  ['icp5', 32],
  ['ic11', 32],
  ['ic12', 64],
  ['ic07', 128],
  ['ic13', 256],
  ['ic08', 256],
  ['ic14', 512],
  ['ic09', 512],
  ['ic10', 1024],
].map(([type, size]) => {
  const png = macPngs.get(size);
  const header = Buffer.alloc(8);
  header.write(type, 0, 'ascii');
  header.writeUInt32BE(png.length + 8, 4);
  return Buffer.concat([header, png]);
});
const icnsBody = Buffer.concat(icnsEntries);
const icnsHeader = Buffer.alloc(8);
icnsHeader.write('icns', 0, 'ascii');
icnsHeader.writeUInt32BE(icnsBody.length + 8, 4);

await writeFile(`${buildDir}/icon.icns`, Buffer.concat([icnsHeader, icnsBody]));

// Linux: the hicolor sizes of the packages, and the tray's icon with its @2x form. Electron gives a status area the
// largest form, and that draws it at about 24 px whatever the display's scale, so both carry the small drawing.
await mkdir(`${buildDir}icons`, { recursive: true });
for (const { size, png } of pngEntries) await writeFile(`${buildDir}icons/${size}x${size}.png`, png);
await writeFile(`${buildDir}tray.png`, encodePng(24, renderIcon(24, { drawing: drawings.small })));
await writeFile(`${buildDir}tray@2x.png`, encodePng(48, renderIcon(48, { drawing: drawings.small })));

// Mobile / PWA outputs: same drawing, shape left to the OS where possible.
const mobileRoot = fileURLToPath(new URL('../../mobile/', import.meta.url));
const androidRes = `${mobileRoot}android/app/src/main/res`;
const publicDir = fileURLToPath(new URL('../src/renderer/public/', import.meta.url));
// The launcher shows the middle 72dp of the 108dp layer, so 72/108 makes the
// visible icon the same tile-to-mark proportion as the web/PWA icon.
const adaptiveMarkScale = 72 / 108;
const androidDensities = [
  ['ldpi', 36, 81],
  ['mdpi', 48, 108],
  ['hdpi', 72, 162],
  ['xhdpi', 96, 216],
  ['xxhdpi', 144, 324],
  ['xxxhdpi', 192, 432],
];
// The desktop-only FastDirect snapshot has no apps/mobile; skip mobile outputs there.
const hasMobile = existsSync(mobileRoot);
for (const [density, legacySize, foregroundSize] of hasMobile ? androidDensities : []) {
  const dir = `${androidRes}/mipmap-${density}`;
  await writeFile(`${dir}/ic_launcher.png`, encodePng(legacySize, renderIcon(legacySize)));
  await writeFile(`${dir}/ic_launcher_round.png`, encodePng(legacySize, renderIcon(legacySize, { shape: 'circle' })));
  await writeFile(
    `${dir}/ic_launcher_foreground.png`,
    // The launcher shows this layer at the size of the legacy icon, which decides the drawing.
    encodePng(
      foregroundSize,
      renderIcon(foregroundSize, { shape: 'none', markScale: adaptiveMarkScale, drawing: drawingFor(legacySize) })
    )
  );
}
if (hasMobile) {
  await writeFile(
    `${mobileRoot}ios/App/App/Assets.xcassets/AppIcon.appiconset/AppIcon-512@2x.png`,
    encodePng(1024, renderIcon(1024, { shape: 'full' }), true)
  );
}
await writeFile(`${publicDir}mixdog-192.png`, encodePng(192, renderIcon(192, { shape: 'full' }), true));
await writeFile(`${publicDir}mixdog-512.png`, encodePng(512, renderIcon(512, { shape: 'full' }), true));
console.log(`BRAND_ICONS=Mixdog; ICO_BYTES=${offset}; ICNS_BYTES=${icnsBody.length + 8}`);
