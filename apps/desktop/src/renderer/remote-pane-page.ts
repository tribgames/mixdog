import type {
  PageMediaStream,
  VisualizePaneSource,
  VisualizeRemotePaneFile,
  VisualizeResourceFailure,
} from '../shared/visualize';
import { t } from './i18n';
import {
  LATE_MEDIA_ATTRIBUTE,
  latePicture,
  lateReference,
  resolvePageReference,
  translateRangeError,
} from './page-fetch-bridge';
import type { PictureAsk } from './remote-fitted-picture';
import { laneBytes, laneFile } from './remote-lane-file';
import type { LaneUrl } from './remote-media-lane';
import { openMediaStream } from './remote-media-stream';
import { onceConnected } from './remote-connection-state';
import { createPageBuilds } from './remote-page-builds';
import { KEPT_FILE_MAX_BYTES, type LateFile, type RemotePageCache, type RemotePageParts } from './remote-page-cache';
import { type AssetsCall, createPaneFiles, SMALL_PICTURE_BYTES } from './remote-pane-files';
import { type BuildPage, createPageBuilder } from './remote-page-inliner';
import { createPageParts, readTextFrom } from './remote-page-parts';
import { documentReferences, loadsLate, MEDIA_SOURCES } from './remote-page-references';
import {
  type Call,
  concat,
  createRemoteByteBudget,
  rangeBytes,
  type RangeResult,
  readRemoteFile,
  REMOTE_PREVIEW_MAX_BYTES,
  RemoteFileChangedError,
} from './remote-file-range';
import { downloadCall, untilAborted } from './remote-read-stop';
import { PAGE_START_CHARS, pageStart } from './sandboxed-page-preview';

/** Pictures and sounds read while the frame opens, before it asks for them: the call queue's slots for ranges. */
const EARLY_MEDIA = 4;

/** The number each late file is asked for by: always the same one, so a page whose files did not change is the same page. */
const lateIds = new Map<string, number>();
const lateId = (file: string): number => {
  const id = lateIds.get(file) ?? lateIds.size + 1;
  lateIds.set(file, id);
  return id;
};

/** A late picture or sound and its drawn size. */
type LateMedia = LateFile & { width?: number; height?: number };

/** What is asked of the page: none of its text when the host has the page of the identity `known`, its start (`first` bytes
 *  from its body on), or pieces of its file. `fit`: a pane that is a picture instead, as this screen fits it. */
export type PageAsk = {
  known?: string;
  first?: number;
  ranges?: Array<[offset: number, length: number]>;
  fit?: PictureAsk;
};

/** A page's text as far as it came, and the rest of it, on its way. */
interface SentText {
  layout: RemotePageParts;
  start: string;
  rest: Promise<string> | null;
}

const joined = async ({ start, rest }: SentText): Promise<string> => (rest ? start + (await rest) : start);

/** An HTML page from a host that hands out its text and many of its files at once (`meta.assets`): it is built from them in
 *  as few round trips as its files are nested, the start of a long one first; its pictures and sounds load once it is shown,
 *  and what the host names as unchanged is taken from `cache` instead of being sent again. `servesOwn`: it may also read
 *  files of its project itself. Once `signal` stops, as the calls do, the page waits for nothing and holds nothing. */
