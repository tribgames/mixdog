// Right-click menu model shared by the sent-message chips and the composer's
// pending chips. An item is present only when the chip's data and the matching
// action both exist.
import { attachmentFileExtension, viewedAttachmentExtension } from '../shared/attachment-file-type';
import { editorFileOpener, filePreviewTypeForPath, offersDefaultApp } from '../shared/file-preview';
import { isLocalWebPage } from '../shared/local-files';
import { mediaFormat, mediaFormatOfName } from '../shared/media-formats';
import { PDF_MIME_TYPE } from '../shared/prompt-limits';
import type { ScmContextMenuItem } from './ScmContextMenu';
import type { ComposerAttachment } from './composer-support';
import { t } from './i18n';
import { registerIdleReclaim } from './idle-reclaim';
import { openingItems } from './link-open-app-menu';
import { RendererLruCache } from './renderer-lru-cache';

/** An attachment kept on the PC by the content hash a message records. */
export interface StoredAttachment {
  sessionId: string;
  id: string;
}

export type AttachmentMenuSource = AttachmentMenuBase & { stored?: StoredAttachment };

type AttachmentMenuBase =
  /** Image with bytes. */
  | { kind: 'image'; name: string; dataUrl?: string; viewOnly?: boolean }
  /** Image known by name only. */
  | { kind: 'image-marker'; name: string }
  | { kind: 'pasted-text'; name: string; text?: string }
  | { kind: 'text-file'; name: string; text?: string }
  /** `mimeType`: the type it was stored under, for one without `dataUrl`. */
  | { kind: 'pdf' | 'office' | 'media'; name: string; dataUrl?: string; mimeType?: string };

/** The side effects a menu item can trigger; a missing one omits its item. */
export interface AttachmentMenuActions {
  /** A stored attachment, previewable: opens the host's file in the side panel. `text`: it is a text, whatever type its
   *  file had. */
  openStored?(stored: StoredAttachment, name: string, text: boolean): Promise<void>;
  /** A stored attachment in the OS app (desktop only). `pressed`: see `openFile`. */
  openStoredDefault?(stored: StoredAttachment, name: string, text: boolean, pressed?: boolean): Promise<void>;
  /** A stored attachment saved from the host's file (save dialog / device save). */
  saveStored?(stored: StoredAttachment, name: string): Promise<unknown>;
  /** In-app: stage the bytes and open them in Mixdog's editor pane. */
  openInApp?(dataUrl: string, name: string): Promise<void>;
  /** In-app image viewer, for an image when there is no editor pane to open into. */
  openLightbox?(dataUrl: string, name: string): Promise<void>;
  /** The OS app (desktop only). `pressed`: the chip was pressed, not this entry chosen, so a type that can carry a
   *  script or a macro asks first, as a pressed link does. */
  openFile?(dataUrl: string, name: string, pressed?: boolean): Promise<void>;
  /** The chip is in a dialog, which covers the editor panes: only `openFile` shows what the app would preview there. */
  opensOutside?: boolean;
  /** Save puts the bytes on this device (native save / share sheet) and is
   *  labelled Download / Share. */
  deviceSave?: boolean;
  saveAs?(source: string, suggestedName: string): Promise<unknown>;
  copyImage?(dataUrl: string): Promise<void>;
  copyText?(text: string): Promise<void>;
  reportError?(error: unknown): void;
}

/** Menu source of a pending composer or automation attachment. */
export function composerAttachmentSource(
  attachment: Pick<ComposerAttachment, 'kind' | 'name' | 'data' | 'mimeType' | 'source'>
): AttachmentMenuSource {
  const { kind, name, data, mimeType } = attachment;
  if (kind === 'image') return { kind, name, dataUrl: `data:${mimeType};base64,${data}` };
  if (kind === 'text') {
    return attachment.source === 'paste'
      ? { kind: 'pasted-text', name, text: data }
      : { kind: 'text-file', name, text: data };
  }
  return { kind, name, dataUrl: `data:${mimeType};base64,${data}` };
}

const isText = ({ kind }: AttachmentMenuSource) => kind === 'pasted-text' || kind === 'text-file';

