import type { VisualizePaneSource, VisualizeResourceFailure } from '../shared/visualize';
import { t } from './i18n';
import {
  BROKEN_MEDIA,
  createResourceFailureReporter,
  LATE_ATTRIBUTES_ATTRIBUTE,
  LATE_MEDIA_ATTRIBUTE,
  lateStyle,
  resolvePageReference,
  resourceFailureReason,
  translateRangeError,
  withFramedPageBridge,
} from './page-fetch-bridge';
import { FRAME_BUILT_ATTRIBUTE, FRAME_LOADER, REFUSED_INTEGRITY } from './page-frame-bridge';
import {
  concat,
  readRemoteFile,
  REMOTE_PREVIEW_MAX_BYTES,
  RemoteFileMimeRejectedError,
  RemoteFileTooLargeError,
  type Call,
} from './remote-file-range';
import { mappedSpecifier, moduleSpecifiers, RELATIVE_SPECIFIER } from './remote-page-module-specifiers';
import {
  CSS_ADDRESS,
  CSS_IMPORT,
  CSS_URL,
  cssAddress,
  loadsLate,
  MEDIA_SOURCES,
  olderFontSources,
  parseSrcset,
  type TextRange,
  withoutRanges,
} from './remote-page-references';
import { untilAborted } from './remote-read-stop';

export { resolvePageReference } from './page-fetch-bridge';

const EXTERNAL_REFERENCE = /^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i;

const srcdocLimitReason = (): string => t('The page and its files exceed the 64 MiB a remote view can hold.');
const containmentReason = (): string => t('The page may only read its own project files.');

const encoder = new TextEncoder();

/** The files of a page that load once it is shown instead of standing in it. */
export interface LateLoading {
  /** Leaves a picture or sound of the page, or of a frame built with it, to the page's bridge; false: it is inlined like any other. */
  media(element: Element, pagePath: string): Promise<boolean>;
  /** What a picture named elsewhere (a stylesheet, a poster) is asked for by; null for one that is inlined. */
  file(reference: string, pagePath: string): Promise<string | null>;
}

interface BuildPageSrcdocOptions {
  /** Called once per undeliverable sibling resource so the viewer can tell the
   *  user which resource failed and why instead of dropping it silently. */
  onFailure?: (failure: VisualizeResourceFailure) => void;
  /** The page's text, already read. */
  main?: string;
  /** The page parsed, before any file it names is asked for. May answer the bytes of inline data left out of `main` that will
   *  be put back into it: they count against the limit. */
  // biome-ignore lint/suspicious/noConfusingVoidType: most have nothing left out to tell of.
  onDocument?: (doc: Document) => number | void;
  late?: LateLoading;
  /** The page's frame has the page fetch bridge: a picture or sound of the page itself that is not inlined is left to it. */
  bridged?: boolean;
  /** That bridge answers for frames too: one that is not inlined is left to it, and one that is gets the bridge itself. */
  framed?: boolean;
  /** `main` is only the beginning of the page's text: the result is as much of the built page as cannot change with the
   *  rest, up to the last element that is whole. */
  start?: boolean;
}

interface BuildPageSrcdocResult {
  /** Empty for a `start` with nothing of the page's body in it yet. */
  html: string;
  /** True when at least one sibling project file was inlined into `html`. */
  inlinedSibling: boolean;
  /** True when every reported failure is final: it cannot change while the page's own bytes stay the same
   *  (over budget, containment). A missing or unreadable file may appear later, so it is not. */
  allFailuresFinal: boolean;
}

type PageAsset = { parts: Uint8Array[]; mime: string; size: number; path: string; url?: string; text?: string };
type AssetOutcome =
  | { kind: 'loaded'; file: PageAsset }
  | { kind: 'skipped' }
  | { kind: 'over-budget'; path: string; reason: string; maxBytes: number; final: true }
  | { kind: 'failed'; path: string; reason: string; final: boolean };
type LoadAsset = (
  from: string,
  reference: string,
  maxBytes: number,
  acceptMime?: (mime: string) => boolean
) => Promise<AssetOutcome | null>;

interface DocumentBudget {
  readonly remaining: number;
  trySpend(delta: number): boolean;
}

/** The files of one build, and who hears of those it goes without. */
type BuildSource = ReturnType<typeof createBuildSource>;

interface CssSegment {
  text: string;
  from: string;
}

interface PendingCssUrls {
  segments: CssSegment[];
  escapeDepth: number;
  context: PageContext;
  apply: (text: string) => void;
}

interface FrameNode {
  doc: Document;
  pagePath: string;
  frameDepth: number;
  pendingCss: PendingCssUrls[];
  children: Array<{ frame: Element; node: FrameNode }>;
}

interface PageContext {
  load: LoadAsset;
  loadFile: (path: string, maxBytes: number, acceptMime?: (mime: string) => boolean) => Promise<AssetOutcome>;
  budget: DocumentBudget;
  report: (reference: string, reason: string, isFinal?: boolean) => void;
  markInlined: () => void;
  late?: LateLoading;
  framed: boolean;
  /** What `element` of the page itself is built with: one of a start shown before is given again what it was given there,
   *  whatever stands before it in the whole page's order. */
  of: (element: Element) => PageContext;
}

/** What the start of a page took of the limit, and its elements. */
interface StartGrants {
  bytes: number;
  elements: number;
}

const isExternalReference = (reference: string): boolean => {
  const raw = reference.trim();
  return !raw || EXTERNAL_REFERENCE.test(raw);
};

/** UTF-8 byte length of `text` after `escapeDepth` rounds of HTML attribute
 *  serialization (`&` -> `&amp;`, `"` -> `&quot;`, NBSP -> `&nbsp;`, and
 *  Chromium 138+ `<` -> `&lt;`, `>` -> `&gt;`). */
function escapedBytes(text: string, escapeDepth = 0): number {
  let bytes = 0;
  for (let index = 0; index < text.length; index += 1) {
    const code = text.charCodeAt(index);
    if (code < 0x80) {
      if (escapeDepth > 0 && code === 38) bytes += 1 + 4 * escapeDepth;
      else if (escapeDepth > 0 && code === 34) bytes += 2 + 4 * escapeDepth;
      else if (escapeDepth > 0 && (code === 60 || code === 62)) bytes += 4 * escapeDepth;
      else bytes += 1;
    } else if (code < 0x800) {
      if (escapeDepth > 0 && code === 160) bytes += 2 + 4 * escapeDepth;
      else bytes += 2;
    } else if (code >= 0xd800 && code <= 0xdbff && index + 1 < text.length) {
      const next = text.charCodeAt(index + 1);
      if (next >= 0xdc00 && next <= 0xdfff) {
        bytes += 4;
        index += 1;
      } else {
        bytes += 3;
      }
    } else {
      bytes += 3;
    }
  }
  return bytes;
}

