import type { VisualizePaneSource, VisualizeRemotePaneFile, VisualizeResourceFailure } from '../shared/visualize';
import { t } from './i18n';
import {
  LATE_MEDIA_ATTRIBUTE,
  latePicture,
  lateReference,
  resolvePageReference,
  translateRangeError,
} from './page-fetch-bridge';
import { KEPT_FILE_MAX_BYTES, type LateFile, type RemotePageCache, type RemotePageText } from './remote-page-cache';
import { type AssetsCall, createPaneFiles, keptReferences, SMALL_PICTURE_BYTES } from './remote-pane-files';
import { buildPageSrcdocDetailed } from './remote-page-inliner';
import { createPageParts } from './remote-page-parts';
import { documentReferences, loadsLate, MEDIA_SOURCES } from './remote-page-references';
import {
  type Call,
  concat,
  createRemoteByteBudget,
  rangeBytes,
  type RangeResult,
  readRemoteFile,
  REMOTE_PREVIEW_MAX_BYTES,
} from './remote-file-range';

/** Pictures read while the frame opens, before it asks for them: the call queue's slots for ranges. */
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

/** An HTML pane from a host that hands out the page with it and many of its files at once (`meta.assets`): the page is
 *  built from its text and files in as few round trips as its files are nested, its pictures and sounds load once it is
 *  shown, and what the host names as unchanged is taken from `cache` instead of being sent again. */
export function createPanePage(paneCall: Call, assets: AssetsCall, cache: RemotePageCache | undefined, key: string) {
  const kept = cache?.kept(key);
  const keptFiles = createPaneFiles(paneCall, ['', null], assets, cache);

  async function load(meta: VisualizeRemotePaneFile): Promise<VisualizePaneSource> {
    const { rel, contentId } = meta;
    const files = kept && kept.rel !== rel ? createPaneFiles(paneCall, ['', null], assets, cache) : keptFiles;
    const known = kept !== undefined && kept.contentId === contentId;
    let page: RemotePageText | null = known ? kept.page : null;
    if (meta.page && meta.data !== undefined)
      page = { text: new TextDecoder().decode(rangeBytes(meta.data)), ...meta.page };
    const parts = page && createPageParts(paneCall, rel, meta.version, page, cache);

    const lateMedia = async (
      element: Element,
      pagePath: string,
      spend: (bytes: number) => boolean
    ): Promise<LateMedia | null> => {
      const raw = element.getAttribute('src') || '';
      const index = parts?.named(raw) ?? null;
      const part = index === null ? undefined : page?.parts[index];
      if (part && index !== null)
        return {
          path: rel,
          part: index,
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
    const build = async (withLate: boolean) => {
      const resourceFailures: VisualizeResourceFailure[] = [];
      const late = new Map<string, LateFile>();
      const { html } = await buildPageSrcdocDetailed(files.read, '', rel, null, {
        onFailure: (failure) => resourceFailures.push(failure),
        main: page && parts ? { text: page.text, omittedBytes: parts.bytes } : undefined,
        onDocument: (doc) => {
          files.want(documentReferences(doc, rel, true));
          const media = withLate ? Array.from(doc.querySelectorAll(MEDIA_SOURCES)).filter(loadsLate) : [];
          parts?.wantAllBut(media.map((element) => element.getAttribute('src') || ''));
        },
        bridged: withLate,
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
      return { srcdoc: parts ? await parts.restore(html) : html, resourceFailures, late: [...late.values()] };
    };

    const again = known && kept.rel === rel && kept.srcdoc !== null && (await files.unchanged(kept.files));
    const shown = again ? { ...kept, srcdoc: kept.srcdoc as string } : await build(true);
    const builtFrom = again ? null : files.built();
    if (contentId && builtFrom) cache?.keep(key, { ...shown, rel, contentId, page, files: builtFrom });

    const fetchBudget = createRemoteByteBudget(REMOTE_PREVIEW_MAX_BYTES);
    const keepFile = (version: string, bytes: Uint8Array, mime: string): void => {
      if (bytes.length <= KEPT_FILE_MAX_BYTES) cache?.keepFile(version, { bytes: bytes.slice(), mime });
    };
    const readPart = async (index: number, part: RemotePageText['parts'][number]) => {
      const release = await fetchBudget.acquire(part.length);
      try {
        const file = await (parts as NonNullable<typeof parts>).file(index);
        keepFile(`part:${part.id}`, file.bytes, file.mime);
        return file;
      } finally {
        release();
      }
    };
    const lateFile = (reference: string) => shown.late.find((file) => file.reference === reference);
    // The page's own requests, over this load: resolved against the page here, contained and typed by the host, all in-flight
    // reads bounded together. A kept file is handed out only for a late picture or sound, at the version the host named to
    // this load.
    const read = async (reference: string): Promise<{ bytes: Uint8Array; mime: string }> => {
      const late = lateFile(reference);
      const path = late?.path ?? resolvePageReference(rel, reference);
      if (!path) throw new Error(t('The page may only read its own project files.'));
      const index = late?.part ?? -1;
      const part = page?.parts[index];
      const held = part ? `part:${part.id}` : late?.version;
      const file = held ? cache?.file(held) : undefined;
      if (file) return { bytes: file.bytes.slice(), mime: file.mime };
      if (part) return readPart(index, part);
      let answered: string | undefined;
      const whole = await readRemoteFile(
        async <T>(method: string, params?: unknown[]) => {
          const answer = await paneCall<T>(method, params);
          answered = (answer as RangeResult).version;
          return answer;
        },
        ['', path, null],
        REMOTE_PREVIEW_MAX_BYTES,
        { byteBudget: fetchBudget }
      ).catch(translateRangeError);
      const bytes = concat(whole.parts);
      if (late && answered) keepFile(answered, bytes, whole.mime);
      return { bytes, mime: whole.mime };
    };
    const early = new Map<string, ReturnType<typeof read>>();
    for (const { reference } of shown.late.slice(0, EARLY_MEDIA)) {
      const reading = read(reference);
      reading.catch(() => undefined);
      early.set(reference, reading);
    }
    return {
      kind: 'html',
      srcdoc: shown.srcdoc,
      page: rel,
      ...(contentId ? { contentId } : {}),
      ...(shown.resourceFailures.length ? { resourceFailures: [...shown.resourceFailures] } : {}),
      ...(shown.late.length ? { whole: async () => (await build(false)).srcdoc } : {}),
      fetch: (reference) => {
        const started = early.get(reference);
        early.delete(reference);
        return started ?? read(reference);
      },
      lateName: (reference) => lateFile(reference)?.path,
    };
  }
  return {
    /** The page the phone holds of this pane: the host sends its text only when it has another. */
    known: kept?.contentId,
    /** Asks for the files of that page again, beside the pane itself. */
    ahead: (): void => {
      if (kept) keptFiles.want(...keptReferences(kept.files));
    },
    load,
  };
}