export function createPanePage(
  paneCall: Call,
  assets: AssetsCall,
  ask: (options: PageAsk) => Promise<VisualizeRemotePaneFile>,
  cache: RemotePageCache | undefined,
  key: string,
  signal: AbortSignal,
  servesOwn = true,
  laneUrl?: LaneUrl
) {
  /** The page kept of the pane, until the load has taken what it needs of it. */
  let kept = cache?.kept(key);
  const newFiles = () => createPaneFiles(paneCall, ['', null], assets, cache);
  const keptFiles = newFiles();

  const sentText = ({ page, data, size, version }: VisualizeRemotePaneFile): SentText | null => {
    if (!page || data === undefined) return null;
    const { token = '', parts = [], next } = page;
    const layout = { token, parts };
    const decoder = new TextDecoder();
    const start = decoder.decode(rangeBytes(data), { stream: next !== undefined });
    if (next === undefined) return { layout, start, rest: null };
    const rest = readTextFrom(next, { size, version }, layout, decoder, (ranges) =>
      onceConnected(() => ask({ ranges }), signal)
    );
    rest.catch(() => undefined);
    return { layout, start, rest };
  };

  async function load(meta: VisualizeRemotePaneFile): Promise<VisualizePaneSource> {
    const { rel, contentId, size } = meta;
    const held = kept;
    kept = undefined;
    const files = held && held.rel !== rel ? newFiles() : keptFiles;
    const known = held !== undefined && held.contentId === contentId;
    const sent = !known
      ? sentText(meta)
      : held.page && { layout: { token: held.page.token, parts: held.page.parts }, start: held.page.text, rest: null };
    const layout = sent?.layout;
    const parts = layout && createPageParts(paneCall, rel, meta.version, layout, cache);
    const late = new Map<string, LateFile>();
    const failures: VisualizeResourceFailure[] = [];
    const buildPart = createPageBuilds({
      page: rel,
      openFiles: (stop, versions) =>
        createPaneFiles(
          downloadCall(paneCall, stop),
          ['', null],
          (asks, room) => onceConnected(() => untilAborted(assets(asks, room), stop), stop),
          cache,
          versions
        ),
      cache,
    });

    const lateMedia = async (
      element: Element,
      pagePath: string,
      spend: (bytes: number) => boolean
    ): Promise<LateMedia | null> => {
      const raw = element.getAttribute('src') || '';
      const inline = parts?.named(raw);
      const part = inline && layout?.parts[inline.index];
      if (part)
        return {
          path: rel,
          part: inline.index,
          mime: inline.mime,
          reference: lateReference(lateId(part.id)),
          width: part.width,
          height: part.height,
        };
      const path = resolvePageReference(pagePath, raw);
      const file = path ? await files.describe(path) : null;
      const version = file?.version;
      if (!file || !version) return null;
      if (element.localName === 'img' && (!file.width || file.size <= SMALL_PICTURE_BYTES)) return null;
      if (!spend(file.size)) return null;
      const reference = lateReference(lateId(`\0${version}`));
      return { path, version, reference, width: file.width, height: file.height };
    };
    /** `text`: the page's, or its start alone (`isStart`); undefined when the host handed out none. */
    const build = async (
      make: BuildPage,
      withLate: boolean,
      text: string | undefined,
      isStart = false
    ): Promise<string> => {
      const { html } = await make({
        main:
          parts && text !== undefined
            ? { text, omittedBytes: isStart ? size - new TextEncoder().encode(text).length : parts.bytes }
            : undefined,
        start: isStart,
        onDocument: (doc) => {
          files.want(documentReferences(doc, rel, withLate));
          if (!parts || text === undefined) return;
          const media = withLate ? Array.from(doc.querySelectorAll(MEDIA_SOURCES)).filter(loadsLate) : [];
          parts.wantAllBut(
            media.map((element) => element.getAttribute('src') || ''),
            text
          );
        },
        bridged: withLate && servesOwn,
        framed: withLate,
        late: async (element, pagePath, spend) => {
          const media = withLate ? await lateMedia(element, pagePath, spend) : null;
          if (!media) return false;
          if (element.localName !== 'img') {
            element.removeAttribute('src');
            element.setAttribute(LATE_MEDIA_ATTRIBUTE, media.reference);
          } else if (media.width && media.height) {
            element.setAttribute('src', latePicture(media.reference, media.width, media.height));
          } else return false;
          late.set(media.reference, media);
          return true;
        },
      });
      return parts ? parts.restore(html) : html;
    };

    /** The page as it is drawn by now; null while it is only its start. */
    let drawn: string | null = null;
    let text: Promise<string | undefined> | null = sent ? joined(sent) : Promise.resolve(undefined);
    text.catch(() => undefined);
    /** The page's whole text, read to its end; asked for again after `letGo`. */
    const wholeText = (): Promise<string | undefined> => {
      text ??= (async () => {
        const again = await ask({ first: PAGE_START_CHARS });
        const now = again.contentId === contentId ? sentText(again) : null;
        if (!now) throw new RemoteFileChangedError(t('This file changed while it was being read.'));
        return joined(now);
      })();
      return text;
    };
    /** A page that is built is held as it is drawn, not as what it was built from too. */
    const letGo = (): void => {
      if (layout) text = null;
      parts?.letGo();
    };
    const keep = (html: string, from: string | undefined): void => {
      drawn = html;
      const builtFrom = files.built();
      if (!contentId || !builtFrom) return;
      cache?.keep(key, {
        srcdoc: html,
        resourceFailures: [...failures],
        rel,
        contentId,
        page: layout && from !== undefined ? { ...layout, text: from } : null,
        late: [...late.values()],
        files: builtFrom,
        fetched: files.fetched(),
      });
    };

    /** Holds every file the page is built from, so only until it is. */
    let builder: BuildPage | null = null;
    const pageBuilder = (): BuildPage => {
      builder ??= createPageBuilder(files.read, '', rel, null, (failure) => failures.push(failure));
      return builder;
    };
    let finished: Promise<string> | null = null;
    const buildWhole = async (): Promise<string> => {
      const from = await wholeText();
      const html = await build(pageBuilder(), true, from);
      signal.throwIfAborted();
      builder = null;
      keep(html, from);
      letGo();
      return html;
    };
    const finish = (): Promise<string> => {
      finished ??= untilAborted(buildWhole(), signal);
      return finished;
    };

    let shown = '';
    if (known && held.rel === rel && held.srcdoc !== null && (await files.unchanged(held.files))) {
      shown = held.srcdoc;
      drawn = shown;
      failures.push(...held.resourceFailures);
      for (const file of held.late) late.set(file.reference, file);
      letGo();
    } else if (sent) {
      const start = sent.rest ? sent.start : sent.start.slice(0, pageStart(sent.start));
      if (start) shown = await build(pageBuilder(), true, start, true);
    }
    const isStart = shown !== '' && drawn === null;
    if (!shown) shown = await finish();
    const fetchBudget = createRemoteByteBudget(REMOTE_PREVIEW_MAX_BYTES);
    const keepFile = (version: string, bytes: Uint8Array, mime: string): void => {
      if (bytes.length <= KEPT_FILE_MAX_BYTES) cache?.keepFile(version, { bytes: bytes.slice(), mime });
    };
    const readPart = async (index: number, part: RemotePageParts['parts'][number], mime: string) => {
      const release = await fetchBudget.acquire(part.length);
      try {
        const bytes = await (parts as NonNullable<typeof parts>).file(index);
        keepFile(`part:${part.id}`, bytes, mime);
        return { bytes, mime };
      } finally {
        release();
      }
    };
    const readRanges = async (path: string): Promise<{ bytes: Uint8Array; mime: string; version?: string }> => {
      let version: string | undefined;
      const file = await readRemoteFile(
        async <T>(method: string, params?: unknown[]) => {
          const answer = await paneCall<T>(method, params);
          version = (answer as RangeResult).version;
          return answer;
        },
        ['', path, null],
        REMOTE_PREVIEW_MAX_BYTES,
        { byteBudget: fetchBudget }
      ).catch(translateRangeError);
      return { bytes: concat(file.parts), mime: file.mime, version };
    };
    // The page's own requests, over this load: resolved against the page here, contained and typed by the host, all in-flight
    // reads bounded together. A kept file is handed out only at a version the host named to this load.
    const read = async (reference: string): Promise<{ bytes: Uint8Array; mime: string }> => {
      const file = late.get(reference);
      const path = file?.path ?? (servesOwn ? resolvePageReference(rel, reference) : '');
      if (!path) throw new Error(t('The page may only read its own project files.'));
      if (!file) {
        const own = await files.whole(path);
        if (own && contentId) cache?.amend(key, contentId, (stored) => ({ ...stored, fetched: files.fetched() }));
        return own ?? readRanges(path);
      }
      const index = file.part ?? -1;
      const part = layout?.parts[index];
      const held = part ? `part:${part.id}` : file.version;
      const stored = held ? cache?.file(held) : undefined;
      if (stored) return { bytes: stored.bytes.slice(), mime: stored.mime };
      if (part) return readPart(index, part, file.mime ?? '');
      const found = await files.describe(path);
      if (found?.mediaAssetId && found.mime && found.size <= REMOTE_PREVIEW_MAX_BYTES) {
        const release = await fetchBudget.acquire(found.size);
        try {
          const bytes = await laneFile(found, laneUrl, signal);
          if (bytes) {
            if (found.version) keepFile(found.version, bytes, found.mime);
            return { bytes, mime: found.mime };
          }
        } finally {
          release();
        }
      }
      const { bytes, mime, version } = await readRanges(path);
      if (version) keepFile(version, bytes, mime);
      return { bytes, mime };
    };
    const streams = new Map<string, Promise<PageMediaStream | null>>();
    const openStream = async (reference: string): Promise<PageMediaStream | null> => {
      const file = late.get(reference);
      const path = file ? file.part === undefined && file.path : servesOwn && resolvePageReference(rel, reference);
      const found = path ? await files.about(path) : null;
      if (!path || !found?.mime || !found.version) return null;
      const bytes = laneBytes(found, laneUrl, (offset, length, stop) =>
        downloadCall(paneCall, stop)<RangeResult>('previewProjectFileRange', ['', path, null, offset, length])
      );
      return openMediaStream(bytes, found.mime, signal);
    };
    const stream = (reference: string): Promise<PageMediaStream | null> => {
      let opened = streams.get(reference);
      if (!opened) {
        opened = openStream(reference);
        streams.set(reference, opened);
        opened.catch(() => streams.delete(reference));
      }
      return opened;
    };
    const early = new Map<string, ReturnType<typeof read>>();
    const readEarly = async ({ reference, path, part }: LateFile): Promise<void> => {
      const mime = part === undefined ? (await files.describe(path))?.mime : undefined;
      // One a player takes as it comes is not read whole.
      if (mime && /^(?:audio|video)\//.test(mime) && (await stream(reference))) return;
      const reading = read(reference);
      reading.catch(() => undefined);
      early.set(reference, reading);
    };
    for (const file of [...late.values()].slice(0, EARLY_MEDIA)) readEarly(file).catch(() => undefined);
    signal.addEventListener('abort', () => {
      drawn = null;
      text = null;
      finished = null;
      builder = null;
      parts?.letGo();
      early.clear();
      streams.clear();
    });
    return {
      kind: 'html',
      srcdoc: shown,
      page: rel,
      ...(contentId ? { contentId } : {}),
      ...(failures.length ? { resourceFailures: [...failures] } : {}),
      ...(isStart
        ? {
            rest: async (onFailure?: (failure: VisualizeResourceFailure) => void) => {
              const told = failures.length;
              const html = await finish();
              for (const failure of failures.slice(told)) onFailure?.(failure);
              return html;
            },
          }
        : {}),
      drawn: () => drawn,
      ...(isStart || late.size
        ? {
            whole: async () => {
              const html = await build(createPageBuilder(files.read, '', rel, null), false, await wholeText());
              if (drawn !== null) letGo();
              return html;
            },
          }
        : {}),
      fetch: (reference) => {
        const started = early.get(reference);
        early.delete(reference);
        return started ?? read(reference);
      },
      stream,
      ...(servesOwn ? { build: buildPart } : {}),
      lateName: (reference) => late.get(reference)?.path,
    };
  }
  return {
    /** The page's file and its text, less what the phone holds of it, and its files again beside it. */
    open(fit?: PictureAsk): Promise<VisualizeRemotePaneFile> {
      const answer = ask({
        first: PAGE_START_CHARS,
        ...(kept ? { known: kept.contentId } : {}),
        ...(fit ? { fit } : {}),
      });
      if (kept) keptFiles.again(kept.files, kept.fetched);
      return answer;
    },
    load,
  };
}