let runtimeEscapesAttrAngles: boolean | null = null;

function escapesAttrAngles(): boolean {
  if (runtimeEscapesAttrAngles === null) {
    const probe = new DOMParser().parseFromString('<a b="<"></a>', 'text/html');
    runtimeEscapesAttrAngles = probe.body.innerHTML.includes('&lt;');
  }
  return runtimeEscapesAttrAngles;
}

/** Extra bytes Chromium 138+ adds over engines like jsdom for `<`/`>` already
 *  present inside attribute values of `doc` serialized at `frameDepth`. */
function existingAttrAngleExtra(doc: Document, frameDepth: number): number {
  if (escapesAttrAngles()) return 0;
  const perChar = frameDepth === 0 ? 3 : 4;
  let extra = 0;
  for (const element of Array.from(doc.querySelectorAll('*'))) {
    for (const attr of Array.from(element.attributes)) {
      const value = attr.value;
      for (let index = 0; index < value.length; index += 1) {
        const code = value.charCodeAt(index);
        if (code === 60 || code === 62) extra += perChar;
      }
    }
  }
  return extra;
}

const quoteBytes = (frameDepth: number): number => (frameDepth > 0 ? 2 + 4 * frameDepth : 1);

const attrBytes = (name: string, value: string, frameDepth: number): number =>
  1 + escapedBytes(name) + 1 + 2 * quoteBytes(frameDepth) + escapedBytes(value, frameDepth + 1);

/** Largest raw byte length whose `data:<mime>;base64,…` URL can fit in `availableBytes`. */
const maxRawForDataUrl = (availableBytes: number): number =>
  availableBytes < 13 ? -1 : Math.floor((availableBytes - 13) / 4) * 3;

/** Largest raw text file byte length that can fit in `availableBytes` (+3 for a stripped UTF-8 BOM). */
const maxRawForText = (availableBytes: number): number => availableBytes + 3;

const serializeDocument = (doc: Document): string => `<!doctype html>${doc.documentElement.outerHTML}`;

function createDocumentBudget(initialBytes: number, maxBytes: number): DocumentBudget {
  let used = initialBytes;
  return {
    get remaining() {
      return Math.max(0, maxBytes - used);
    },
    trySpend(delta: number): boolean {
      if (used + delta > maxBytes) return false;
      used = Math.max(0, used + delta);
      return true;
    },
  };
}

function dataUrl(parts: Uint8Array[], mime: string): string {
  let binary = '';
  for (const part of parts) {
    for (let index = 0; index < part.length; index += 0x8000) {
      binary += String.fromCharCode(...part.subarray(index, index + 0x8000));
    }
  }
  return `data:${mime};base64,${btoa(binary)}`;
}

const getAssetUrl = (file: PageAsset): string => {
  file.url ??= dataUrl(file.parts, file.mime);
  return file.url;
};

const getAssetText = (file: PageAsset): string => {
  file.text ??= new TextDecoder().decode(concat(file.parts));
  return file.text;
};

const textDataUrl = (text: string, mime: string): string => dataUrl([encoder.encode(text)], mime);

/** `text` with every match replaced by `replace` (awaited in order, so asset
 *  loads stay sequential and inside the document's byte bound). */
async function replaceAsync(
  text: string,
  matches: Iterable<RegExpExecArray | RegExpMatchArray>,
  replace: (match: RegExpExecArray) => Promise<string>
): Promise<string> {
  let out = '';
  let last = 0;
  for (const match of matches) {
    const at = match.index ?? 0;
    out += text.slice(last, at) + (await replace(match as RegExpExecArray));
    last = at + match[0].length;
  }
  return out + text.slice(last);
}

const inertScriptText = (text: string): string => text.replace(/<\/(script)/gi, '<\\/$1');

/** The file `outcome` loaded; null for a skipped or external reference, and for a failure, which is reported. */
function loadedAsset(outcome: AssetOutcome | null, report: PageContext['report']): PageAsset | null {
  if (!outcome || outcome.kind === 'skipped') return null;
  if (outcome.kind !== 'loaded') {
    report(outcome.path, outcome.reason, outcome.final);
    return null;
  }
  return outcome.file;
}

/** `style`'s `url()`s wait for the media pass, which writes the inlined text back into it. */
function queueCssUrls(node: FrameNode, style: Element, segments: CssSegment[], context: PageContext): void {
  node.pendingCss.push({
    segments,
    escapeDepth: node.frameDepth,
    context,
    apply: (next) => {
      style.textContent = next;
    },
  });
}

type LoadFile = PageContext['loadFile'];

/** Reads each project file at most once while bounding individual reads to the
 *  remaining document byte budget. `onRead` hears of each file read. */
function createAssetLoader(
  call: Call,
  projectPath: string,
  accessToken: string | null,
  onRead?: (file: PageAsset) => void
): LoadFile {
  const files = new Map<string, Exclude<AssetOutcome, { kind: 'skipped' }>>();
  const nonHtml = new Set<string>();
  /** What is being read now, by one of several builds of the same files. */
  const reading = new Map<string, Promise<AssetOutcome>>();
  const loadFile: LoadFile = async (path, maxBytes, acceptMime) => {
    while (reading.has(path)) await reading.get(path);
    if (acceptMime && nonHtml.has(path)) return { kind: 'skipped' };
    const cached = files.get(path);
    if (cached && (cached.kind !== 'over-budget' || maxBytes <= cached.maxBytes)) {
      if (acceptMime && cached.kind === 'loaded' && !acceptMime(cached.file.mime)) return { kind: 'skipped' };
      return cached;
    }
    if (maxBytes < 0) return { kind: 'over-budget', path, reason: srcdocLimitReason(), maxBytes, final: true };
    const read = readFile(path, maxBytes, acceptMime);
    reading.set(path, read);
    try {
      return await read;
    } finally {
      reading.delete(path);
    }
  };
  const readFile: LoadFile = async (path, maxBytes, acceptMime) => {
    try {
      const file = await readRemoteFile(
        call,
        [projectPath, path, accessToken],
        maxBytes,
        acceptMime ? { acceptMime } : undefined
      );
      const outcome: Exclude<AssetOutcome, { kind: 'skipped' }> = { kind: 'loaded', file: { ...file, path } };
      files.set(path, outcome);
      onRead?.(outcome.file);
      return outcome;
    } catch (error) {
      if (error instanceof RemoteFileMimeRejectedError) {
        if (acceptMime) nonHtml.add(path);
        return { kind: 'skipped' };
      }
      if (error instanceof RemoteFileTooLargeError) {
        const outcome: Exclude<AssetOutcome, { kind: 'skipped' }> = {
          kind: 'over-budget',
          path,
          reason: srcdocLimitReason(),
          maxBytes,
          final: true,
        };
        files.set(path, outcome);
        return outcome;
      }
      const outcome: Exclude<AssetOutcome, { kind: 'skipped' }> = {
        kind: 'failed',
        path,
        reason: resourceFailureReason(error),
        final: false,
      };
      files.set(path, outcome);
      return outcome;
    }
  };
  return loadFile;
}

