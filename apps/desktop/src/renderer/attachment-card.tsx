import { FileWarning, Music, Video, X } from 'lucide-react';
import { useEffect, useState, type HTMLAttributes, type MouseEvent, type ReactNode } from 'react';
import { mediaFormat, mediaFormatOfName } from '../shared/media-formats';
import { textLineCount, type ComposerAttachment } from './composer-support';
import {
  ContentMinimap,
  DocSheet,
  FileTypeWord,
  fileExtension,
  fileTone,
  looksLikeCode,
  type FileTone,
  type MinimapRows,
} from './file-thumbnail-art';
import { localizedAttachmentName } from './attachment-name';
import { t } from './i18n';
import { registerIdleReclaim } from './idle-reclaim';
import { MxIcon } from './MxIcon';
import { sha256Hex } from '../shared/sha256';
import { byteSize } from './text-format';

type AttachmentCardKind = 'image' | 'pasted' | 'text' | 'pdf' | 'office' | 'media';

/** Tone, type word and prose/code reading of a non-image card; `code` is that reading when `text` is only a part. */
function attachmentCardType(
  kind: AttachmentCardKind,
  name: string,
  text = '',
  code?: boolean
): { tone: FileTone; word: string; prose: boolean } {
  const extension = fileExtension(name);
  if (kind === 'pasted' || (kind === 'text' && !extension)) {
    const isCode = code ?? looksLikeCode(text);
    return { tone: isCode ? 'code' : 'txt', word: isCode ? 'CODE' : 'TXT', prose: !isCode };
  }
  const tone = kind === 'pdf' ? 'pdf' : fileTone(name, kind === 'text');
  let word = kind === 'pdf' ? 'PDF' : t('File');
  if (extension && extension.length <= 5) word = extension.toUpperCase();
  return { tone, word, prose: tone === 'txt' };
}

const PDF_PAGE_CACHE_LIMIT = 12;
export const pdfPages = new Map<string, Promise<string>>();
let pdfPageEpoch = 0;
registerIdleReclaim(() => {
  pdfPageEpoch += 1;
  pdfPages.clear();
});

export function pdfPageKey(data: string, contentId?: string, contentDigest?: Promise<string>): Promise<string> {
  if (contentId) return Promise.resolve(`id:${contentId}`);
  return (contentDigest ?? sha256Hex(data)).then((digest) => `sha256:${digest}`);
}

export async function pdfFirstPage(
  data: string,
  contentId: string | undefined,
  contentDigest: Promise<string> | undefined
): Promise<string> {
  const epoch = pdfPageEpoch;
  const key = await pdfPageKey(data, contentId, contentDigest);
  let page = pdfPages.get(key);
  if (!page) {
    page = import('unpdf').then(({ renderPageAsImage }) =>
      renderPageAsImage(
        Uint8Array.from(atob(data), (char) => char.charCodeAt(0)),
        1,
        { width: 176, toDataURL: true }
      )
    );
    if (epoch !== pdfPageEpoch) return page;
    pdfPages.set(key, page);
    while (pdfPages.size > PDF_PAGE_CACHE_LIMIT) pdfPages.delete(pdfPages.keys().next().value!);
  }
  return page;
}

function PdfPage({ src }: { src: string }) {
  return (
    <span className="attachment-card-frame">
      <img className="file-page" src={src} alt="" />
    </span>
  );
}

/** First page of an attached PDF, rendered in the renderer (no file path
 *  exists for it); the drawn sheet (or the page it drew before, `shown`) stands in until it arrives or if it fails. */
function PdfFirstPage({
  data,
  contentId,
  contentDigest,
  tone,
  shown,
}: {
  data: string;
  contentId?: string;
  contentDigest?: Promise<string>;
  tone: FileTone;
  shown?: string;
}) {
  const [page, setPage] = useState({ data: '', src: '' });
  useEffect(() => {
    let active = true;
    pdfFirstPage(data, contentId, contentDigest).then(
      (src) => {
        if (active) setPage({ data, src });
      },
      () => undefined
    );
    return () => {
      active = false;
    };
  }, [data, contentId, contentDigest]);
  if (page.data === data && page.src) return <PdfPage src={page.src} />;
  return shown ? <PdfPage src={shown} /> : <DocSheet tone={tone} />;
}

