const FAVICON_MAX_BYTES = 128 * 1024;
export const FAVICON_TIMEOUT_MS = 5000;
const ICO_HEADER_BYTES = 6;
const ICO_ENTRY_BYTES = 16;
/** The smallest picture that shows sharp at icon size on a 2x screen. */
const ICO_WANTED_PIXELS = 32;
const PNG_MAGIC = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

type FaviconFetch = (url: string, init: RequestInit) => Promise<Response>;

/** scheme+host+port of an http(s) URL; null for anything else. */
function httpOrigin(url: string): string | null {
  try {
    const parsed = new URL(url);
    return parsed.protocol === 'http:' || parsed.protocol === 'https:' ? parsed.origin : null;
  } catch {
    return null;
  }
}

/** Whether a declared icon address may be loaded at all: http(s) only. */
export function isHttpUrl(url: string): boolean {
  return httpOrigin(url) !== null;
}

/** Text that really is SVG markup (not HTML or an error page labelled SVG). */
export function looksLikeSvg(text: string): boolean {
  return /^\s*(?:<\?xml[^>]*>\s*)?(?:<!--[\s\S]*?-->\s*)*(?:<!DOCTYPE svg[^>]*>\s*)?<svg[\s>]/i.test(text);
}

/** Whether `image` is a whole bitmap of the size its ICO entry lists. */
function isIcoBitmap(image: Buffer, width: number, height: number): boolean {
  if (image.length < 40) return false;
  const headerBytes = image.readUInt32LE(0);
  const depth = image.readUInt16LE(14);
  if (headerBytes < 40 || ![1, 4, 8, 16, 24, 32].includes(depth)) return false;
  // The transparency mask is stacked under the colours and counted in the height.
  if (image.readInt32LE(4) !== width || image.readInt32LE(8) !== height * 2) return false;
  const colours = depth <= 8 ? image.readUInt32LE(32) || 2 ** depth : 0;
  return headerBytes + colours * 4 + Math.ceil((width * depth) / 32) * 4 * height <= image.length;
}

/** The picture of an ICO file to show as a site icon: its smallest of 32 px or
 *  more, else its largest. A PNG comes as it is; a bitmap as an ICO of its own,
 *  if that takes at most `maxBytes`. Null when `file` is no ICO or holds none. */
export function siteIconOfIco(file: Buffer, maxBytes: number): { png: boolean; bytes: Buffer } | null {
  if (file.length < ICO_HEADER_BYTES || file.readUInt16LE(0) !== 0 || file.readUInt16LE(2) !== 1) return null;
  const directoryEnd = ICO_HEADER_BYTES + file.readUInt16LE(4) * ICO_ENTRY_BYTES;
  if (directoryEnd > file.length) return null;
  let best: { entry: Buffer; width: number; png: boolean; image: Buffer } | null = null;
  for (let at = ICO_HEADER_BYTES; at < directoryEnd; at += ICO_ENTRY_BYTES) {
    const entry = file.subarray(at, at + ICO_ENTRY_BYTES);
    const width = entry[0] || 256;
    const length = entry.readUInt32LE(8);
    const offset = entry.readUInt32LE(12);
    if (offset < directoryEnd || offset + length > file.length) continue;
    const image = file.subarray(offset, offset + length);
    const png = PNG_MAGIC.equals(image.subarray(0, PNG_MAGIC.length));
    if (!png) {
      if (ICO_HEADER_BYTES + ICO_ENTRY_BYTES + length > maxBytes) continue;
      if (!isIcoBitmap(image, width, entry[1] || 256)) continue;
    }
    // Of one size, the longer has more colours.
    const better =
      !best ||
      (width === best.width
        ? length > best.image.length
        : best.width >= ICO_WANTED_PIXELS
          ? width >= ICO_WANTED_PIXELS && width < best.width
          : width > best.width);
    if (better) best = { entry, width, png, image };
  }
  if (!best) return null;
  if (best.png) return { png: true, bytes: best.image };
  const directory = Buffer.concat([Buffer.from([0, 0, 1, 0, 1, 0]), best.entry]);
  directory.writeUInt32LE(directory.length, ICO_HEADER_BYTES + 12);
  return { png: false, bytes: Buffer.concat([directory, best.image]) };
}

/** The icon the page at `pageUrl` declared at `url`, or null when either is
 *  not http(s), or the body is too large, fails or times out. A redirect is
 *  followed like the page's own: every hop passes the session's request policy,
 *  and none leaves http(s). */
export async function fetchDeclaredFavicon(
  fetch: FaviconFetch,
  url: string,
  pageUrl: string,
  limits: { maxBytes?: number; timeoutMs?: number } = {}
): Promise<Buffer | null> {
  if (!isHttpUrl(pageUrl) || !isHttpUrl(url)) return null;
  const maxBytes = limits.maxBytes ?? FAVICON_MAX_BYTES;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), limits.timeoutMs ?? FAVICON_TIMEOUT_MS);
  try {
    const response = await fetch(url, {
      cache: 'force-cache',
      credentials: 'include',
      redirect: 'follow',
      referrer: pageUrl,
      signal: controller.signal,
    });
    if (!response.ok || !response.body) return null;
    if (Number(response.headers.get('content-length') || 0) > maxBytes) return null;
    const reader = response.body.getReader();
    const chunks: Uint8Array[] = [];
    let total = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      total += value.byteLength;
      if (total > maxBytes) {
        void reader.cancel().catch(() => undefined);
        return null;
      }
      chunks.push(value);
    }
    return total ? Buffer.concat(chunks) : null;
  } catch {
    return null;
  } finally {
    clearTimeout(timer);
    // Every exit releases the request: a rejected response's body is never left open.
    controller.abort();
  }
}