/** The files of `loadFile` as one build asks for them; each it goes without is told to `onFailure` once. */
function createBuildSource(loadFile: LoadFile, onFailure?: (failure: VisualizeResourceFailure) => void) {
  const emitFailure = createResourceFailureReporter(onFailure);
  let allFailuresFinal = true;
  const report = (reference: string, reason: string, isFinal = true): void => {
    if (!isFinal) allFailuresFinal = false;
    emitFailure(reference, reason);
  };
  const load: LoadAsset = (from, reference, maxBytes, acceptMime) => {
    if (isExternalReference(reference)) return Promise.resolve(null);
    const path = resolvePageReference(from, reference);
    if (!path) {
      report(reference.trim(), containmentReason(), true);
      return Promise.resolve(null);
    }
    return loadFile(path, maxBytes, acceptMime);
  };
  return { load, loadFile, report, isAllFailuresFinal: () => allFailuresFinal };
}

/** Expands `@import` rules while keeping each stylesheet segment tagged with
 *  its own path so `url()` media can resolve against it in the media pass. */
async function expandCssImports(
  text: string,
  from: string,
  chain: readonly string[],
  escapeDepth: number,
  context: PageContext
): Promise<CssSegment[]> {
  const { load, budget, report } = context;
  const segments: CssSegment[] = [];
  let last = 0;
  for (const match of text.matchAll(CSS_IMPORT)) {
    const ref = cssAddress(match, 1, 4);
    if (ref === null) continue;
    const at = match.index ?? 0;
    if (at > last) segments.push({ text: text.slice(last, at), from });
    last = at + match[0].length;
    if (isExternalReference(ref)) {
      segments.push({ text: match[0], from });
      continue;
    }
    const media = match[6].trim();
    const prefix = media ? `@media ${media}{` : '';
    const suffix = media ? '}' : '';
    const wrapperBytes = escapedBytes(prefix, escapeDepth) + escapedBytes(suffix, escapeDepth);
    const oldBytes = escapedBytes(match[0], escapeDepth);
    const outcome = await load(from, ref, maxRawForText(budget.remaining + oldBytes - wrapperBytes));
    const file = loadedAsset(outcome, report);
    if (!file || chain.includes(file.path)) {
      segments.push({ text: match[0], from });
      continue;
    }
    const importedText = getAssetText(file);
    const delta = wrapperBytes + escapedBytes(importedText, escapeDepth) - oldBytes;
    if (!budget.trySpend(delta)) {
      report(file.path, srcdocLimitReason(), true);
      segments.push({ text: match[0], from });
      continue;
    }
    context.markInlined();
    const nested = await expandCssImports(importedText, file.path, [...chain, file.path], escapeDepth, context);
    if (prefix) segments.push({ text: prefix, from });
    segments.push(...nested);
    if (suffix) segments.push({ text: suffix, from });
  }
  if (last < text.length) segments.push({ text: text.slice(last), from });
  return segments;
}

/** Replaces CSS `url()` references with data URLs within the document budget, and a picture that loads late with the variable the
 *  page's bridge gives it by (drawn as nothing meanwhile). A font whose WOFF2 file is there carries none of its older formats. */
async function inlineCssUrls(
  source: string,
  from: string,
  escapeDepth: number,
  { load, late, budget, report, markInlined }: PageContext
): Promise<string> {
  const unused: TextRange[] = [];
  for (const older of olderFontSources(source)) {
    const font = await load(from, older.address, maxRawForDataUrl(budget.remaining));
    if (font?.kind === 'loaded') unused.push(older);
  }
  const text = withoutRanges(source, unused);
  return replaceAsync(text, text.matchAll(CSS_URL), async (match) => {
    const ref = cssAddress(match, 1);
    if (ref === null) return match[0];
    const reference = await late?.file(ref, from);
    if (reference) return lateStyle(reference);
    const oldBytes = escapedBytes(match[0], escapeDepth);
    const outcome = await load(from, ref, maxRawForDataUrl(budget.remaining + oldBytes));
    const file = loadedAsset(outcome, report);
    if (!file) return match[0];
    const replacement = `url("${getAssetUrl(file)}")`;
    const delta = escapedBytes(replacement, escapeDepth) - oldBytes;
    if (!budget.trySpend(delta)) {
      report(file.path, srcdocLimitReason(), true);
      return match[0];
    }
    markInlined();
    return replacement;
  });
}

type ModuleOutcome =
  | { kind: 'ok'; url: string }
  | { kind: 'over-budget'; path: string; reason: string; maxUrlBytes: number }
  | { kind: 'failed'; path: string; reason: string };

