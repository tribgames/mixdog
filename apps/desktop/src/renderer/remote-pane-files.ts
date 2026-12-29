import type { VisualizePaneAssetAsk, VisualizePaneAssets } from '../shared/visualize';
import type { PageFileVersion, RemotePageCache } from './remote-page-cache';
import { fileReferences, type PageReference } from './remote-page-references';
import { type Call, rangeBytes, type RangeResult, REMOTE_PREVIEW_CHUNK_BYTES } from './remote-file-range';

/** The bytes of whole files one answer carries, and the files it may name (mixdog-exthost domain_visualize.rs `ASSETS_MAX`). */
const ANSWER_BYTES = 1024 * 1024;
const ANSWER_FILES = 256;
/** A picture up to this size comes with its description and is drawn with the page. */
export const SMALL_PICTURE_BYTES = 16 * 1024;
/** What the files of one page read before the builder takes them may hold; past it the builder reads each as it needs it. */
const AHEAD_MAX_BYTES = 8 * 1024 * 1024;
/** First ranges out at once to a host that answers one file at a time: the call queue's slots for them. */
const AHEAD_READS = 4;
const TEXT_FILE = /\.(?:css|m?js|html?|svg|json|map|txt|md|xml|csv)$/i;

export type AssetsCall = (asks: VisualizePaneAssetAsk[], room: number) => Promise<VisualizePaneAssets>;

/** A file as the host described it: `first` is what the builder's first range of it answers. */
export interface FoundFile {
  size: number;
  mime?: string;
  version?: string;
  mediaAssetId?: string;
  mediaVersion?: string;
  width?: number;
  height?: number;
  error?: string;
  first?: RangeResult;
}

/** The files a page names, asked for as soon as the page (or a file of it) names them rather than when the builder comes to
 *  each: together in one answer from a host that serves `assets`, else as parallel first ranges. `read` is the builder's range
 *  call, answered from them. `versions`: the files' versions as far as they are known, kept up to date. */
