import type {
  PageFileBytes,
  PageMediaStream,
  VisualizePaneSource,
  VisualizeRemotePaneFile,
  VisualizeResourceFailure,
} from '../shared/visualize';
import { t } from './i18n';
import {
  LATE_MEDIA_ATTRIBUTE,
  LATE_WAIT_ATTRIBUTE,
  latePicture,
  lateReference,
  resolvePageReference,
  translateRangeError,
} from './page-fetch-bridge';
import type { PictureAsk } from './remote-fitted-picture';
import { laneBytes, laneFile, pagePieces } from './remote-lane-file';
import type { LaneUrl } from './remote-media-lane';
import { type MediaBytes, openMediaStream } from './remote-media-stream';
import { onceConnected } from './remote-connection-state';
import { createPageBuilds } from './remote-page-builds';
import { KEPT_FILE_MAX_BYTES, type LateFile, type RemotePageCache, type RemotePageParts } from './remote-page-cache';
import { type AssetsCall, createPaneFiles, type FoundFile, SMALL_PICTURE_BYTES } from './remote-pane-files';
import { type BuildPage, createPageBuilder, type LateLoading } from './remote-page-inliner';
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
/** The pictures of a page read as soon as it is shown, as those standing in it were; past them each waits until it is near the
 *  screen or a script asks for it. */
const EAGER_PICTURES_BYTES = 16 * 1024 * 1024;
/** A picture whose size nobody can tell keeps no place while it is late: one up to this size is drawn with the page. */
const UNSIZED_PICTURE_BYTES = 1024 * 1024;
/** Past this a file is handed to the page in pieces. */
const WHOLE_FILE_MAX_BYTES = 8 * 1024 * 1024;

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
 *  from its body on), or pieces of its file. `fit`: a pane that is a picture instead, as this screen fits it. `original`: an
 *  Office document itself, not its PDF conversion (an older host answers that all the same). */