/** Rewrites a module's relative imports to `data:` modules within the document budget. */
function createModuleGraph(
  { loadFile, report, markInlined }: PageContext,
  pagePath: string,
  imports: Record<string, unknown>,
  frameDepth: number
) {
  const modules = new Map<string, ModuleOutcome>();
  const bare = new Map<string, string>();

  /** A bare specifier the import map names as a relative path: kept for the page's import map. */
  const noteBare = (specifier: string): void => {
    const target = mappedSpecifier(imports, specifier);
    const mappedPath = RELATIVE_SPECIFIER.test(target) ? resolvePageReference(pagePath, target) : '';
    if (mappedPath && !bare.has(specifier)) bare.set(specifier, mappedPath);
  };
  const buildModuleUrl = async (
    path: string,
    chain: readonly string[],
    maxUrlBytes: number
  ): Promise<ModuleOutcome> => {
    const cached = modules.get(path);
    if (cached && (cached.kind !== 'over-budget' || maxUrlBytes <= cached.maxUrlBytes)) return cached;
    const maxRawBytes = maxRawForDataUrl(maxUrlBytes);
    const outcome = await loadFile(path, maxRawBytes);
    if (outcome.kind !== 'loaded') {
      if (outcome.kind === 'skipped') return { kind: 'failed', path, reason: '' };
      report(outcome.path, outcome.reason, outcome.final);
      const failed: ModuleOutcome =
        outcome.kind === 'over-budget'
          ? { kind: 'over-budget', path: outcome.path, reason: outcome.reason, maxUrlBytes }
          : { kind: 'failed', path: outcome.path, reason: outcome.reason };
      modules.set(path, failed);
      return failed;
    }
    const rawText = getAssetText(outcome.file);
    let innerUsed = escapedBytes(rawText);
    const rewritten = await replaceAsync(rawText, moduleSpecifiers(rawText), async (match) => {
      const specifier = match[3];
      if (!RELATIVE_SPECIFIER.test(specifier)) {
        noteBare(specifier);
        return match[0];
      }
      const nestedPath = resolvePageReference(outcome.file.path, specifier);
      if (!nestedPath) {
        report(specifier, containmentReason(), true);
        return match[0];
      }
      if (chain.includes(nestedPath) || nestedPath === path) return match[0];
      const oldSpecBytes = escapedBytes(specifier);
      const innerAvail = Math.max(0, maxRawBytes - innerUsed) + oldSpecBytes;
      const resolved = await buildModuleUrl(nestedPath, [...chain, path], innerAvail);
      if (resolved.kind !== 'ok') return match[0];
      const delta = escapedBytes(resolved.url) - oldSpecBytes;
      if (innerUsed + delta > maxRawBytes) {
        report(nestedPath, srcdocLimitReason(), true);
        return match[0];
      }
      innerUsed += delta;
      return `${match[1]}${match[2]}${resolved.url}${match[2]}`;
    });
    const url = textDataUrl(rewritten, 'text/javascript');
    if (escapedBytes(url) > maxUrlBytes) {
      report(path, srcdocLimitReason(), true);
      const over: ModuleOutcome = { kind: 'over-budget', path, reason: srcdocLimitReason(), maxUrlBytes };
      modules.set(path, over);
      return over;
    }
    const ok: ModuleOutcome = { kind: 'ok', url };
    modules.set(path, ok);
    return ok;
  };

  const rewriteTopLevel = (
    source: string,
    from: string,
    chain: readonly string[],
    budget: DocumentBudget
  ): Promise<string> =>
    replaceAsync(source, moduleSpecifiers(source), async (match) => {
      const specifier = match[3];
      if (!RELATIVE_SPECIFIER.test(specifier)) {
        noteBare(specifier);
        return match[0];
      }
      const path = resolvePageReference(from, specifier);
      const refused = `${match[1]}${match[2]}${BROKEN_MEDIA}${match[2]}`;
      if (!path) {
        report(specifier, containmentReason(), true);
        return refused;
      }
      if (chain.includes(path)) return refused;
      const oldSpecBytes = escapedBytes(specifier, frameDepth);
      const resolved = await buildModuleUrl(path, chain, budget.remaining + oldSpecBytes);
      if (resolved.kind !== 'ok') return refused;
      const delta = escapedBytes(resolved.url, frameDepth) - oldSpecBytes;
      if (!budget.trySpend(delta)) {
        report(path, srcdocLimitReason(), true);
        return refused;
      }
      markInlined();
      return `${match[1]}${match[2]}${resolved.url}${match[2]}`;
    });

  return { rewriteTopLevel, bare, buildModuleUrl };
}

