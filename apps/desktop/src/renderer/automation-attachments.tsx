import { AlertCircle } from 'lucide-react';
import { useMemo, useRef } from 'react';
import { AttachmentCard, composerCardKind, composerCardMeta } from './attachment-card';
import { openAttachmentSource, useAttachmentContextMenu } from './attachment-context-menu';
import { composerAttachmentSource } from './attachment-menu';
import { useAutomationRoute } from './automation-agent-picker';
import {
  attachmentFromFile,
  fileExtension,
  hasPdfHeader,
  IMAGE_MIME_BY_EXTENSION,
  officeMimeForName,
  SUPPORTED_IMAGE_TYPES,
} from './composer-attachments';
import { useMediaModelRefusal } from './composer-media-model';
import {
  ATTACHMENT_ACCEPT,
  type ComposerAttachment,
  MAX_IMAGE_FILE_BYTES,
  MAX_OFFICE_FILE_BYTES,
  MAX_PDF_FILE_BYTES,
} from './composer-support';
import { showErrorToast } from './desktop-toasts';
import { fileLooksLikeText } from './file-content';
import { claimedMediaFormat, type MediaKind } from '../shared/media-formats';
import { canonicalDocumentMimeType, MAX_PROMPT_FILE_BASE64_TOTAL, PDF_MIME_TYPE } from '../shared/prompt-limits';
import { t } from './i18n';
import { MxIcon } from './MxIcon';
import { record } from './record-utils';
import { bytesFromBase64 } from './remote-file-range';
import { byteSize } from './text-format';

// Shape and limits mirror the core's bots/attachments.rs (mixdog-services).
export type AutomationAttachment = {
  kind: 'image' | 'text' | 'pdf' | 'office' | MediaKind;
  name: string;
  mimeType: string;
  /** Plain text for a text file, base64 for every other kind; or the reference the core answered in place of the file it
   *  stores, which a save sends back as it is. */
  data: string | { $blobRef: string; as: 'base64' | 'text' };
  /** The file's bytes, where `data` is a reference. */
  size?: number;
};

const MAX_AUTOMATION_ATTACHMENTS = 8;
const MAX_TEXT_TOTAL = 200_000;
const attachmentDomKeys = new WeakMap<AutomationAttachment, string>();
let attachmentDomKeySequence = 0;

function attachmentDomKey(attachment: AutomationAttachment): string {
  const existing = attachmentDomKeys.get(attachment);
  if (existing) return existing;
  const key = `automation-attachment-${++attachmentDomKeySequence}`;
  attachmentDomKeys.set(attachment, key);
  return key;
}

const STORED_KINDS: ReadonlySet<string> = new Set<AutomationAttachment['kind']>([
  'image',
  'text',
  'pdf',
  'office',
  'audio',
  'video',
]);

/** The composer's kind of a stored attachment: audio and video are one kind there. */
const composerKind = ({ kind }: AutomationAttachment): ComposerAttachment['kind'] =>
  kind === 'audio' || kind === 'video' ? 'media' : kind;

/** `data` as a save takes it: the file's own, or the reference that stands for it. */
function storedData(value: unknown): AutomationAttachment['data'] {
  if (typeof value === 'string') return value;
  const { $blobRef, as } = record(value);
  return typeof $blobRef === 'string' && (as === 'base64' || as === 'text') ? { $blobRef, as } : '';
}

export function attachmentsFromRecords(value: unknown): AutomationAttachment[] {
  if (!Array.isArray(value)) return [];
  return value.flatMap((entry) => {
    const row = entry && typeof entry === 'object' ? (entry as Record<string, unknown>) : null;
    const kind = String(row?.kind || '');
    const data = storedData(row?.data);
    // Older rows stored Office files as kind 'pdf' with an OOXML MIME type;
    // they keep loading unchanged.
    if (!data || !STORED_KINDS.has(kind)) return [];
    return [
      {
        kind: kind as AutomationAttachment['kind'],
        name: String(row?.name || 'attachment'),
        mimeType: String(row?.mimeType || ''),
        data,
        ...(typeof data === 'string' ? {} : { size: Number(row?.size) || 0 }),
      },
    ];
  });
}

/** The characters of an attachment's `data`. A stored text file counts the least its bytes can be (three to a character):
 *  the core counts it exactly. */
function attachmentLength({ data, size = 0 }: AutomationAttachment): number {
  if (typeof data === 'string') return data.length;
  return Math.ceil(size / 3) * (data.as === 'base64' ? 4 : 1);
}

/** An attachment's own `data`, read from the PC when only its reference is held. */
async function attachmentData({ name, data, size = 0 }: AutomationAttachment): Promise<string> {
  if (typeof data === 'string') return data;
  const base64 = await window.mixdogDesktop?.readStoredFile?.(data.$blobRef.replace(/^sha256:/, ''), size);
  if (typeof base64 !== 'string') {
    throw new Error(t('{{name}} could not be read back. Remove it and attach it again.', { name }));
  }
  return data.as === 'base64' ? base64 : new TextDecoder('utf-8', { ignoreBOM: true }).decode(bytesFromBase64(base64));
}

