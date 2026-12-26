import { documentPreviewFormatForPath } from './file-preview';
import { MEDIA_FORMATS, mediaFormat } from './media-formats';

// What `required_attachment_file` (native/core/crates/mixdog-core-domains/src/domains/desktop_residual_b.rs) writes for another
// app: attachment-file-type.test.mjs compares the two.
export const ATTACHMENT_MIME_EXTENSIONS: Readonly<Record<string, string>> = {
  'application/pdf': 'pdf',
  'application/json': 'json',
  'text/plain': 'txt',
  'text/markdown': 'md',
  'text/csv': 'csv',
  'image/png': 'png',
  'image/jpeg': 'jpg',
  'image/webp': 'webp',
  'image/gif': 'gif',
  'image/bmp': 'bmp',
};

/** The inert document, picture and plain-text types. Anything else (scripts, installers, documents with macros, markup a
 *  browser would run) is never handed to the OS from a file Mixdog just wrote. */
export const OPENABLE_ATTACHMENT_EXTENSIONS: readonly string[] = [
  ...['png', 'jpg', 'jpeg', 'gif', 'webp', 'bmp', 'avif', 'tif', 'tiff', 'heic', 'ico'],
  ...['pdf', 'doc', 'docx', 'dot', 'dotx', 'xls', 'xlsx', 'ppt', 'pptx', 'odt', 'ods', 'odp', 'rtf'],
  ...['txt', 'md', 'csv', 'tsv', 'json', 'log', 'yaml', 'yml', 'toml', 'ini'],
];
const OPENABLE: ReadonlySet<string> = new Set([
  ...OPENABLE_ATTACHMENT_EXTENSIONS,
  ...['hwp', 'hwpx'],
  ...MEDIA_FORMATS.flatMap(({ extensions }) => extensions),
]);

/** The ending a file of this MIME type is given; sound alone in a container of video has that one's. */
function mediaExtension(mimeType: string): string | undefined {
  const format = mediaFormat(mimeType);
  return format?.extensions[0] ?? (format && mediaFormat(format.mime.replace('audio/', 'video/'))?.extensions[0]);
}

/** The ending an attachment is written with for another app: its own, else its type's, else `txt` for a text; '' for one no
 *  other app is handed. */
export function attachmentFileExtension(name: string, mimeType: string): string {
  const mime = mimeType.toLowerCase();
  const named = /\.([a-z0-9]{1,10})$/i.exec(name.trim())?.[1].toLowerCase();
  const typed = Object.hasOwn(ATTACHMENT_MIME_EXTENSIONS, mime)
    ? ATTACHMENT_MIME_EXTENSIONS[mime]
    : mediaExtension(mime);
  const known = [named, typed].find((extension) => extension && OPENABLE.has(extension));
  if (known) return known;
  return mime.startsWith('text/') || /^application\/(?:json|xml|x-yaml)$|\+(?:json|xml)$/.test(mime) ? 'txt' : '';
}

/** The ending an attachment is written with for Mixdog's own view, which runs no macro. */
export function viewedAttachmentExtension(name: string, mimeType: string): string {
  return documentPreviewFormatForPath(name) || attachmentFileExtension(name, mimeType);
}