export function createPaneFiles(
  range: Call,
  [projectPath, accessToken]: [string, string | null],
  assets: AssetsCall | null,
  cache?: RemotePageCache,
  versions = new Map<string, PageFileVersion>()
) {
  const found = new Map<string, { file: Promise<FoundFile | null>; settle(file: FoundFile | null): void }>();
  /** Files asked for or waiting to be, and files the builder has taken. */
  const named = new Set<string>();
  const taken = new Set<string>();
  let complete = true;
  let ahead = 0;

  const expect = (path: string): void => {
    let settle: (file: FoundFile | null) => void = () => {};
    const file = new Promise<FoundFile | null>((resolve) => {
      settle = resolve;
    });
    found.set(path, { file, settle });
  };
  const follow = (path: string, bytes: Uint8Array, mime: string): void => {
    if (/css|javascript|html/i.test(mime))
      want(fileReferences(new TextDecoder().decode(bytes), path, mime, assets !== null));
  };

  /** One answer for `asks`; whole files it had no room for are asked again, as many as fit together. `isAhead`: the
   *  builder takes them later, so they are read only as far as those may hold. */
  const askTogether = async (asks: VisualizePaneAssetAsk[], again = false, isAhead = true): Promise<void> => {
    const answer = await (assets as AssetsCall)(asks, ANSWER_BYTES).catch(() => null);
    const data = rangeBytes(answer?.data ?? '');
    const left: Array<{ ask: VisualizePaneAssetAsk; size: number }> = [];
    asks.forEach((ask, index) => {
      const file = answer?.assets[index];
      const settle = (value: FoundFile | null) => found.get(ask.rel)?.settle(value);
      if (!file) {
        settle(null);
        return;
      }
      versions.set(ask.rel, {
        path: ask.rel,
        version: file.error === undefined ? file.version : null,
        most: ask.most,
      });
      if (file.error !== undefined) {
        settle({ size: 0, error: file.error });
        return;
      }
      const { mime, size, mtimeMs, version } = file;
      const sent = file.at === undefined ? undefined : data.slice(file.at, file.at + size);
      const bytes = size ? (sent ?? cache?.file(version)?.bytes) : new Uint8Array();
      if (!bytes && size <= ask.most && !again && (!isAhead || ahead + size <= AHEAD_MAX_BYTES)) {
        if (isAhead) ahead += size;
        left.push({ ask, size });
        return;
      }
      if (sent) cache?.keepFile(version, { bytes: sent, mime });
      if (bytes && isAhead) follow(ask.rel, bytes, mime);
      settle({ ...file, ...(bytes ? { first: { data: bytes, mime, offset: 0, size, mtimeMs, version } } : {}) });
    });
    let group: VisualizePaneAssetAsk[] = [];
    let room = ANSWER_BYTES;
    for (const { ask, size } of left) {
      if (size > room) {
        void askTogether(group, true, isAhead);
        group = [];
        room = ANSWER_BYTES;
      }
      room -= size;
      group.push({ rel: ask.rel, most: ask.most });
    }
    if (group.length) void askTogether(group, true, isAhead);
  };

  const waiting: string[] = [];
  let reading = 0;
  const readAhead = (): void => {
    while (waiting.length && reading < AHEAD_READS && ahead < AHEAD_MAX_BYTES) {
      const path = waiting.shift() as string;
      reading += 1;
      expect(path);
      range<RangeResult>('previewProjectFileRange', [projectPath, path, accessToken, 0, REMOTE_PREVIEW_CHUNK_BYTES])
        .then(
          (first) => {
            const bytes = rangeBytes(first.data);
            ahead += bytes.length;
            if (bytes.length >= first.size) follow(path, bytes, first.mime);
            found.get(path)?.settle({ size: first.size, first: { ...first, data: bytes } });
          },
          // The builder asks for it itself and meets the failure there.
          () => found.get(path)?.settle(null)
        )
        .finally(() => {
          reading -= 1;
          readAhead();
        });
    }
  };

  /** Starts reading the files of `references` not asked for yet; `held` names the versions a kept page was built from. */
  function want(references: readonly PageReference[], held: ReadonlyMap<string, PageFileVersion> = versions): void {
    for (const { path } of references) fetched.delete(path);
    const fresh = references.filter(({ path }) => !named.has(path) && !taken.has(path) && named.add(path));
    if (!assets) {
      waiting.push(...fresh.map(({ path }) => path));
      readAhead();
      return;
    }
    const asks = fresh.map(({ path, late }): VisualizePaneAssetAsk => {
      const version = held.get(path)?.version;
      expect(path);
      return {
        rel: path,
        most: late ? SMALL_PICTURE_BYTES : ANSWER_BYTES,
        ...(version && cache?.file(version) ? { known: version } : {}),
      };
    });
    // Text apart from pictures and fonts: only text shrinks on its way.
    const text = asks.filter((ask) => ask.most === SMALL_PICTURE_BYTES || TEXT_FILE.test(ask.rel));
    for (const group of [text, asks.filter((ask) => !text.includes(ask))]) {
      for (let at = 0; at < group.length; at += ANSWER_FILES) void askTogether(group.slice(at, at + ANSWER_FILES));
    }
  }

  const describe = (path: string): Promise<FoundFile | null> => found.get(path)?.file ?? Promise.resolve(null);

  /** Files the shown page asks for, until the turn they are asked in ends: it asks for many at once. */
  const due: VisualizePaneAssetAsk[] = [];
  const asking = new Map<string, Promise<FoundFile | null>>();
  /** Files only the shown page asked for: it was not built from them. */
  const fetched = new Set<string>();
  /** The file at `path` as it is now, with its bytes when one answer holds them (`first`). */
  const current = (path: string): Promise<FoundFile | null> => {
    const running = asking.get(path);
    if (running) return running;
    const version = versions.get(path)?.version;
    if (!versions.has(path)) fetched.add(path);
    expect(path);
    due.push({ rel: path, most: ANSWER_BYTES, ...(version && cache?.file(version) ? { known: version } : {}) });
    if (due.length === 1) {
      setTimeout(() => {
        while (due.length) void askTogether(due.splice(0, ANSWER_FILES), false, false);
      });
    }
    const file = describe(path).then((answer) => {
      asking.delete(path);
      // Its bytes go to those who wait for them here, and are not held for later.
      if (answer) found.set(path, { file: Promise.resolve({ ...answer, first: undefined }), settle: () => {} });
      return answer;
    });
    asking.set(path, file);
    return file;
  };

  const read: Call = async <T>(method: string, params: unknown[] = [], signal?: AbortSignal): Promise<T> => {
    const [, path, , offset] = params as [string, string, string | null, number];
    fetched.delete(path);
    if (offset === 0 && !taken.has(path)) {
      const queued = waiting.indexOf(path);
      if (queued >= 0) waiting.splice(queued, 1);
      const file = await describe(path);
      taken.add(path);
      if (file?.error !== undefined) throw new Error(file.error);
      if (file?.first) {
        const { first } = file;
        file.first = undefined;
        if (!assets) {
          ahead -= rangeBytes(first.data).length;
          readAhead();
        }
        return first as T;
      }
    }
    try {
      const value = await range<T>(method, params, signal);
      const { version } = value as RangeResult;
      if (version) versions.set(path, { path, version, most: ANSWER_BYTES });
      return value;
    } catch (error) {
      complete = false;
      throw error;
    }
  };

  return {
    want,
    read,
    describe,
    /** Asks again for the files a kept page was built from, and after them for those it asked for itself. */
    again(files: readonly PageFileVersion[], own: readonly PageFileVersion[]): void {
      want(...keptReferences(files));
      want(...keptReferences(own));
      for (const { path } of own) fetched.add(path);
    },
    /** The file at `path` as the host describes it, for the shown page to read by itself; null from an older host. */
    async about(path: string): Promise<FoundFile | null> {
      if (!assets) return null;
      const known = await describe(path);
      if (known) return known;
      if (!versions.has(path)) fetched.add(path);
      expect(path);
      void askTogether([{ rel: path, most: SMALL_PICTURE_BYTES }], false, false);
      return describe(path);
    },
    /** The file at `path` for the shown page, as the host has it now or has named it to this load once; null when it is too
     *  large for an answer. */
    async whole(path: string): Promise<{ bytes: Uint8Array; mime: string; version?: string } | null> {
      if (!assets) return null;
      let file = taken.has(path) ? null : await describe(path);
      taken.add(path);
      if (file && !file.first && file.error === undefined) {
        const held = file.version ? cache?.file(file.version) : undefined;
        if (held) return { bytes: held.bytes.slice(), mime: held.mime, version: file.version };
        if (file.size <= ANSWER_BYTES) file = null;
      }
      file ??= await current(path);
      if (file?.error !== undefined) throw new Error(file.error);
      if (!file?.first) return null;
      const { data, mime, version } = file.first;
      return { bytes: rangeBytes(data).slice(), mime, version };
    },
    /** The files the shown page asked for itself. */
    fetched: (): PageFileVersion[] => [...versions.values()].filter(({ path }) => fetched.has(path)),
    /** Asks for the files of a kept page again: whether the host answers the versions it was built from. */
    async unchanged(files: readonly PageFileVersion[]): Promise<boolean> {
      const now = await Promise.all(files.map(({ path }) => describe(path)));
      return files.every(({ path, version }, index) => now[index] !== null && versions.get(path)?.version === version);
    },
    /** What the page was built from, or null when a file of it was not answered. */
    built: (): PageFileVersion[] | null =>
      complete ? [...versions.values()].filter(({ path }) => !fetched.has(path)) : null,
  };
}

/** The references a kept page's files are asked for again with, and their versions. */
function keptReferences(
  files: readonly PageFileVersion[]
): [references: PageReference[], held: Map<string, PageFileVersion>] {
  return [
    files.map(({ path, most }) => ({ path, late: most === SMALL_PICTURE_BYTES })),
    new Map(files.map((file) => [file.path, file])),
  ];
}
