// Right-click menu model shared by the sent-message chips and the composer's
// pending chips. Item selection is pure (`attachmentMenuItems`): an item is
// present only when the chip's data and the matching action both exist.
import { editorFileOpener, filePreviewTypeForPath } from '../shared/file-preview';
import { mediaFormat, mediaFormatOfName } from '../shared/media-formats';
import type { ScmContextMenuItem } from './ScmContextMenu';
import type { ComposerAttachment } from './composer-support';
import { t } from './i18n';
import { registerIdleReclaim } from './idle-reclaim';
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
  | { kind: 'pdf' | 'office' | 'media'; name: string; dataUrl?: string };

/** The side effects a menu item can trigger; a missing one omits its item. */
export interface AttachmentMenuActions {
  /** A stored attachment, previewable: opens the host's file in the side panel. */
  openStored?(stored: StoredAttachment, name: string): Promise<void>;
  /** A stored attachment the app cannot preview: the OS app (desktop only). */
  openStoredDefault?(stored: StoredAttachment, name: string): Promise<void>;
  /** A stored attachment saved from the host's file (save dialog / device save). */
  saveStored?(stored: StoredAttachment, name: string): Promise<unknown>;
  /** In-app: stage the bytes and open them in Mixdog's editor pane. */
  openInApp?(dataUrl: string, name: string): Promise<void>;
  /** In-app image viewer, for an image when there is no editor pane to open into. */
  openLightbox?(dataUrl: string, name: string): Promise<void>;
  /** The OS app: only for a type the app cannot preview (desktop only). */
  openFile?(dataUrl: string, name: string): Promise<void>;
  /** The chip is in a dialog, which covers the editor panes: `openFile` takes the types the app previews too. */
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

/** Whether the app itself shows the attachment. A sound or video it cannot play is nothing its text editor opens
 *  either. */
function opensInApp({ kind, name }: AttachmentMenuSource): boolean {
  if (kind === 'media') return filePreviewTypeForPath(name) !== null;
  return (kind !== 'pdf' && kind !== 'office') || editorFileOpener(name) === 'editor';
}

function textDataUrl(text: string, mimeType = 'text/plain'): string {
  const bytes = new TextEncoder().encode(text);
  let binary = '';
  for (let index = 0; index < bytes.length; index += 0x8000) {
    binary += String.fromCharCode(...bytes.subarray(index, index + 0x8000));
  }
  return `data:${mimeType};charset=utf-8;base64,${btoa(binary)}`;
}

export function attachmentMenuItems(
  source: AttachmentMenuSource,
  actions: AttachmentMenuActions
): ScmContextMenuItem[] {
  const items: ScmContextMenuItem[] = [];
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
  const fail = (error: unknown) => actions.reportError?.(error);
  const { name } = source;
  // Everything the app previews opens inside it; only a type it cannot show
  // goes to the OS (desktop) or is downloaded (paired device, whose save item
  // is the Download / Share one).
  const openIn = (url: string, previewable: boolean, fileName = name) => {
    if (previewable && !actions.opensOutside) {
      add('open', t('Open'), actions.openInApp && (() => actions.openInApp!(url, fileName)), fail);
    } else {
      add(
        'open-default',
        t('Open with default app'),
        actions.openFile && (() => actions.openFile!(url, fileName)),
        fail
      );
    }
  };
  const saveLabel = (label: string) => (actions.deviceSave ? t('Download / Share') : label);
  // The attachment lives on the PC by id: every device opens and saves that
  // same file, ahead of any bytes this window happens to hold.
  const { stored } = source;
  if (stored) {
    if (opensInApp(source)) {
      add('open', t('Open'), actions.openStored && (() => actions.openStored!(stored, name)), fail);
    } else {
      add(
        'open-default',
        t('Open with default app'),
        actions.openStoredDefault && (() => actions.openStoredDefault!(stored, name)),
        fail
      );
    }
    const label = source.kind === 'image' || source.kind === 'image-marker' ? t('Save image as…') : t('Save file as…');
    add('save', saveLabel(label), actions.saveStored && (() => actions.saveStored!(stored, name)), fail);
  }
  switch (source.kind) {
    case 'image': {
      const url = source.dataUrl;
      if (!url) break;
      const show = actions.openInApp ?? actions.openLightbox;
      add('open', t('Open'), show && (() => show(url, name)), fail);
      // A picture that is only a reduced stand-in for the original is for viewing:
      // copying or saving it would hand out the stand-in as the image.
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
      openIn(textDataUrl(text), true, 'pasted-text.txt');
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
      openIn(textDataUrl(text), true);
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
      openIn(url, opensInApp(source));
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
export function storedFileKind({ kind, mimeType }: StoredFileRecord): FileChipKind {
  if (kind === 'text') return 'text-file';
  if (mimeType === 'application/pdf') return 'pdf';
  return mediaFormat(mimeType) ? 'media' : 'office';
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
  return { kind: record ? storedFileKind(record) : fileChipKind(chip), name: chip.name };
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