/** The MIME type an attachment's bytes are opened under. A text is plain text, whatever type its file had. */
function attachmentType(source: AttachmentMenuSource): string {
  if (source.kind === 'pasted-text' || source.kind === 'text-file') return 'text/plain';
  const held = source.kind === 'image-marker' ? undefined : /^data:([^;,]+)/i.exec(source.dataUrl ?? '')?.[1];
  if (held) return held;
  if (source.kind === 'pdf') return PDF_MIME_TYPE;
  return source.kind === 'office' || source.kind === 'media' ? (source.mimeType ?? '') : 'image/png';
}

/** Whether the app itself shows the attachment. A sound or video it cannot play is nothing its text editor opens
 *  either, and neither is a file it only knows as bytes. */
function opensInApp(source: AttachmentMenuSource): boolean {
  const { kind, name } = source;
  if (kind === 'media') return filePreviewTypeForPath(name) !== null;
  if (kind !== 'pdf' && kind !== 'office') return true;
  return editorFileOpener(name) === 'editor' && viewedAttachmentExtension(name, attachmentType(source)) !== '';
}

function textDataUrl(text: string, mimeType = 'text/plain'): string {
  const bytes = new TextEncoder().encode(text);
  let binary = '';
  for (let index = 0; index < bytes.length; index += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(index, index + 0x8000));
  }
  return `data:${mimeType};charset=utf-8;base64,${btoa(binary)}`;
}

/** What opens an attachment: Mixdog, the default app, or either; what neither opens is saved. */
export interface AttachmentOpenings {
  inside?(): Promise<void>;
  defaultApp?(pressed?: boolean): Promise<unknown>;
  save?(): Promise<unknown>;
  /** A press goes where the user chose for every link and file. */
  either: boolean;
}

/** The bytes this window holds of an attachment, as a named file. */
function heldFile(source: AttachmentMenuSource): { url(): string; name: string } | null {
  if (source.kind === 'image-marker') return null;
  if (source.kind === 'pasted-text' || source.kind === 'text-file') {
    const { kind, name, text } = source;
    if (text === undefined) return null;
    return { url: () => textDataUrl(text), name: kind === 'pasted-text' ? 'pasted-text.txt' : name };
  }
  const { name, dataUrl } = source;
  return dataUrl ? { url: () => dataUrl, name } : null;
}

export function attachmentOpenings(source: AttachmentMenuSource, actions: AttachmentMenuActions): AttachmentOpenings {
  const { name, stored } = source;
  const text = isText(source);
  const handedOver = attachmentFileExtension(name, attachmentType(source)) !== '';
  let inside: AttachmentOpenings['inside'];
  let defaultApp: AttachmentOpenings['defaultApp'];
  let save: AttachmentOpenings['save'];
  // The attachment lives on the PC by id: every device opens and saves that
  // same file, ahead of any bytes this window happens to hold.
  const held = stored ? null : heldFile(source);
  if (stored) {
    if (opensInApp(source)) inside = actions.openStored && (() => actions.openStored!(stored, name, text));
    if (handedOver)
      defaultApp = actions.openStoredDefault && ((pressed) => actions.openStoredDefault!(stored, name, text, pressed));
    save = actions.saveStored && (() => actions.saveStored!(stored, name));
  } else if (held) {
    const show =
      source.kind === 'image'
        ? (actions.openInApp ?? actions.openLightbox)
        : opensInApp(source) && !actions.opensOutside
          ? actions.openInApp
          : undefined;
    inside = show && (() => show(held.url(), held.name));
    // A picture that is only a reduced stand-in for the original is for viewing here.
    if (source.kind !== 'image' || !source.viewOnly) {
      if (handedOver) defaultApp = actions.openFile && ((pressed) => actions.openFile!(held.url(), held.name, pressed));
      save = actions.saveAs && (() => actions.saveAs!(held.url(), held.name));
    }
  }
  // Code, scripts and documents with macros always open in Mixdog, and so does a web page: another app gets its source as
  // plain text.
  const follows =
    (source.kind !== 'text-file' && source.kind !== 'office') || (offersDefaultApp(name) && !isLocalWebPage(name));
  // A paired device's default app gets the file by download; what only it could open has the save item alone.
  if (actions.deviceSave) defaultApp = inside && follows ? save : undefined;
  return { inside, defaultApp, save, either: Boolean(inside && defaultApp && follows) };
}