async function fileBase64(file: File): Promise<string> {
  const url = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result || ''));
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
  return url.slice(url.indexOf(',') + 1);
}

type BinaryCheck = { kind: AutomationAttachment['kind']; mimeType: string } | { error: string };

/** A picked file, its bytes in hand. */
type ReadAttachment = AutomationAttachment & { data: string };

async function readDocumentFile(
  file: File,
  name: string,
  ...type: [imageType: string, isPdf: boolean, officeMime: string]
): Promise<ReadAttachment | { error: string }> {
  const checked = await checkBinaryFile(file, name, ...type);
  return 'error' in checked ? checked : { ...checked, name, data: await fileBase64(file) };
}

async function checkBinaryFile(
  file: File,
  name: string,
  imageType: string,
  isPdf: boolean,
  officeMime: string
): Promise<BinaryCheck> {
  if (imageType.startsWith('image/')) {
    if (!SUPPORTED_IMAGE_TYPES.test(imageType) || file.size > MAX_IMAGE_FILE_BYTES) {
      return { error: t('{{name}}: use PNG, JPEG, GIF, or WebP under 12 MB.', { name }) };
    }
    return { kind: 'image', mimeType: imageType };
  }
  if (isPdf) {
    if (file.size > MAX_PDF_FILE_BYTES) return { error: t('{{name}}: PDFs must be under 20 MB.', { name }) };
    if (!(await hasPdfHeader(file))) return { error: t('{{name}}: this file is not a valid PDF.', { name }) };
    return { kind: 'pdf', mimeType: PDF_MIME_TYPE };
  }
  if (file.size > MAX_OFFICE_FILE_BYTES) return { error: t('{{name}}: Office files must be under 20 MB.', { name }) };
  return { kind: 'office', mimeType: officeMime };
}

/** An audio or video file read as the composer reads it: its type, its limits and its reasons. */
async function readMediaFile(file: File, name: string): Promise<ReadAttachment | { error: string }> {
  try {
    const read = (await attachmentFromFile(file, { id: 0 })) as ComposerAttachment;
    const kind = read.mimeType.startsWith('audio/') ? 'audio' : 'video';
    return { kind, name, mimeType: read.mimeType, data: read.data };
  } catch (reason) {
    return { error: reason instanceof Error ? reason.message : String(reason) };
  }
}

/** Read picked files into attachments, enforcing count/size caps against `existing`. */
export async function readAutomationFiles(
  files: FileList | File[],
  existing: AutomationAttachment[]
): Promise<{
  attachments: AutomationAttachment[];
  error: string;
}> {
  const next = [...existing];
  const lengthOf = (text: boolean) =>
    existing.reduce((sum, item) => sum + ((item.kind === 'text') === text ? attachmentLength(item) : 0), 0);
  let binaryTotal = lengthOf(false);
  let textTotal = lengthOf(true);
  for (const file of Array.from(files)) {
    if (next.length >= MAX_AUTOMATION_ATTACHMENTS) {
      return { attachments: next, error: t('Attach up to {{count}} items.', { count: MAX_AUTOMATION_ATTACHMENTS }) };
    }
    const name = file.name || 'attachment';
    if (file.size === 0) return { attachments: next, error: t('{{name}}: the file is empty.', { name }) };
    const mimeKind = (file.type || '').split(';', 1)[0].trim().toLowerCase();
    const isPdf = mimeKind === PDF_MIME_TYPE || /\.pdf$/i.test(name);
    const officeMime = officeMimeForName(name) || canonicalDocumentMimeType(mimeKind);
    const extensionImage = IMAGE_MIME_BY_EXTENSION[fileExtension(name)];
    const imageType =
      extensionImage && (!mimeKind || mimeKind === 'application/octet-stream') ? extensionImage : mimeKind;
    const isDocument = imageType.startsWith('image/') || isPdf || officeMime !== '';
    if (isDocument || claimedMediaFormat(name, mimeKind)) {
      const read = isDocument
        ? await readDocumentFile(file, name, imageType, isPdf, officeMime)
        : await readMediaFile(file, name);
      if ('error' in read) return { attachments: next, error: read.error };
      binaryTotal += read.data.length;
      if (binaryTotal > MAX_PROMPT_FILE_BASE64_TOTAL) {
        return {
          attachments: next,
          error: t(
            'Attached images, PDFs, Office files, audio and video are too large together. Keep the total under 20 MB.'
          ),
        };
      }
      next.push(read);
      continue;
    }
    if (await fileLooksLikeText(file)) {
      const data = await file.text();
      textTotal += data.length;
      if (textTotal > MAX_TEXT_TOTAL) {
        return { attachments: next, error: t('Text attachments are too large together (200 KB max).') };
      }
      const textMime = mimeKind && mimeKind !== 'application/octet-stream' ? mimeKind : 'text/plain';
      next.push({ kind: 'text', name: file.name || 'file.txt', mimeType: textMime, data });
      continue;
    }
    return {
      attachments: next,
      error: [
        t("{{name}}: this file type can't be attached.", { name }),
        t('You can attach images (PNG, JPEG, GIF, WebP), PDFs, Office files, audio, video and text files.'),
      ].join(' '),
    };
  }
  return { attachments: next, error: '' };
}

