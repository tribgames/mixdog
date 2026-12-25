import { isLocalWebPage, localFileOpener, requiresFileLaunchConfirmation } from './local-files';
import { fileExtension } from './file-extension';
import { IMAGE_TYPES } from './image-types.generated';
import { MEDIA_FORMATS } from './media-formats';

export type DesktopFilePreviewKind = 'image' | 'pdf' | 'audio' | 'video';

interface DesktopFilePreviewType {
  kind: DesktopFilePreviewKind;
  mime: string;
}

// Which image extensions a browser previews is the generated table's `browserDraws`.
const IMAGE_PREVIEW_TYPES: Readonly<Record<string, DesktopFilePreviewType>> = Object.fromEntries(
  IMAGE_TYPES.filter((type) => type.browserDraws).map((type) => [type.extension, { kind: 'image', mime: type.mime }])
) as Record<string, DesktopFilePreviewType>;

// What the page's player takes of the shared table.
const PLAYED_TYPES: ReadonlySet<string> = new Set([
  'audio/wav',
  'audio/mpeg',
  'audio/mp4',
  'audio/aac',
  'audio/ogg',
  'audio/flac',
  'audio/webm',
  'video/mp4',
  'video/quicktime',
  'video/webm',
  'video/ogg',
]);
const MEDIA_PREVIEW_TYPES: Readonly<Record<string, DesktopFilePreviewType>> = Object.fromEntries(
  MEDIA_FORMATS.filter(({ mime }) => PLAYED_TYPES.has(mime)).flatMap(({ mime, kind, extensions }) =>
    // Speex is Ogg the player has no codec for.
    extensions.filter((extension) => extension !== 'spx').map((extension) => [extension, { kind, mime }])
  )
);

const FILE_PREVIEW_TYPES: Readonly<Record<string, DesktopFilePreviewType>> = Object.freeze({
  ...IMAGE_PREVIEW_TYPES,
  ...MEDIA_PREVIEW_TYPES,
  pdf: { kind: 'pdf', mime: 'application/pdf' },
});

// Documents with no browser-native viewer at all. They reach a preview through
// a LibreOffice conversion in the runtime, which owns the authoritative list
// and refuses anything else; this copy only decides whether the editor offers
// the attempt instead of the binary-file notice.
const DOCUMENT_PREVIEW_FORMATS: ReadonlySet<string> = new Set([
  'docx',
  'doc',
  'docm',
  'dotx',
  'rtf',
  'odt',
  'xlsx',
  'xls',
  'xlsm',
  'ods',
  'pptx',
  'ppt',
  'pptm',
  'odp',
]);

/** The convertible document format for this filename, or '' when none. */
export function documentPreviewFormatForPath(path: string): string {
  const extension = fileExtension(path);
  return DOCUMENT_PREVIEW_FORMATS.has(extension) ? extension : '';
}

/** Browser-native read-only preview support, selected by the final extension. */
export function filePreviewTypeForPath(path: string): DesktopFilePreviewType | null {
  const extension = fileExtension(path);
  return extension && Object.hasOwn(FILE_PREVIEW_TYPES, extension) ? FILE_PREVIEW_TYPES[extension] : null;
}

/** Everything the editor can show (native previews, convertible Office documents,
 *  text) stays inside; the OS allowlist decides the rest.
 *  Scripts, shortcuts, unknown binaries and macro-enabled documents never auto-launch. */
export function editorFileOpener(path: string): 'editor' | 'os' {
  return filePreviewTypeForPath(path) || documentPreviewFormatForPath(path) ? 'editor' : localFileOpener(path);
}

// Text no operating system runs, whatever app the user gave the type to.
const PLAIN_TEXT_EXTENSIONS: ReadonlySet<string> = new Set([
  'txt',
  'log',
  'md',
  'mdx',
  'csv',
  'tsv',
  'json',
  'jsonl',
  'xml',
  'yaml',
  'yml',
  'toml',
]);

/** Documents, media, archives, web pages and plain text: the OS hands them to a viewer, never runs them. */
export function osOnlyShows(path: string): boolean {
  return (
    PLAIN_TEXT_EXTENSIONS.has(fileExtension(path)) ||
    filePreviewTypeForPath(path) !== null ||
    isLocalWebPage(path) ||
    (localFileOpener(path) === 'os' && !requiresFileLaunchConfirmation(path))
  );
}
