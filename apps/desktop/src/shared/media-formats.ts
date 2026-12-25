// The audio and video files a prompt can carry: the table of native/core/crates/mixdog-protocol/src/media.rs, which decides
// what the core takes (media-formats.test.mjs compares the two).
export type MediaKind = 'audio' | 'video';

export interface MediaFormat {
  /** The canonical MIME type a `file` part carries. */
  mime: string;
  kind: MediaKind;
  extensions: readonly string[];
  /** Other MIME types the same format arrives under. */
  aliases: readonly string[];
}

const format = (mime: string, extensions: string, aliases = ''): MediaFormat => ({
  mime,
  kind: mime.startsWith('audio/') ? 'audio' : 'video',
  extensions: extensions.split(' ').filter(Boolean),
  aliases: aliases.split(' ').filter(Boolean),
});

export const MEDIA_FORMATS: readonly MediaFormat[] = [
  format('audio/wav', 'wav wave', 'audio/x-wav audio/wave audio/vnd.wave audio/x-pn-wav'),
  format('audio/mpeg', 'mp3', 'audio/mp3 audio/x-mp3 audio/mpeg3 audio/x-mpeg audio/x-mpeg-3 audio/mpga'),
  format('audio/mp4', 'm4a m4b', 'audio/m4a audio/x-m4a audio/x-m4b audio/mp4a-latm'),
  format('audio/aac', 'aac adts', 'audio/x-aac audio/aacp audio/x-hx-aac-adts'),
  format(
    'audio/ogg',
    'ogg oga opus spx',
    'application/ogg audio/opus audio/vorbis audio/x-ogg audio/x-vorbis+ogg audio/x-opus+ogg'
  ),
  format('audio/flac', 'flac', 'audio/x-flac'),
  format('audio/aiff', 'aiff aif aifc', 'audio/x-aiff audio/aif'),
  format('audio/webm', 'weba'),
  format('audio/3gpp', '', 'audio/3gp audio/3gpp2'),
  format('video/mp4', 'mp4 m4v', 'video/x-m4v application/mp4'),
  format('video/quicktime', 'mov qt', 'video/mov video/x-quicktime'),
  format('video/webm', 'webm'),
  format('video/x-matroska', 'mkv', 'video/matroska video/mkv application/x-matroska'),
  format('video/x-msvideo', 'avi', 'video/avi video/msvideo video/vnd.avi'),
  format('video/mpeg', 'mpeg mpg', 'video/mpg video/x-mpeg video/mpegps'),
  format('video/3gpp', '3gp 3gpp 3g2', 'video/3gp video/3gpp2'),
  format('video/x-flv', 'flv', 'video/flv'),
  format('video/x-ms-wmv', 'wmv', 'video/wmv'),
  format('video/ogg', 'ogv'),
];

/** A MIME type in lower case, without its parameters (`audio/webm;codecs=opus`). */
export const baseMimeType = (mimeType: string): string =>
  String(mimeType || '')
    .split(';', 1)[0]
    .trim()
    .toLowerCase();

/** The format of a MIME type, canonical or an alias, in any case and with any parameters. */
export function mediaFormat(mimeType: string): MediaFormat | undefined {
  const base = baseMimeType(mimeType);
  return MEDIA_FORMATS.find((entry) => entry.mime === base || entry.aliases.includes(base));
}

/** The MIME type of every extension of the table. */
export const MEDIA_MIME_BY_EXTENSION: Readonly<Record<string, string>> = Object.fromEntries(
  MEDIA_FORMATS.flatMap(({ mime, extensions }) => extensions.map((extension) => [extension, mime]))
);

/** The format a file name's extension names. */
export function mediaFormatOfName(name: string): MediaFormat | undefined {
  const extension = /\.([^./\\]+)$/.exec(String(name || '').trim())?.[1].toLowerCase();
  return extension ? MEDIA_FORMATS.find((entry) => entry.extensions.includes(extension)) : undefined;
}

/** The format a file says it is: its name before its declared type, except that `.webm` and `.3gp` are written for sound
 *  alone too, so a declared audio type is heard before them. */
export function claimedMediaFormat(name: string, mimeType: string): MediaFormat | undefined {
  const byName = mediaFormatOfName(name);
  const declared = mediaFormat(mimeType);
  if (declared?.kind === 'audio' && (byName?.mime === 'video/webm' || byName?.mime === 'video/3gpp')) return declared;
  return byName ?? declared;
}

const ascii = (bytes: Uint8Array, at: number, length: number) =>
  String.fromCharCode(...bytes.subarray(at, at + length));

type Span = [start: number, end: number];

/** The bodies of the `type` boxes standing between `at` and `end` of an MP4 or QuickTime file. */
function isoBoxes(bytes: Uint8Array, [at, end]: Span, type: string): Span[] {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const found: Span[] = [];
  let start = at;
  while (start + 8 <= end) {
    let size = view.getUint32(start);
    let header = 8;
    if (size === 0) size = end - start;
    else if (size === 1 && start + 16 <= end) {
      size = Number(view.getBigUint64(start + 8));
      header = 16;
    }
    if (size < header) break;
    if (ascii(bytes, start + 4, 4) === type) found.push([start + header, Math.min(end, start + size)]);
    start += size;
  }
  return found;
}

/** The first letters of an MP4 or QuickTime file's track handlers: `vide` or `soun`. */
function isoTracks(bytes: Uint8Array): string[] {
  return ['moov', 'trak', 'mdia', 'hdlr']
    .reduce<Span[]>((spans, type) => spans.flatMap((span) => isoBoxes(bytes, span, type)), [[0, bytes.length]])
    .map(([start]) => ascii(bytes, start + 8, 1));
}

/** The first letters of a WebM file's codec names (`V_VP9`, `A_OPUS`): in its first 64 KB, element 0x86, one length byte,
 *  then the name. */
function webmTracks(bytes: Uint8Array): string[] {
  const tracks: string[] = [];
  const end = Math.min(bytes.length, 64 * 1024) - 3;
  for (let at = 0; at < end; at += 1) {
    if (bytes[at] === 0x86 && bytes[at + 1] > 0x80 && bytes[at + 3] === 0x5f) tracks.push(ascii(bytes, at + 2, 1));
  }
  return tracks;
}

const SOUND_ALONE: Readonly<Record<string, string>> = {
  'video/webm': 'audio/webm',
  'video/mp4': 'audio/mp4',
  'video/quicktime': 'audio/mp4',
  'video/3gpp': 'audio/3gpp',
};

/** The canonical MIME type of a file that says it is `claimed`: where audio and video share a container its tracks tell, so
 *  a sound-only `.webm`, `.mp4`, `.mov` or `.3gp` goes as audio. */
export function mediaMimeType(claimed: MediaFormat, bytes: Uint8Array): string {
  const sound = SOUND_ALONE[claimed.mime];
  if (!sound) return claimed.mime;
  const tracks = (claimed.mime === 'video/webm' ? webmTracks(bytes) : isoTracks(bytes)).map((track) =>
    track.toLowerCase()
  );
  return !tracks.includes('v') && tracks.some((track) => track === 'a' || track === 's') ? sound : claimed.mime;
}