/** A sound or video file's icon in the thumbnail's place, by its type (a sound-only `.mp4` is audio), else by its name;
 *  the drawn sheet when neither says which it is. */
function MediaIcon({ name, mimeType, tone }: { name: string; mimeType: string; tone: FileTone }) {
  const media = (mediaFormat(mimeType) ?? mediaFormatOfName(name))?.kind;
  if (!media) return <DocSheet tone={tone} />;
  const Icon = media === 'audio' ? Music : Video;
  return <Icon size={28} strokeWidth={1.5} color="var(--mx-icon-muted)" aria-hidden="true" />;
}

/** Card kind of a composer or automation attachment. */
export function composerCardKind(attachment: {
  kind: ComposerAttachment['kind'];
  source?: ComposerAttachment['source'];
}): AttachmentCardKind {
  if (attachment.kind === 'text') return attachment.source === 'paste' ? 'pasted' : 'text';
  return attachment.kind;
}

/** Line count for text, decoded size for binary files, nothing for images. */
export function composerCardMeta(attachment: { kind: ComposerAttachment['kind']; data: string }): string {
  if (attachment.kind === 'image') return '';
  if (attachment.kind === 'text') return t('{{count}} lines', { count: textLineCount(attachment.data) });
  const padding = attachment.data.endsWith('==') ? 2 : Number(attachment.data.endsWith('='));
  return byteSize(Math.max(0, Math.floor((attachment.data.length * 3) / 4) - padding));
}