export type PageAsk = {
  known?: string;
  /** A page of more than 64 MiB may be answered: its large inline data is read in pieces. */
  large?: true;
  first?: number;
  ranges?: Array<[offset: number, length: number]>;
  fit?: PictureAsk;
  original?: true;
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
  servesOwn: boolean,
  laneUrl: LaneUrl | undefined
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
    const { rel, contentId } = meta;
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
    /** Those files as they were described for what names them, which may be a later version than the page was built from. */
    const lateFound = new Map<string, FoundFile>();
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
      late: (described) => lateLoading(described),
      cache,
    });

    /** What loads late of the files `described`, told apart by the page's bridge by number alone. */
    const lateLoading = (described: { describe(path: string): Promise<FoundFile | null> }): LateLoading => {
      /** The pictures so far, and what they hold. */
      const pictures = new Set<string>();
      let bytes = 0;
      const media = async (raw: string, pagePath: string): Promise<(LateMedia & { size: number }) | null> => {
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
            size: (part.length * 3) / 4,
          };
        const path = resolvePageReference(pagePath, raw);
        const file = path ? await described.describe(path) : null;
        const version = file?.version;
        if (!file || !version) return null;
        const reference = lateReference(lateId(`\0${version}`));
        lateFound.set(reference, file);
        return { path, version, mime: file.mime, reference, width: file.width, height: file.height, size: file.size };
      };
      const leave = ({
        size: _size,
        width: _width,
        height: _height,
        ...file
      }: LateMedia & { size: number }): string => {
        late.set(file.reference, file);
        return file.reference;
      };
      return {
        async media(element, pagePath) {
          const file = await media(element.getAttribute('src') || '', pagePath);
          if (!file) return false;
          const { reference, width, height, size } = file;
          const isPicture = element.localName === 'img';
          const isSized = width !== undefined && height !== undefined;
          if (isPicture && file.part === undefined && size <= (isSized ? SMALL_PICTURE_BYTES : UNSIZED_PICTURE_BYTES))
            return false;
          if (isPicture && file.part !== undefined && !isSized) return false;
          if (isPicture && isSized) {
            element.setAttribute('src', latePicture(reference, width, height));
            if (!pictures.has(reference)) bytes += size;
            pictures.add(reference);
          } else {
            element.removeAttribute('src');
            element.setAttribute(LATE_MEDIA_ATTRIBUTE, reference);
          }
          const waits = isPicture && isSized && bytes > EAGER_PICTURES_BYTES;
          if (waits) element.setAttribute(LATE_WAIT_ATTRIBUTE, '');
          leave({ ...file, soon: !waits });
          return true;
        },
        async file(address, pagePath) {
          // A fragment names a part of the file, which a blob: address of it would lose.
          if (address.includes('#')) return null;
          const file = await media(address, pagePath);
          const isLate =
            file?.part === undefined && file?.mime?.startsWith('image/') && file.size > SMALL_PICTURE_BYTES;
          return file && isLate ? leave({ ...late.get(file.reference), ...file }) : null;
        },
      };
    };
    /** `text`: the page's, or its start alone (`isStart`); undefined when the host handed out none. */
    const build = async (
      make: BuildPage,
      withLate: boolean,
      text: string | undefined,
      isStart = false
    ): Promise<string> => {
      const { html } = await make({
        main: parts ? text : undefined,
        start: isStart,
        onDocument: (doc) => {
          files.want(documentReferences(doc, rel, withLate));
          if (!parts || text === undefined) return 0;
          const media = withLate ? Array.from(doc.querySelectorAll(MEDIA_SOURCES)).filter(loadsLate) : [];
          return parts.wantAllBut(
            media.map((element) => element.getAttribute('src') || ''),
            text
          );
        },
        bridged: withLate && servesOwn,
        framed: withLate,
        late: withLate ? lateLoading(files) : undefined,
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
        const again = await ask({ first: PAGE_START_CHARS, large: true });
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
    const readPart = async (
      own: NonNullable<typeof parts>,
      index: number,
      part: RemotePageParts['parts'][number],
      mime: string
    ): Promise<PageFileBytes> => {
      if ((part.length * 3) / 4 > WHOLE_FILE_MAX_BYTES) {
        const file = await own.bytes(index);
        return pagePieces(file.size, () => file, mime, signal);
      }
      const release = await fetchBudget.acquire(part.length);
      try {
        const bytes = await own.file(index);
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
    const bytesOf = (path: string, found: FoundFile): MediaBytes =>
      laneBytes(found, laneUrl, (offset, length, stop) =>
        downloadCall(paneCall, stop)<RangeResult>('previewProjectFileRange', ['', path, null, offset, length])
      );
    /** `found` in pieces, when it is too large to be handed over at once. */
    const readLarge = async (path: string, found: FoundFile | null): Promise<PageFileBytes | null> =>
      found?.mime && found.version && found.size > WHOLE_FILE_MAX_BYTES
        ? pagePieces(found.size, () => bytesOf(path, found), found.mime, signal)
        : null;
    // The page's own requests, over this load: resolved against the page here, contained and typed by the host, all in-flight
    // reads bounded together. A kept file is handed out only at a version the host named to this load.
    const read = async (reference: string): Promise<PageFileBytes> => {
      const file = late.get(reference);
      const path = file?.path ?? (servesOwn ? resolvePageReference(rel, reference) : '');
      if (!path) throw new Error(t('The page may only read its own project files.'));
      if (!file) {
        const own = await files.whole(path);
        if (own && contentId) cache?.amend(key, contentId, (stored) => ({ ...stored, fetched: files.fetched() }));
        return own ?? (await readLarge(path, await files.about(path))) ?? readRanges(path);
      }
      const index = file.part ?? -1;
      const part = layout?.parts[index];
      const held = part ? `part:${part.id}` : file.version;
      const stored = held ? cache?.file(held) : undefined;
      if (stored) return { bytes: stored.bytes.slice(), mime: stored.mime };
      if (part && parts) return readPart(parts, index, part, file.mime ?? '');
      const found = lateFound.get(reference) ?? (await files.about(path));
      const large = await readLarge(path, found);
      if (large) return large;
      // One without a version is of any size.
      if (found?.mediaAssetId && found.mime && found.version) {
        const release = await fetchBudget.acquire(found.size);
        try {
          const bytes = await laneFile(found, laneUrl, signal);
          if (bytes) {
            keepFile(found.version, bytes, found.mime);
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
      const found = path ? (lateFound.get(reference) ?? (await files.about(path))) : null;
      if (!path || !found?.mime || !found.version) return null;
      return openMediaStream(bytesOf(path, found), found.mime, signal);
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
    const soon = [...late.values()].filter((file) => file.soon);
    for (const file of soon.slice(0, EARLY_MEDIA)) readEarly(file).catch(() => undefined);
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
    open(more: Pick<PageAsk, 'fit' | 'original'> = {}): Promise<VisualizeRemotePaneFile> {
      const answer = ask({
        first: PAGE_START_CHARS,
        large: true,
        ...(kept ? { known: kept.contentId } : {}),
        ...more,
      });
      if (kept) keptFiles.again(kept.files, kept.fetched);
      return answer;
    },
    load,
  };
}