export function attachmentMenuItems(
  source: AttachmentMenuSource,
  actions: AttachmentMenuActions,
  /** False where pressing the chip is not `attachmentOpenings`' to decide: no opening is marked. */
  pressOpens = true
): ScmContextMenuItem[] {
  const fail = (error: unknown) => actions.reportError?.(error);
  const { name, stored } = source;
  const { inside, defaultApp, either } = attachmentOpenings(source, actions);
  const items = openingItems(
    {
      inside: inside && (() => void inside().catch(fail)),
      defaultApp: defaultApp && (() => void defaultApp().catch(fail)),
      either,
    },
    pressOpens ? undefined : null
  );
  const add = (
    id: string,
    label: string,
    run: (() => Promise<unknown>) | null | undefined,
    report: (e: unknown) => void
  ) => {
    if (run && !items.some((item) => item.id === id)) {
      items.push({ id, label, onSelect: () => void run().catch(report) });
    }
  };
  const saveLabel = (label: string) => (actions.deviceSave ? t('Download / Share') : label);
  if (stored) {
    const label = source.kind === 'image' || source.kind === 'image-marker' ? t('Save image as…') : t('Save file as…');
    add('save', saveLabel(label), actions.saveStored && (() => actions.saveStored!(stored, name)), fail);
  }
  switch (source.kind) {
    case 'image': {
      const url = source.dataUrl;
      if (!url) break;
      // Copying or saving a stand-in would hand it out as the image.
      if (source.viewOnly) break;
      add('copy-image', t('Copy image'), actions.copyImage && (() => actions.copyImage!(url)), fail);
      add('save', saveLabel(t('Save image as…')), actions.saveAs && (() => actions.saveAs!(url, name)), fail);
      break;
    }
    case 'image-marker':
      add('copy-name', t('Copy name'), actions.copyText && (() => actions.copyText!(name)), fail);
      break;
    case 'pasted-text': {
      const text = source.text;
      if (text === undefined) break;
      add('copy-text', t('Copy text'), actions.copyText && (() => actions.copyText!(text)), fail);
      add(
        'save',
        saveLabel(t('Save text as…')),
        actions.saveAs && (() => actions.saveAs!(textDataUrl(text), 'pasted-text.txt')),
        fail
      );
      break;
    }
    case 'text-file': {
      const text = source.text;
      if (text === undefined) break;
      add('copy-contents', t('Copy contents'), actions.copyText && (() => actions.copyText!(text)), fail);
      add(
        'save',
        saveLabel(t('Save file as…')),
        actions.saveAs && (() => actions.saveAs!(textDataUrl(text), name)),
        fail
      );
      break;
    }
    case 'pdf':
    case 'office':
    case 'media': {
      const url = source.dataUrl;
      if (!url) break;
      add('save', saveLabel(t('Save file as…')), actions.saveAs && (() => actions.saveAs!(url, name)), fail);
      break;
    }
  }
  return items;
}

/** `[PDF #n: name]` / `[File #n: name]` tokens of a sent message. */
export interface FileMarkerChip {
  token: string;
  tokenKind: 'PDF' | 'File';
  name: string;
}