/** Composer-style "+" attach tool + hidden input; reports the merged list via onChange. */
export function AutomationAttachButton({
  attachments,
  disabled,
  ariaLabel,
  onChange,
  onError,
}: {
  attachments: AutomationAttachment[];
  disabled: boolean;
  ariaLabel: string;
  onChange(next: AutomationAttachment[]): void;
  onError(message: string): void;
}) {
  const input = useRef<HTMLInputElement>(null);
  return (
    <>
      <button
        type="button"
        className="composer-tool"
        disabled={disabled}
        aria-label={ariaLabel}
        data-tooltip={t('Attach files')}
        data-tooltip-side="top"
        onClick={() => input.current?.click()}
      >
        <MxIcon name="plus" size={16} />
      </button>
      <input
        ref={input}
        type="file"
        multiple
        hidden
        aria-hidden="true"
        tabIndex={-1}
        accept={ATTACHMENT_ACCEPT}
        onChange={(event) => {
          const files = event.currentTarget.files;
          event.currentTarget.value = '';
          if (!files || files.length === 0) return;
          void readAutomationFiles(files, attachments).then(({ attachments: next, error }) => {
            onError(error);
            onChange(next);
          });
        }}
      />
    </>
  );
}

/** Composer-style chips row with per-item remove. */
export function AutomationAttachmentChips({
  attachments,
  disabled,
  onChange,
}: {
  attachments: AutomationAttachment[];
  disabled: boolean;
  onChange(next: AutomationAttachment[]): void;
}) {
  const { menuProps, menuElement } = useAttachmentContextMenu('os');
  if (attachments.length === 0) return null;
  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the chip list container keeps its tag; the label names the attachments
    <div className="composer-attachments schedules-attachments" aria-label={t('Attachments')}>
      {menuElement}
      {attachments.map((attachment, index) => {
        const { name, mimeType } = attachment;
        const kind = composerKind(attachment);
        const image = kind === 'image';
        const held = typeof attachment.data === 'string' ? attachment.data : undefined;
        const sourceOf = (data: string) => composerAttachmentSource({ kind, name, mimeType, data });
        const load = async () => sourceOf(await attachmentData(attachment));
        const open = () =>
          void load().then(
            (source) => openAttachmentSource(source, 'os'),
            (error) => showErrorToast(t('Action failed'), error)
          );
        return (
          <AttachmentCard
            key={attachmentDomKey(attachment)}
            kind={composerCardKind({ kind, source: 'file' })}
            name={name}
            mimeType={mimeType}
            imageUrl={image && held !== undefined ? `data:${mimeType};base64,${held}` : undefined}
            content={image ? undefined : held}
            meta={held === undefined ? byteSize(attachment.size ?? 0) : composerCardMeta({ kind, data: held })}
            menu={held === undefined ? menuProps(sourceOf(' '), load) : menuProps(sourceOf(held))}
            onOpen={image ? open : undefined}
            removeDisabled={disabled}
            onRemove={() => onChange(attachments.filter((_, itemIndex) => itemIndex !== index))}
          />
        );
      })}
    </div>
  );
}

/** Under the chips: the composer's sentence when the model the files go to is known not to take the audio or video. */
export function AutomationMediaRefusal({
  api,
  attachments,
  agent,
  executor,
}: {
  api: Parameters<typeof useAutomationRoute>[0];
  attachments: AutomationAttachment[];
  /** The bot id. */
  agent: string;
  /** The sub-agent id; '' for none. */
  executor: string;
}) {
  const files = useMemo(
    () => attachments.map((attachment) => ({ ...attachment, kind: composerKind(attachment) })),
    [attachments]
  );
  const hasMedia = files.some(({ kind }) => kind === 'media');
  const route = useAutomationRoute(api, agent, executor, hasMedia);
  const refusal = useMediaModelRefusal(files, String(route.provider || ''), String(route.model || ''));
  if (!refusal) return null;
  return (
    <p className="schedules-field-error" role="status">
      <AlertCircle size={14} aria-hidden="true" />
      <span>{refusal}</span>
    </p>
  );
}