export function AttachmentCard({
  kind,
  name: storedName,
  mimeType = '',
  tooltip,
  imageUrl: givenImageUrl,
  imageDraggable,
  content,
  code,
  minimap,
  pageUrl,
  contentId,
  contentDigest,
  meta,
  problem,
  menu,
  onOpen,
  onEdit,
  onRemove,
  removeDisabled = false,
}: {
  kind: AttachmentCardKind;
  name: string;
  /** The file's MIME type, where the caller holds it. */
  mimeType?: string;
  /** Hover text; defaults to the name (and the meta, for a non-image card). */
  tooltip?: string;
  /** Thumbnail source; an image without one, or with one that does not decode, renders as an icon card. */
  imageUrl?: string;
  /** False while `imageUrl` is only a stand-in for the picture: dragging it would hand out the stand-in. */
  imageDraggable?: boolean;
  /** What the thumbnail is drawn from: the text of a text or pasted card, the
   *  base64 data of a PDF. Without it the card shows the drawn sheet. */
  content?: string;
  /** Whether the text reads as code, and its minimaps, while the card does not hold `content`. */
  code?: boolean;
  minimap?: MinimapRows;
  /** The PDF's first page as the card drew it, while it does not hold `content` (and until it has drawn it again). */
  pageUrl?: string;
  /** An identity that always names this same `content` (a sent attachment's
   *  message and token); without one the content's SHA-256 stands for it. */
  contentId?: string;
  /** Pre-started SHA-256 hex digest of `content`, avoiding a second hash. */
  contentDigest?: Promise<string>;
  meta?: string;
  /** Why the card has no content to show, in its place. */
  problem?: string;
  /** Context-menu handlers from `useAttachmentContextMenu().menuProps`. */
  menu?: HTMLAttributes<HTMLElement>;
  onOpen?: (event: MouseEvent<HTMLElement>) => void;
  onEdit?: () => void;
  onRemove?: () => void;
  removeDisabled?: boolean;
}) {
  const name = localizedAttachmentName(storedName);
  const [brokenUrl, setBrokenUrl] = useState('');
  if (brokenUrl && brokenUrl !== givenImageUrl) setBrokenUrl('');
  const imageUrl = givenImageUrl === brokenUrl ? undefined : givenImageUrl;
  const imageFallback = kind === 'image' && !imageUrl;
  const pasted = kind === 'pasted' && !!meta;
  const label = pasted ? `${t('Paste')} · ${meta}` : name;
  let body: ReactNode;
  let hover = tooltip || name;
  if (problem) {
    hover = `${name} · ${problem}`;
    body = (
      <span className="attachment-card-body">
        <FileWarning size={16} aria-hidden="true" />
        <span className="attachment-card-name">{name}</span>
        <span className="attachment-card-meta">{problem}</span>
      </span>
    );
  } else if (imageUrl) {
    const image = <img src={imageUrl} alt={name} draggable={imageDraggable} onError={() => setBrokenUrl(imageUrl)} />;
    body = onOpen ? (
      <button
        type="button"
        className="attachment-card-open"
        aria-label={t('Open image')}
        onPointerDown={(event) => event.stopPropagation()}
        onClick={onOpen}
      >
        {image}
      </button>
    ) : (
      image
    );
  } else if (imageFallback) {
    const parts = (
      <>
        <MxIcon name="photo" size={16} />
        <span className="attachment-card-name">{name}</span>
        {meta ? <span className="attachment-card-meta">{meta}</span> : null}
      </>
    );
    body = onOpen ? (
      <button
        type="button"
        className="attachment-card-body"
        aria-label={t('Open image')}
        onPointerDown={(event) => event.stopPropagation()}
        onClick={onOpen}
      >
        {parts}
      </button>
    ) : (
      <span className="attachment-card-body">{parts}</span>
    );
  } else {
    const text = kind === 'text' || kind === 'pasted' ? content || '' : '';
    const rows = text || (kind !== 'text' && kind !== 'pasted') ? undefined : minimap;
    const type = attachmentCardType(kind, name, text, text ? undefined : code);
    let thumbnail: ReactNode = <DocSheet tone={type.tone} />;
    if (text || rows)
      thumbnail = (
        <span className="attachment-card-frame">
          <ContentMinimap text={text} rows={rows} prose={type.prose} />
        </span>
      );
    else if (kind === 'pdf' && content)
      thumbnail = (
        <PdfFirstPage
          data={content}
          contentId={contentId}
          contentDigest={contentDigest}
          tone={type.tone}
          shown={pageUrl}
        />
      );
    else if (kind === 'pdf' && pageUrl) thumbnail = <PdfPage src={pageUrl} />;
    else if (kind === 'media') thumbnail = <MediaIcon name={name} mimeType={mimeType} tone={type.tone} />;
    if (!tooltip && meta) hover = pasted ? label : `${name} · ${meta}`;
    const parts = (
      <>
        <span className="attachment-card-shot">{thumbnail}</span>
        <span className="attachment-card-bar">
          <span className="attachment-card-name">{label}</span>
          <FileTypeWord tone={type.tone} label={type.word} />
        </span>
      </>
    );
    if (onEdit) {
      body = (
        // Pointer shortcut only; the pencil button is the keyboard path.
        <button type="button" className="attachment-card-file" tabIndex={-1} onClick={onEdit}>
          {parts}
        </button>
      );
    } else if (onOpen) {
      body = (
        <button
          type="button"
          className="attachment-card-file"
          onPointerDown={(event) => event.stopPropagation()}
          onClick={onOpen}
        >
          {parts}
        </button>
      );
    } else body = <span className="attachment-card-file">{parts}</span>;
  }
  return (
    <div className={`attachment-card ${kind}${imageUrl ? ' thumb' : ''}`} data-tooltip={hover} {...menu}>
      {body}
      {onEdit && (
        <button
          type="button"
          className="attachment-card-edit"
          aria-label={t('Edit pasted text')}
          data-tooltip={t('Edit pasted text')}
          onClick={onEdit}
        >
          <MxIcon name="edit" size={12} />
        </button>
      )}
      {onRemove && (
        <button
          type="button"
          className="attachment-card-remove"
          aria-label={t('Remove {{name}}', { name: label })}
          data-tooltip={t('Remove')}
          disabled={removeDisabled}
          onClick={onRemove}
        >
          <X size={12} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}