export function extractFileMarkers(text: string): { text: string; chips: FileMarkerChip[] } {
  const chips: FileMarkerChip[] = [];
  const source = String(text || '');
  const stripped = source.replace(/ ?(\[(PDF|File) #\d+: ([^\]\r\n]+)\]) ?/g, (_match, token, tokenKind, name) => {
    chips.push({ token, tokenKind, name });
    return ' ';
  });
  if (chips.length === 0) return { text: source, chips };
  const cleaned = stripped
    .split(/\r?\n/)
    .map((line) => line.replace(/ {2,}/g, ' ').trim())
    .join('\n')
    .replace(/\n{3,}/g, '\n\n')
    .trim();
  return { text: cleaned, chips };
}

const OFFICE_EXTENSION = /\.(docx?|xlsx?|xlsm|pptx?|hwpx?)$/i;

type FileChipKind = 'text-file' | 'pdf' | 'office' | 'media';

/** What the host stored of a sent file. */
type StoredFileRecord = { kind: string; mimeType: string };

/** Kind of a file by the type it was stored under. */
function storedFileKind({ kind, mimeType }: StoredFileRecord): FileChipKind {
  if (kind === 'text') return 'text-file';
  if (mimeType === 'application/pdf') return 'pdf';
  return mediaFormat(mimeType) ? 'media' : 'office';
}

/** Menu source of a stored file that this window holds no bytes of. */
export function storedFileSource(
  name: string,
  record: StoredFileRecord
): Extract<AttachmentMenuBase, { kind: FileChipKind }> {
  const kind = storedFileKind(record);
  return kind === 'text-file' ? { kind, name } : { kind, name, mimeType: record.mimeType };
}

/** Kind of a file chip by its name: the sent message kept neither data nor a record for it. */
export function fileChipKind(chip: FileMarkerChip): FileChipKind {
  if (chip.tokenKind === 'PDF' || /\.pdf$/i.test(chip.name)) return 'pdf';
  if (mediaFormatOfName(chip.name)) return 'media';
  return OFFICE_EXTENSION.test(chip.name) ? 'office' : 'text-file';
}

export interface SentAttachmentData {
  kind: 'text' | 'pdf' | 'office' | 'media';
  name: string;
  mimeType: string;
  /** Raw text for `text`, base64 for the others. */
  data: string;
  /** True for a folded paste; false for an attached text file. */
  paste: boolean;
}

const SENT_ATTACHMENT_LIMIT = 64;
const sentAttachments = new RendererLruCache<string, SentAttachmentData>({
  name: 'sent-attachments',
  maxEntries: SENT_ATTACHMENT_LIMIT,
  maxChars: Number.POSITIVE_INFINITY,
  measure: (entry, key) => entry.data.length + entry.name.length + entry.mimeType.length + key.length,
});
registerIdleReclaim(() => sentAttachments.clear());

function sentKey(submissionId: string | number | undefined, token: string): string | null {
  const id = submissionId === undefined || submissionId === null ? '' : String(submissionId);
  return id ? `${id}\0${token}` : null;
}

/** The non-image attachments of a submission as registry entries. */
export function sentAttachmentData(attachments: ComposerAttachment[]): Array<SentAttachmentData & { token: string }> {
  return attachments.flatMap((attachment) =>
    attachment.kind === 'image' || !attachment.token
      ? []
      : [
          {
            token: attachment.token,
            kind: attachment.kind,
            name: attachment.name,
            mimeType: attachment.mimeType,
            data: attachment.data,
            paste: attachment.source === 'paste',
          },
        ]
  );
}

/** Keeps what a submission's file chips show and open; call it before the submission's message can be drawn. */
export function registerSentAttachments(
  submissionId: string,
  attachments: Array<SentAttachmentData & { token: string }>
) {
  for (const { token, ...data } of attachments) {
    const key = sentKey(submissionId, token);
    if (!key || !token) continue;
    sentAttachments.set(key, data);
  }
}

/** The identity a sent chip's stored data goes by (its message and token), or
 *  '' when the chip has no message identity. */
export function sentAttachmentIdentity(submissionId: string | number | undefined, token: string): string {
  return sentKey(submissionId, token) ?? '';
}

function sentAttachmentFor(submissionId: string | number | undefined, token: string): SentAttachmentData | undefined {
  const key = sentKey(submissionId, token);
  return key ? sentAttachments.get(key) : undefined;
}

/** The MIME type a sent file chip was attached under, '' when neither its data nor its record is held. */
export function sentFileMimeType(
  chip: FileMarkerChip,
  submissionId: string | number | undefined,
  record?: StoredFileRecord
): string {
  return sentAttachmentFor(submissionId, chip.token)?.mimeType ?? record?.mimeType ?? '';
}

/** Menu source of a sent file chip, wired to its message's stored data when present, else of the kind its stored
 *  `record` says. */
export function sentFileSource(
  chip: FileMarkerChip,
  submissionId: string | number | undefined,
  record?: StoredFileRecord
): Extract<AttachmentMenuBase, { kind: FileChipKind }> {
  const stored = sentAttachmentFor(submissionId, chip.token);
  if (stored?.kind === 'text') return { kind: 'text-file', name: chip.name, text: stored.data };
  if (stored) return { kind: stored.kind, name: chip.name, dataUrl: `data:${stored.mimeType};base64,${stored.data}` };
  if (!record) return { kind: fileChipKind(chip), name: chip.name };
  return storedFileSource(chip.name, record);
}

/** Menu source of a sent folded-paste chip. */
export function sentPastedTextSource(
  token: string,
  name: string,
  submissionId: string | number | undefined
): AttachmentMenuSource {
  const stored = sentAttachmentFor(submissionId, token);
  return { kind: 'pasted-text', name, ...(stored ? { text: stored.data } : {}) };
}