async function inlineStylesheets(node: FrameNode, page: PageContext): Promise<void> {
  const links = Array.from(node.doc.querySelectorAll('link[href]'));
  const existingStyles = Array.from(node.doc.querySelectorAll('style'));

  for (const link of links) {
    if (!/\bstylesheet\b/i.test(link.getAttribute('rel') || '')) continue;
    const context = page.of(link);
    const { load, budget, report, markInlined } = context;
    const media = link.getAttribute('media');
    const style = node.doc.createElement('style');
    if (media) style.setAttribute('media', media);
    const wrapperBytes = escapedBytes(style.outerHTML, node.frameDepth);
    const oldLinkBytes = escapedBytes(link.outerHTML, node.frameDepth);
    const outcome = await load(
      node.pagePath,
      link.getAttribute('href') || '',
      maxRawForText(budget.remaining + oldLinkBytes - wrapperBytes)
    );
    const file = loadedAsset(outcome, report);
    if (!file) continue;
    const rawCss = getAssetText(file);
    const delta = wrapperBytes + escapedBytes(rawCss, node.frameDepth) - oldLinkBytes;
    if (!budget.trySpend(delta)) {
      report(file.path, srcdocLimitReason(), true);
      continue;
    }
    markInlined();
    style.textContent = rawCss;
    link.replaceWith(style);
    const segments = /@import/i.test(rawCss)
      ? await expandCssImports(rawCss, file.path, [file.path], node.frameDepth, context)
      : [{ text: rawCss, from: file.path }];
    if (segments.length > 1 || segments[0]?.text !== rawCss) {
      style.textContent = segments.map((segment) => segment.text).join('');
    }
    if (segments.some((segment) => /url\(/i.test(segment.text))) queueCssUrls(node, style, segments, context);
  }

  for (const style of existingStyles) {
    const context = page.of(style);
    const raw = style.textContent || '';
    if (/@import/i.test(raw)) {
      const segments = await expandCssImports(raw, node.pagePath, [node.pagePath], node.frameDepth, context);
      style.textContent = segments.map((segment) => segment.text).join('');
      if (segments.some((segment) => /url\(/i.test(segment.text))) queueCssUrls(node, style, segments, context);
    } else if (/url\(/i.test(raw)) {
      queueCssUrls(node, style, [{ text: raw, from: node.pagePath }], context);
    }
  }
}

const isScriptType = (script: Element, type: string): boolean =>
  (script.getAttribute('type') || '').trim().toLowerCase() === type;

/** The page's import map (the first one counts) and its `imports` table. */
function readImportMap(doc: Document) {
  const script = Array.from(doc.querySelectorAll('script:not([src])')).find((candidate) =>
    isScriptType(candidate, 'importmap')
  );
  let map: Record<string, unknown> = {};
  try {
    const parsed: unknown = JSON.parse(script?.textContent || '{}');
    if (parsed && typeof parsed === 'object' && !Array.isArray(parsed)) map = parsed as Record<string, unknown>;
  } catch {
    map = {};
  }
  const imports =
    map.imports && typeof map.imports === 'object' && !Array.isArray(map.imports)
      ? (map.imports as Record<string, unknown>)
      : {};
  return { script, map, imports };
}

/** An import map with every file of the page it still names a broken one. */
function refuseMappedFiles(map: Record<string, unknown>): Record<string, unknown> {
  const refuse = (table: unknown): unknown =>
    table && typeof table === 'object' && !Array.isArray(table)
      ? Object.fromEntries(
          Object.entries(table).map(([name, address]) => [
            name,
            typeof address === 'string' && !isExternalReference(address) ? BROKEN_MEDIA : address,
          ])
        )
      : table;
  const next = { ...map };
  if (map.imports) next.imports = refuse(map.imports);
  if (map.scopes && typeof map.scopes === 'object' && !Array.isArray(map.scopes))
    next.scopes = Object.fromEntries(Object.entries(map.scopes).map(([scope, table]) => [scope, refuse(table)]));
  return next;
}

async function inlineScripts(node: FrameNode, context: PageContext): Promise<void> {
  const { load, report, markInlined } = context;
  const importMap = readImportMap(node.doc);
  const modules = createModuleGraph(context, node.pagePath, importMap.imports, node.frameDepth);

  for (const script of Array.from(node.doc.querySelectorAll('script'))) {
    const isModule = isScriptType(script, 'module');
    const { budget } = context.of(script);
    if (script.hasAttribute('src')) {
      const rawSrc = script.getAttribute('src') || '';
      if (!isModule && script.hasAttribute('defer')) {
        // Inline text ignores `defer` and would run before the document it waits for.
        const oldSrcBytes = escapedBytes(rawSrc, node.frameDepth + 1);
        const outcome = await load(node.pagePath, rawSrc, maxRawForDataUrl(budget.remaining + oldSrcBytes));
        const file = loadedAsset(outcome, report);
        if (!file) continue;
        const url = textDataUrl(getAssetText(file), 'text/javascript');
        const delta = escapedBytes(url, node.frameDepth + 1) - oldSrcBytes;
        if (!budget.trySpend(delta)) {
          report(file.path, srcdocLimitReason(), true);
          continue;
        }
        markInlined();
        script.setAttribute('src', url);
        continue;
      }
      const oldText = script.textContent || '';
      const oldBytes = attrBytes('src', rawSrc, node.frameDepth) + escapedBytes(oldText, node.frameDepth);
      const outcome = await load(node.pagePath, rawSrc, maxRawForText(budget.remaining + oldBytes));
      const file = loadedAsset(outcome, report);
      if (!file) continue;
      const rawText = getAssetText(file);
      const baseText = inertScriptText(rawText);
      const baseDelta = escapedBytes(baseText, node.frameDepth) - oldBytes;
      if (!budget.trySpend(baseDelta)) {
        report(file.path, srcdocLimitReason(), true);
        continue;
      }
      markInlined();
      script.removeAttribute('src');
      script.textContent = baseText;
      if (isModule) {
        const rewritten = await modules.rewriteTopLevel(rawText, file.path, [file.path], budget);
        script.textContent = inertScriptText(rewritten);
      }
    } else if (isModule) {
      const rawText = script.textContent || '';
      const rewritten = await modules.rewriteTopLevel(rawText, node.pagePath, [node.pagePath], budget);
      script.textContent = inertScriptText(rewritten);
    }
  }

  if (importMap.script) {
    const { budget } = context;
    const currentImports: Record<string, unknown> = { ...importMap.imports };
    let currentText = importMap.script.textContent || '';
    let changed = false;
    for (const [name, path] of modules.bare) {
      const probe = inertScriptText(JSON.stringify({ ...importMap.map, imports: { ...currentImports, [name]: '' } }));
      const overhead = Math.max(0, escapedBytes(probe, node.frameDepth) - escapedBytes(currentText, node.frameDepth));
      const resolved = await modules.buildModuleUrl(path, [], Math.max(0, budget.remaining - overhead));
      if (resolved.kind !== 'ok') continue;
      const nextImports = { ...currentImports, [name]: resolved.url };
      const nextText = inertScriptText(JSON.stringify({ ...importMap.map, imports: nextImports }));
      const delta = escapedBytes(nextText, node.frameDepth) - escapedBytes(currentText, node.frameDepth);
      if (!budget.trySpend(delta)) {
        report(path, srcdocLimitReason(), true);
        continue;
      }
      markInlined();
      currentImports[name] = resolved.url;
      currentText = nextText;
      changed = true;
    }
    const refused = refuseMappedFiles({ ...importMap.map, ...(changed ? { imports: currentImports } : {}) });
    if (changed || JSON.stringify(refused) !== JSON.stringify(importMap.map))
      importMap.script.textContent = inertScriptText(JSON.stringify(refused));
  }
}

async function inlineFrames(node: FrameNode, chain: readonly string[], page: PageContext): Promise<void> {
  for (const frame of Array.from(node.doc.querySelectorAll('iframe[src]'))) {
    const context = page.of(frame);
    const { load, budget, report, markInlined, framed } = context;
    const raw = frame.getAttribute('src') || '';
    if (isExternalReference(raw)) continue;
    const oldSrcAttrBytes = attrBytes('src', raw, node.frameDepth);
    const outcome = await load(node.pagePath, raw, maxRawForText(budget.remaining + oldSrcAttrBytes), (mime) =>
      /html/i.test(mime)
    );
    const file = loadedAsset(outcome, report);
    // What the page has no room for is not left to its bridge either.
    if (outcome?.kind === 'over-budget') frame.setAttribute('src', BROKEN_MEDIA);
    if (!file || !/html/i.test(file.mime) || chain.includes(file.path)) continue;
    const innerDoc = new DOMParser().parseFromString(
      framed ? withFramedPageBridge(getAssetText(file), file.path, raw) : getAssetText(file),
      'text/html'
    );
    const initialInnerHtml = serializeDocument(innerDoc);
    const delta =
      attrBytes('srcdoc', initialInnerHtml, node.frameDepth) +
      existingAttrAngleExtra(innerDoc, node.frameDepth + 1) +
      (framed ? attrBytes(FRAME_BUILT_ATTRIBUTE, '', node.frameDepth) : -oldSrcAttrBytes);
    if (!budget.trySpend(delta)) {
      report(file.path, srcdocLimitReason(), true);
      frame.setAttribute('src', BROKEN_MEDIA);
      continue;
    }
    markInlined();
    const childNode: FrameNode = {
      doc: innerDoc,
      pagePath: file.path,
      frameDepth: node.frameDepth + 1,
      pendingCss: [],
      children: [],
    };
    node.children.push({ frame, node: childNode });
    await inlineStructureAndBehaviour(childNode, [...chain, file.path], context);
  }
}

async function inlineStructureAndBehaviour(
  node: FrameNode,
  chain: readonly string[],
  context: PageContext
): Promise<void> {
  await inlineStylesheets(node, context);
  await inlineScripts(node, context);
  await inlineFrames(node, chain, context);
}

/** Leaves the attribute `name` of `element` to the page's bridge: `value` with its late references in place of addresses. */
function leaveAttribute(element: Element, name: string, value: string): void {
  const left = JSON.parse(element.getAttribute(LATE_ATTRIBUTES_ATTRIBUTE) || '{}') as Record<string, string>;
  element.setAttribute(LATE_ATTRIBUTES_ATTRIBUTE, JSON.stringify({ ...left, [name]: value }));
  element.removeAttribute(name);
}

async function inlineAttrMedia(
  element: Element,
  attrName: string,
  pagePath: string,
  frameDepth: number,
  { load, late, budget, report, markInlined }: PageContext
): Promise<void> {
  const raw = element.getAttribute(attrName) || '';
  const oldBytes = escapedBytes(raw, frameDepth + 1);
  const outcome = await load(pagePath, raw, maxRawForDataUrl(budget.remaining + oldBytes));
  const left = outcome?.kind === 'over-budget' && (await late?.file(raw, pagePath));
  if (left) {
    leaveAttribute(element, attrName, left);
    return;
  }
  const file = loadedAsset(outcome, report);
  if (!file) return;
  const url = getAssetUrl(file);
  const delta = escapedBytes(url, frameDepth + 1) - oldBytes;
  if (!budget.trySpend(delta)) {
    report(file.path, srcdocLimitReason(), true);
    return;
  }
  markInlined();
  element.setAttribute(attrName, url);
}

async function inlineMediaTree(node: FrameNode, context: PageContext): Promise<void> {
  const { load, report, markInlined } = context;

  for (const pending of node.pendingCss) {
    const out: string[] = [];
    for (const segment of pending.segments) {
      out.push(
        /url\(/i.test(segment.text)
          ? await inlineCssUrls(segment.text, segment.from, pending.escapeDepth, pending.context)
          : segment.text
      );
    }
    pending.apply(out.join(''));
  }

  for (const element of Array.from(node.doc.querySelectorAll('[style]'))) {
    const value = element.getAttribute('style') || '';
    if (!/url\(/i.test(value)) continue;
    const updated = await inlineCssUrls(value, node.pagePath, node.frameDepth + 1, context.of(element));
    if (updated !== value) element.setAttribute('style', updated);
  }

  for (const element of Array.from(node.doc.querySelectorAll(MEDIA_SOURCES))) {
    const own = context.of(element);
    // A frame asks for its files through the page's bridge as the page does.
    const late =
      (node.frameDepth === 0 || own.framed) && loadsLate(element) && (await own.late?.media(element, node.pagePath));
    if (!late) await inlineAttrMedia(element, 'src', node.pagePath, node.frameDepth, own);
  }

  const pictures: Array<[element: Element, name: string]> = [
    ...Array.from(node.doc.querySelectorAll('svg image'), (image): [Element, string] => [
      image,
      image.hasAttribute('href') ? 'href' : 'xlink:href',
    ]),
    ...Array.from(node.doc.querySelectorAll('video[poster]'), (video): [Element, string] => [video, 'poster']),
  ];
  for (const [element, name] of pictures) {
    const own = context.of(element);
    const reference = await own.late?.file(element.getAttribute(name) || '', node.pagePath);
    if (reference) leaveAttribute(element, name, reference);
    else await inlineAttrMedia(element, name, node.pagePath, node.frameDepth, own);
  }

  const attrDepth = node.frameDepth + 1;
  for (const element of Array.from(node.doc.querySelectorAll('img[srcset], source[srcset]'))) {
    const { budget } = context.of(element);
    const raw = element.getAttribute('srcset') || '';
    const candidates = parseSrcset(raw);
    const urls = candidates.map((candidate) => candidate.url);
    const format = () =>
      candidates
        .map((candidate, index) => (candidate.descriptor ? `${urls[index]} ${candidate.descriptor}` : urls[index]))
        .join(', ');
    let currentBytes = escapedBytes(raw, attrDepth);
    let changed = false;
    let isLeft = false;
    for (let index = 0; index < candidates.length; index += 1) {
      const candidate = candidates[index];
      const oldUrlBytes = escapedBytes(candidate.url, attrDepth);
      const normExtra = changed ? 0 : Math.max(0, escapedBytes(format(), attrDepth) - currentBytes);
      const outcome = await load(
        node.pagePath,
        candidate.url,
        maxRawForDataUrl(budget.remaining + oldUrlBytes - normExtra)
      );
      const left = outcome?.kind === 'over-budget' && (await context.late?.file(candidate.url, node.pagePath));
      if (left) {
        urls[index] = left;
        isLeft = true;
        continue;
      }
      const file = loadedAsset(outcome, report);
      if (!file) continue;
      const nextUrl = getAssetUrl(file);
      const delta = normExtra + escapedBytes(nextUrl, attrDepth) - oldUrlBytes;
      if (!budget.trySpend(delta)) {
        report(file.path, srcdocLimitReason(), true);
        continue;
      }
      markInlined();
      urls[index] = nextUrl;
      currentBytes += delta;
      changed = true;
    }
    if (isLeft) leaveAttribute(element, 'srcset', refuseSrcsetFiles(format()));
    else if (changed) element.setAttribute('srcset', format());
  }

  for (const { frame, node: child } of node.children) {
    await inlineMediaTree(child, context.of(frame));
  }
}

/** Cuts `doc`, parsed from the beginning of a page's text, back to its last whole element, and says how many of its elements
 *  are still open there: what follows only adds to them. Null when nothing of its body is whole yet, or when what comes later
 *  may still change what is there (an import map names what later scripts import). */
function cutOpenEnd(doc: Document): number | null {
  if (Array.from(doc.querySelectorAll('script')).some((script) => isScriptType(script, 'importmap'))) return null;
  let last: Node = doc.documentElement;
  while (last.lastChild) last = last.lastChild;
  // The text of a script or style is cut with its element.
  const unread = last.parentElement?.closest('script, style, textarea, title, template, svg, math, select') ?? last;
  let open = unread.parentNode;
  unread.parentNode?.removeChild(unread);
  if (!doc.body?.contains(open) || !doc.body.firstChild) return null;
  let depth = 0;
  for (; open && open !== doc; open = open.parentNode) depth += 1;
  return depth;
}

/** `html` without the end tags of the `open` elements it ends in. */
function withoutEndTags(html: string, open: number): string {
  let end = html.length;
  for (let index = 0; index < open; index += 1) end = html.lastIndexOf('</', end - 1);
  return html.slice(0, end);
}

const REFUSED_CSS_URL = `url("${BROKEN_MEDIA}")`;

const refuseCssFiles = (css: string): string =>
  css.replace(CSS_ADDRESS, (piece: string, ...groups: (string | undefined)[]) => {
    const [, , , rule = ''] = groups;
    const address = cssAddress(groups, 0, 4);
    return !address || isExternalReference(address) ? piece : `${rule}${REFUSED_CSS_URL}`;
  });

const refuseSrcsetFiles = (srcset: string): string => {
  const candidates = parseSrcset(srcset);
  if (candidates.every(({ url }) => isExternalReference(url))) return srcset;
  return candidates
    .map(({ url, descriptor }) => `${isExternalReference(url) ? url : BROKEN_MEDIA} ${descriptor}`.trim())
    .join(', ');
};

/** Leaves the frames under `root` that name a file, and are not `built` from it, to the page fetch bridge: those of its
 *  templates too, which a script puts in the page later. */
function leaveFrames(root: ParentNode, built: ReadonlySet<Element>): void {
  for (const frame of Array.from(root.querySelectorAll('iframe[src]:not([srcdoc])')))
    if (!built.has(frame) && !isExternalReference(frame.getAttribute('src') || ''))
      frame.setAttribute('srcdoc', FRAME_LOADER);
  for (const template of Array.from(root.querySelectorAll('template'))) leaveFrames(template.content, built);
}

/** Makes every file of the page still named in `doc`, because it is not there or did not fit, a broken one: its own address
 *  would be asked of the server the app came from. Links a person taps stay, and so do the addresses of `framed` frames, whose
 *  srcdoc goes before them. */
function refuseFiles(doc: Document, bridged: boolean, framed: boolean): void {
  const change = (element: Element, name: string, refuse: (value: string) => string): void => {
    const value = element.getAttribute(name);
    const next = value === null ? value : refuse(value);
    if (next !== null && next !== value) element.setAttribute(name, next);
  };
  const refuseAddress = (value: string): string => (isExternalReference(value) ? value : BROKEN_MEDIA);
  for (const style of Array.from(doc.querySelectorAll('style'))) {
    const css = style.textContent || '';
    const next = refuseCssFiles(css);
    if (next !== css) style.textContent = next;
  }
  for (const element of Array.from(doc.querySelectorAll('[style]'))) change(element, 'style', refuseCssFiles);
  for (const element of Array.from(doc.querySelectorAll('[srcset], [imagesrcset]'))) {
    change(element, 'srcset', refuseSrcsetFiles);
    change(element, 'imagesrcset', refuseSrcsetFiles);
  }
  for (const element of Array.from(doc.querySelectorAll('[src], [poster], [background], object[data], link[href]'))) {
    const src = element.getAttribute('src') || '';
    if (bridged && element.matches('img, audio, video, source') && !isExternalReference(src)) {
      element.removeAttribute('src');
      element.setAttribute(LATE_MEDIA_ATTRIBUTE, src);
    }
    const loadsCode = element.localName === 'script' ? 'src' : 'href';
    if (element.matches('script, link') && !isExternalReference(element.getAttribute(loadsCode) || ''))
      element.setAttribute('integrity', REFUSED_INTEGRITY);
    if (framed && element.localName === 'iframe') continue;
    for (const name of ['src', 'poster', 'background', 'data', 'href']) change(element, name, refuseAddress);
  }
  for (const element of Array.from(doc.querySelectorAll('svg *'))) {
    for (const name of element.localName === 'a' ? [] : ['href', 'xlink:href']) change(element, name, refuseAddress);
    for (const name of element.getAttributeNames())
      if (/url\(/i.test(element.getAttribute(name) || '')) change(element, name, refuseCssFiles);
  }
  for (const frame of Array.from(doc.querySelectorAll('iframe[srcdoc]'))) {
    const inner = new DOMParser().parseFromString(frame.getAttribute('srcdoc') || '', 'text/html');
    const before = serializeDocument(inner);
    refuseFiles(inner, false, false);
    const after = serializeDocument(inner);
    if (after !== before) frame.setAttribute('srcdoc', after);
  }
}

function commitFrames(node: FrameNode, bridged: boolean, framed: boolean): void {
  if (framed) leaveFrames(node.doc, new Set(node.children.map(({ frame }) => frame)));
  refuseFiles(node.doc, bridged, framed);
  for (const { frame, node: child } of node.children) {
    commitFrames(child, false, framed);
    frame.setAttribute('srcdoc', serializeDocument(child.doc));
    if (framed) frame.setAttribute(FRAME_BUILT_ATTRIBUTE, '');
    else frame.removeAttribute('src');
  }
}

export type BuildPage = (options?: Omit<BuildPageSrcdocOptions, 'onFailure'>) => Promise<BuildPageSrcdocResult>;

/** Builds the self-contained document for `relPath`, its start and the whole of it from the same files, each read once and
 *  each failure reported once. */
export function createPageBuilder(
  call: Call,
  projectPath: string,
  relPath: string,
  accessToken: string | null,
  onFailure?: BuildPageSrcdocOptions['onFailure']
): BuildPage {
  const source = createBuildSource(createAssetLoader(call, projectPath, accessToken), onFailure);
  const readPage = async (): Promise<string> => {
    const target: [string, string, string | null] = [projectPath, relPath, accessToken];
    const { parts } = await readRemoteFile(call, target, REMOTE_PREVIEW_MAX_BYTES).catch(translateRangeError);
    return new TextDecoder().decode(concat(parts));
  };
  let start: StartGrants | null = null;
  return async (options = {}) => {
    const text = options.main ?? (await readPage());
    const { granted, ...built } = await buildPage(source, relPath, text, options, start);
    start = granted;
    return built;
  };
}

/** The document a frame shows a picture or a text by, as a browser makes one; null for a file of another kind. */
function fileDocument(file: PageAsset): string | null {
  const kind = file.mime.split('/', 1)[0].toLowerCase();
  if (kind === 'image') return `<!doctype html><body style="margin:0"><img alt="" src="${getAssetUrl(file)}">`;
  if (kind !== 'text' && !/json|xml|javascript/i.test(file.mime)) return null;
  const text = getAssetText(file).replace(/&/g, '&amp;').replace(/</g, '&lt;');
  return `<!doctype html><pre style="white-space:pre-wrap;overflow-wrap:anywhere">${text}</pre>`;
}

type PartBuild = NonNullable<VisualizePaneSource['build']>;

/** Builds what the scripts of a shown page add to it by address (`VisualizePaneSource.build`): the file at `path`, asked for by
 *  `address`. All that one of these builds is built from the same files, each read once and told to `onRead`, and holds no
 *  more together than a page may. */
export function createPartBuilder(
  call: Call,
  onRead: (file: { path: string; parts: Uint8Array[]; mime: string }) => void,
  late?: LateLoading
) {
  const loadFile = createAssetLoader(call, '', null, onRead);
  const budget = createDocumentBudget(0, REMOTE_PREVIEW_MAX_BYTES);
  const spend = (bytes: number): void => {
    if (!budget.trySpend(bytes)) throw new Error(srcdocLimitReason());
  };
  return async (
    path: string,
    address: string,
    as: Parameters<PartBuild>[1],
    signal: AbortSignal
  ): ReturnType<PartBuild> => {
    const failures: VisualizeResourceFailure[] = [];
    const source = createBuildSource(
      async (...asked) => {
        signal.throwIfAborted();
        return untilAborted(loadFile(...asked), signal);
      },
      (failure) => failures.push(failure)
    );
    const outcome = await source.loadFile(path, maxRawForText(budget.remaining));
    if (outcome.kind !== 'loaded') throw new Error(outcome.kind === 'skipped' ? containmentReason() : outcome.reason);
    const { file } = outcome;
    const built = (text: string, mime: string) => ({ bytes: encoder.encode(text), mime, failures });
    if (as === 'frame' && /html/i.test(file.mime)) {
      const text = withFramedPageBridge(getAssetText(file), path, address);
      const { html } = await buildPage(source, path, text, { bridged: true, framed: true, late }, null, budget);
      return built(html, 'text/html');
    }
    if (as === 'frame') {
      const text = fileDocument(file);
      if (text === null) throw new Error('This file type does not support an in-app preview.');
      spend(escapedBytes(text));
      return built(text, 'text/html');
    }
    const context: PageContext = { ...source, budget, markInlined: () => {}, late, framed: false, of: () => context };
    const text = getAssetText(file);
    spend(escapedBytes(text));
    if (as === 'module') {
      const modules = createModuleGraph(context, path, {}, 0);
      return built(await modules.rewriteTopLevel(text, path, [path], budget), 'text/javascript');
    }
    const css: string[] = [];
    for (const segment of await expandCssImports(text, path, [path], 0, context))
      css.push(await inlineCssUrls(segment.text, segment.from, 0, context));
    return built(refuseCssFiles(css.join('')), 'text/css');
  };
}

/** Builds a self-contained HTML document for `relPath` along with cacheability
 *  metadata (whether any sibling was inlined and whether all failures are final). */
export function buildPageSrcdocDetailed(
  call: Call,
  projectPath: string,
  relPath: string,
  accessToken: string | null,
  { onFailure, ...options }: BuildPageSrcdocOptions = {}
): Promise<BuildPageSrcdocResult> {
  return createPageBuilder(call, projectPath, relPath, accessToken, onFailure)(options);
}

/** `shared`: the limit the page's bytes come out of, when it is not the page's alone. */
async function buildPage(
  { load, loadFile, report, isAllFailuresFinal }: BuildSource,
  relPath: string,
  text: string,
  options: Omit<BuildPageSrcdocOptions, 'onFailure'>,
  start: StartGrants | null,
  shared?: DocumentBudget
): Promise<BuildPageSrcdocResult & { granted: StartGrants | null }> {
  const notYet = { html: '', inlinedSibling: false, allFailuresFinal: true, granted: null };
  const rootDoc = new DOMParser().parseFromString(text, 'text/html');
  const initialBytes = escapedBytes(serializeDocument(rootDoc)) + existingAttrAngleExtra(rootDoc, 0);
  const open = options.start ? cutOpenEnd(rootDoc) : 0;
  if (open === null) return notYet;
  if (shared && !shared.trySpend(initialBytes)) throw new Error(srcdocLimitReason());
  const all = rootDoc.getElementsByTagName('*');
  const elements = all.length;
  const shown = new Set(Array.from({ length: Math.min(start?.elements ?? 0, elements) }, (_, index) => all[index]));
  const omittedBytes = options.onDocument?.(rootDoc) || 0;
  const budget =
    shared ?? createDocumentBudget(initialBytes + omittedBytes + (start?.bytes ?? 0), REMOTE_PREVIEW_MAX_BYTES);
  const room = budget.remaining;
  let inlinedSibling = false;
  let isFull = false;
  const context: PageContext = {
    load,
    loadFile,
    budget,
    report: (reference, reason, isFinal) => {
      if (options.start && reason === srcdocLimitReason()) isFull = true;
      else report(reference, reason, isFinal);
    },
    markInlined: () => {
      inlinedSibling = true;
    },
    late: options.late,
    framed: options.framed === true,
    of: (element) => (shown.has(element) ? granted : context),
  };
  // `budget` holds what the start took from the beginning.
  const granted: PageContext = {
    ...context,
    budget: { remaining: REMOTE_PREVIEW_MAX_BYTES, trySpend: () => true },
    of: () => granted,
  };
  const rootNode: FrameNode = {
    doc: rootDoc,
    pagePath: relPath,
    frameDepth: 0,
    pendingCss: [],
    children: [],
  };

  await inlineStructureAndBehaviour(rootNode, [relPath], context);
  await inlineMediaTree(rootNode, context);
  // Which files a full page goes without shows only in the whole of it.
  if (isFull) return notYet;
  commitFrames(rootNode, options.bridged === true, options.framed === true);
  return {
    html: withoutEndTags(serializeDocument(rootNode.doc), open),
    inlinedSibling,
    allFailuresFinal: isAllFailuresFinal(),
    granted: options.start ? { bytes: room - budget.remaining, elements } : null,
  };
}

/** A self-contained HTML document for `relPath`: stylesheets (with their
 *  `@import`s, fonts and `url()` images), scripts (module imports included),
 *  media, `srcset`, posters and nested frame pages it references by relative
 *  path are inlined through the same RPC within `REMOTE_PREVIEW_MAX_BYTES`
 *  measured on the built document. Structure and behaviour files take the
 *  budget before media so large assets never starve CSS or scripts. */
export async function buildPageSrcdoc(
  call: Call,
  projectPath: string,
  relPath: string,
  accessToken: string | null,
  options: BuildPageSrcdocOptions = {}
): Promise<string> {
  return (await buildPageSrcdocDetailed(call, projectPath, relPath, accessToken, options)).html;
}
