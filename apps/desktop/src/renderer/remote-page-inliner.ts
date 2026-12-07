import type { VisualizeResourceFailure } from '../shared/visualize';
import { t } from './i18n';
import { createResourceFailureReporter, resolvePageReference, resourceFailureReason } from './page-fetch-bridge';
import {
  concat,
  readRemoteFile,
  REMOTE_PREVIEW_MAX_BYTES,
  RemoteFileChangedError,
  RemoteFileMimeRejectedError,
  RemoteFileTooLargeError,
  type Call,
} from './remote-file-range';
import { mappedSpecifier, moduleSpecifiers, RELATIVE_SPECIFIER } from './remote-page-module-specifiers';

export { resolvePageReference } from './page-fetch-bridge';

const EXTERNAL_REFERENCE = /^(?:[a-z][a-z0-9+.-]*:|\/\/|#)/i;
const CSS_IMPORT = /@import\s+(?:url\(\s*)?(?:"([^"]+)"|'([^']+)'|([^"')\s;]+))\s*\)?\s*([^;]*);/gi;
const CSS_URL = /url\(\s*(?:"([^"]+)"|'([^']+)'|([^"')\s]+))\s*\)/gi;

const srcdocLimitReason = (): string => t('The page and its files exceed the 64 MiB a remote view can hold.');
const containmentReason = (): string => t('The page may only read its own project files.');

const encoder = new TextEncoder();

interface BuildPageSrcdocOptions {
  /** Called once per undeliverable sibling resource so the viewer can tell the
   *  user which resource failed and why instead of dropping it silently. */
  onFailure?: (failure: VisualizeResourceFailure) => void;
}

interface BuildPageSrcdocResult {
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

interface CssSegment {
  text: string;
  from: string;
}

interface PendingCssUrls {
  segments: CssSegment[];
  escapeDepth: number;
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

/** The URL and descriptor of each `srcset` candidate (HTML's parsing rules:
 *  a URL runs to whitespace; a trailing comma ends the candidate). */
function parseSrcset(value: string): { url: string; descriptor: string }[] {
  const out: { url: string; descriptor: string }[] = [];
  let at = 0;
  while (at < value.length) {
    while (at < value.length && /[\s,]/.test(value[at])) at += 1;
    if (at >= value.length) break;
    let end = at;
    while (end < value.length && !/\s/.test(value[end])) end += 1;
    let url = value.slice(at, end);
    at = end;
    let descriptor = '';
    if (url.endsWith(',')) {
      url = url.replace(/,+$/, '');
    } else {
      const comma = value.indexOf(',', at);
      descriptor = value.slice(at, comma < 0 ? value.length : comma).trim();
      at = comma < 0 ? value.length : comma + 1;
    }
    out.push({ url, descriptor });
  }
  return out;
}

const inertScriptText = (text: string): string => text.replace(/<\/(script)/gi, '<\\/$1');

/** Reads each project file at most once while bounding individual reads to the
 *  remaining document byte budget. */
function createAssetLoader(
  call: Call,
  projectPath: string,
  accessToken: string | null,
  onFailure?: (failure: VisualizeResourceFailure) => void
) {
  const files = new Map<string, Exclude<AssetOutcome, { kind: 'skipped' }>>();
  const nonHtml = new Set<string>();
  const emitFailure = createResourceFailureReporter(onFailure);
  let allFailuresFinal = true;
  const report = (reference: string, reason: string, isFinal = true): void => {
    if (!isFinal) allFailuresFinal = false;
    emitFailure(reference, reason);
  };
  const loadFile = async (
    path: string,
    maxBytes: number,
    acceptMime?: (mime: string) => boolean
  ): Promise<AssetOutcome> => {
    if (acceptMime && nonHtml.has(path)) return { kind: 'skipped' };
    const cached = files.get(path);
    if (cached && (cached.kind !== 'over-budget' || maxBytes <= cached.maxBytes)) {
      if (acceptMime && cached.kind === 'loaded' && !acceptMime(cached.file.mime)) return { kind: 'skipped' };
      return cached;
    }
    if (maxBytes < 0) return { kind: 'over-budget', path, reason: srcdocLimitReason(), maxBytes, final: true };
    try {
      const file = await readRemoteFile(
        call,
        [projectPath, path, accessToken],
        maxBytes,
        acceptMime ? { acceptMime } : undefined
      );
      const outcome: Exclude<AssetOutcome, { kind: 'skipped' }> = { kind: 'loaded', file: { ...file, path } };
      files.set(path, outcome);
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
    const at = match.index ?? 0;
    if (at > last) segments.push({ text: text.slice(last, at), from });
    last = at + match[0].length;
    const ref = match[1] ?? match[2] ?? match[3] ?? '';
    if (isExternalReference(ref)) {
      segments.push({ text: match[0], from });
      continue;
    }
    const media = match[4].trim();
    const prefix = media ? `@media ${media}{` : '';
    const suffix = media ? '}' : '';
    const wrapperBytes = escapedBytes(prefix, escapeDepth) + escapedBytes(suffix, escapeDepth);
    const oldBytes = escapedBytes(match[0], escapeDepth);
    const outcome = await load(from, ref, maxRawForText(budget.remaining + oldBytes - wrapperBytes));
    if (!outcome || outcome.kind === 'skipped') {
      segments.push({ text: match[0], from });
      continue;
    }
    if (outcome.kind !== 'loaded') {
      report(outcome.path, outcome.reason, outcome.final);
      segments.push({ text: match[0], from });
      continue;
    }
    if (chain.includes(outcome.file.path)) {
      segments.push({ text: match[0], from });
      continue;
    }
    const importedText = getAssetText(outcome.file);
    const delta = wrapperBytes + escapedBytes(importedText, escapeDepth) - oldBytes;
    if (!budget.trySpend(delta)) {
      report(outcome.file.path, srcdocLimitReason(), true);
      segments.push({ text: match[0], from });
      continue;
    }
    context.markInlined();
    const nested = await expandCssImports(
      importedText,
      outcome.file.path,
      [...chain, outcome.file.path],
      escapeDepth,
      context
    );
    if (prefix) segments.push({ text: prefix, from });
    segments.push(...nested);
    if (suffix) segments.push({ text: suffix, from });
  }
  if (last < text.length) segments.push({ text: text.slice(last), from });
  return segments;
}

/** Replaces CSS `url()` references with data URLs within the document budget. */
function inlineCssUrls(
  text: string,
  from: string,
  escapeDepth: number,
  { load, budget, report, markInlined }: PageContext
): Promise<string> {
  return replaceAsync(text, text.matchAll(CSS_URL), async (match) => {
    const ref = match[1] ?? match[2] ?? match[3] ?? '';
    const oldBytes = escapedBytes(match[0], escapeDepth);
    const outcome = await load(from, ref, maxRawForDataUrl(budget.remaining + oldBytes));
    if (!outcome || outcome.kind === 'skipped') return match[0];
    if (outcome.kind !== 'loaded') {
      report(outcome.path, outcome.reason, outcome.final);
      return match[0];
    }
    const replacement = `url("${getAssetUrl(outcome.file)}")`;
    const delta = escapedBytes(replacement, escapeDepth) - oldBytes;
    if (!budget.trySpend(delta)) {
      report(outcome.file.path, srcdocLimitReason(), true);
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
  { loadFile, budget, report, markInlined }: PageContext,
  pagePath: string,
  imports: Record<string, unknown>,
  frameDepth: number
) {
  const modules = new Map<string, ModuleOutcome>();
  const bare = new Map<string, string>();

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
        const target = mappedSpecifier(imports, specifier);
        const mappedPath = RELATIVE_SPECIFIER.test(target) ? resolvePageReference(pagePath, target) : '';
        if (mappedPath && !bare.has(specifier)) bare.set(specifier, mappedPath);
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

  const rewriteTopLevel = (source: string, from: string, chain: readonly string[]): Promise<string> =>
    replaceAsync(source, moduleSpecifiers(source), async (match) => {
      const specifier = match[3];
      if (!RELATIVE_SPECIFIER.test(specifier)) {
        const target = mappedSpecifier(imports, specifier);
        const mappedPath = RELATIVE_SPECIFIER.test(target) ? resolvePageReference(pagePath, target) : '';
        if (mappedPath && !bare.has(specifier)) bare.set(specifier, mappedPath);
        return match[0];
      }
      const path = resolvePageReference(from, specifier);
      if (!path) {
        report(specifier, containmentReason(), true);
        return match[0];
      }
      if (chain.includes(path)) return match[0];
      const oldSpecBytes = escapedBytes(specifier, frameDepth);
      const resolved = await buildModuleUrl(path, chain, budget.remaining + oldSpecBytes);
      if (resolved.kind !== 'ok') return match[0];
      const delta = escapedBytes(resolved.url, frameDepth) - oldSpecBytes;
      if (!budget.trySpend(delta)) {
        report(path, srcdocLimitReason(), true);
        return match[0];
      }
      markInlined();
      return `${match[1]}${match[2]}${resolved.url}${match[2]}`;
    });

  return { rewriteTopLevel, bare, buildModuleUrl };
}

async function inlineStylesheets(node: FrameNode, context: PageContext): Promise<void> {
  const { load, budget, report, markInlined } = context;
  const links = Array.from(node.doc.querySelectorAll('link[href]'));
  const existingStyles = Array.from(node.doc.querySelectorAll('style'));

  for (const link of links) {
    if (!/\bstylesheet\b/i.test(link.getAttribute('rel') || '')) continue;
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
    if (!outcome || outcome.kind === 'skipped') continue;
    if (outcome.kind !== 'loaded') {
      report(outcome.path, outcome.reason, outcome.final);
      continue;
    }
    const rawCss = getAssetText(outcome.file);
    const delta = wrapperBytes + escapedBytes(rawCss, node.frameDepth) - oldLinkBytes;
    if (!budget.trySpend(delta)) {
      report(outcome.file.path, srcdocLimitReason(), true);
      continue;
    }
    markInlined();
    style.textContent = rawCss;
    link.replaceWith(style);
    const segments = /@import/i.test(rawCss)
      ? await expandCssImports(rawCss, outcome.file.path, [outcome.file.path], node.frameDepth, context)
      : [{ text: rawCss, from: outcome.file.path }];
    if (segments.length > 1 || segments[0]?.text !== rawCss) {
      style.textContent = segments.map((segment) => segment.text).join('');
    }
    if (segments.some((segment) => /url\(/i.test(segment.text))) {
      node.pendingCss.push({
        segments,
        escapeDepth: node.frameDepth,
        apply: (next) => {
          style.textContent = next;
        },
      });
    }
  }

  for (const style of existingStyles) {
    const raw = style.textContent || '';
    if (/@import/i.test(raw)) {
      const segments = await expandCssImports(raw, node.pagePath, [node.pagePath], node.frameDepth, context);
      style.textContent = segments.map((segment) => segment.text).join('');
      if (segments.some((segment) => /url\(/i.test(segment.text))) {
        node.pendingCss.push({
          segments,
          escapeDepth: node.frameDepth,
          apply: (next) => {
            style.textContent = next;
          },
        });
      }
    } else if (/url\(/i.test(raw)) {
      node.pendingCss.push({
        segments: [{ text: raw, from: node.pagePath }],
        escapeDepth: node.frameDepth,
        apply: (next) => {
          style.textContent = next;
        },
      });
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

async function inlineScripts(node: FrameNode, context: PageContext): Promise<void> {
  const { load, budget, report, markInlined } = context;
  const importMap = readImportMap(node.doc);
  const modules = createModuleGraph(context, node.pagePath, importMap.imports, node.frameDepth);

  for (const script of Array.from(node.doc.querySelectorAll('script'))) {
    const isModule = isScriptType(script, 'module');
    if (script.hasAttribute('src')) {
      const rawSrc = script.getAttribute('src') || '';
      if (!isModule && script.hasAttribute('defer')) {
        // Inline text ignores `defer` and would run before the document it waits for.
        const oldSrcBytes = escapedBytes(rawSrc, node.frameDepth + 1);
        const outcome = await load(node.pagePath, rawSrc, maxRawForDataUrl(budget.remaining + oldSrcBytes));
        if (!outcome || outcome.kind === 'skipped') continue;
        if (outcome.kind !== 'loaded') {
          report(outcome.path, outcome.reason, outcome.final);
          continue;
        }
        const url = textDataUrl(getAssetText(outcome.file), 'text/javascript');
        const delta = escapedBytes(url, node.frameDepth + 1) - oldSrcBytes;
        if (!budget.trySpend(delta)) {
          report(outcome.file.path, srcdocLimitReason(), true);
          continue;
        }
        markInlined();
        script.setAttribute('src', url);
        continue;
      }
      const oldText = script.textContent || '';
      const oldBytes = attrBytes('src', rawSrc, node.frameDepth) + escapedBytes(oldText, node.frameDepth);
      const outcome = await load(node.pagePath, rawSrc, maxRawForText(budget.remaining + oldBytes));
      if (!outcome || outcome.kind === 'skipped') continue;
      if (outcome.kind !== 'loaded') {
        report(outcome.path, outcome.reason, outcome.final);
        continue;
      }
      const rawText = getAssetText(outcome.file);
      const baseText = inertScriptText(rawText);
      const baseDelta = escapedBytes(baseText, node.frameDepth) - oldBytes;
      if (!budget.trySpend(baseDelta)) {
        report(outcome.file.path, srcdocLimitReason(), true);
        continue;
      }
      markInlined();
      script.removeAttribute('src');
      script.textContent = baseText;
      if (isModule) {
        const rewritten = await modules.rewriteTopLevel(rawText, outcome.file.path, [outcome.file.path]);
        script.textContent = inertScriptText(rewritten);
      }
    } else if (isModule) {
      const rawText = script.textContent || '';
      const rewritten = await modules.rewriteTopLevel(rawText, node.pagePath, [node.pagePath]);
      script.textContent = inertScriptText(rewritten);
    }
  }

  if (importMap.script && modules.bare.size) {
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
    if (changed) importMap.script.textContent = currentText;
  }
}

async function inlineFrames(node: FrameNode, chain: readonly string[], context: PageContext): Promise<void> {
  const { load, budget, report, markInlined } = context;
  for (const frame of Array.from(node.doc.querySelectorAll('iframe[src]'))) {
    const raw = frame.getAttribute('src') || '';
    if (isExternalReference(raw)) continue;
    const oldSrcAttrBytes = attrBytes('src', raw, node.frameDepth);
    const outcome = await load(node.pagePath, raw, maxRawForText(budget.remaining + oldSrcAttrBytes), (mime) =>
      /html/i.test(mime)
    );
    if (!outcome || outcome.kind === 'skipped') continue;
    if (outcome.kind !== 'loaded') {
      report(outcome.path, outcome.reason, outcome.final);
      continue;
    }
    if (!/html/i.test(outcome.file.mime) || chain.includes(outcome.file.path)) continue;
    const innerDoc = new DOMParser().parseFromString(getAssetText(outcome.file), 'text/html');
    const initialInnerHtml = serializeDocument(innerDoc);
    const delta =
      attrBytes('srcdoc', initialInnerHtml, node.frameDepth) +
      existingAttrAngleExtra(innerDoc, node.frameDepth + 1) -
      oldSrcAttrBytes;
    if (!budget.trySpend(delta)) {
      report(outcome.file.path, srcdocLimitReason(), true);
      continue;
    }
    markInlined();
    const childNode: FrameNode = {
      doc: innerDoc,
      pagePath: outcome.file.path,
      frameDepth: node.frameDepth + 1,
      pendingCss: [],
      children: [],
    };
    node.children.push({ frame, node: childNode });
    await inlineStructureAndBehaviour(childNode, [...chain, outcome.file.path], context);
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

async function inlineAttrMedia(
  element: Element,
  attrName: string,
  pagePath: string,
  frameDepth: number,
  { load, budget, report, markInlined }: PageContext
): Promise<void> {
  const raw = element.getAttribute(attrName) || '';
  const oldBytes = escapedBytes(raw, frameDepth + 1);
  const outcome = await load(pagePath, raw, maxRawForDataUrl(budget.remaining + oldBytes));
  if (!outcome || outcome.kind === 'skipped') return;
  if (outcome.kind !== 'loaded') {
    report(outcome.path, outcome.reason, outcome.final);
    return;
  }
  const url = getAssetUrl(outcome.file);
  const delta = escapedBytes(url, frameDepth + 1) - oldBytes;
  if (!budget.trySpend(delta)) {
    report(outcome.file.path, srcdocLimitReason(), true);
    return;
  }
  markInlined();
  element.setAttribute(attrName, url);
}

async function inlineMediaTree(node: FrameNode, context: PageContext): Promise<void> {
  const { load, budget, report, markInlined } = context;

  for (const pending of node.pendingCss) {
    const out: string[] = [];
    for (const segment of pending.segments) {
      out.push(
        /url\(/i.test(segment.text)
          ? await inlineCssUrls(segment.text, segment.from, pending.escapeDepth, context)
          : segment.text
      );
    }
    pending.apply(out.join(''));
  }

  for (const element of Array.from(node.doc.querySelectorAll('[style]'))) {
    const value = element.getAttribute('style') || '';
    if (!/url\(/i.test(value)) continue;
    const updated = await inlineCssUrls(value, node.pagePath, node.frameDepth + 1, context);
    if (updated !== value) element.setAttribute('style', updated);
  }

  for (const element of Array.from(
    node.doc.querySelectorAll('img[src], source[src], audio[src], video[src], track[src], input[type="image"][src]')
  )) {
    await inlineAttrMedia(element, 'src', node.pagePath, node.frameDepth, context);
  }

  for (const image of Array.from(node.doc.querySelectorAll('svg image'))) {
    const name = image.hasAttribute('href') ? 'href' : 'xlink:href';
    await inlineAttrMedia(image, name, node.pagePath, node.frameDepth, context);
  }

  for (const video of Array.from(node.doc.querySelectorAll('video[poster]'))) {
    await inlineAttrMedia(video, 'poster', node.pagePath, node.frameDepth, context);
  }

  const attrDepth = node.frameDepth + 1;
  for (const element of Array.from(node.doc.querySelectorAll('img[srcset], source[srcset]'))) {
    const raw = element.getAttribute('srcset') || '';
    const candidates = parseSrcset(raw);
    const urls = candidates.map((candidate) => candidate.url);
    const format = () =>
      candidates
        .map((candidate, index) => (candidate.descriptor ? `${urls[index]} ${candidate.descriptor}` : urls[index]))
        .join(', ');
    let currentBytes = escapedBytes(raw, attrDepth);
    let changed = false;
    for (let index = 0; index < candidates.length; index += 1) {
      const candidate = candidates[index];
      const oldUrlBytes = escapedBytes(candidate.url, attrDepth);
      const normExtra = changed ? 0 : Math.max(0, escapedBytes(format(), attrDepth) - currentBytes);
      const outcome = await load(
        node.pagePath,
        candidate.url,
        maxRawForDataUrl(budget.remaining + oldUrlBytes - normExtra)
      );
      if (outcome?.kind === 'loaded') {
        const nextUrl = getAssetUrl(outcome.file);
        const delta = normExtra + escapedBytes(nextUrl, attrDepth) - oldUrlBytes;
        if (budget.trySpend(delta)) {
          markInlined();
          urls[index] = nextUrl;
          currentBytes += delta;
          changed = true;
        } else {
          report(outcome.file.path, srcdocLimitReason(), true);
        }
      } else if (outcome && outcome.kind !== 'skipped') {
        report(outcome.path, outcome.reason, outcome.final);
      }
    }
    if (changed) element.setAttribute('srcset', format());
  }

  for (const { node: child } of node.children) {
    await inlineMediaTree(child, context);
  }
}

function commitFrames(node: FrameNode): void {
  for (const { frame, node: child } of node.children) {
    commitFrames(child);
    frame.setAttribute('srcdoc', serializeDocument(child.doc));
    frame.removeAttribute('src');
  }
}

/** Builds a self-contained HTML document for `relPath` along with cacheability
 *  metadata (whether any sibling was inlined and whether all failures are final). */
export async function buildPageSrcdocDetailed(
  call: Call,
  projectPath: string,
  relPath: string,
  accessToken: string | null,
  options: BuildPageSrcdocOptions = {}
): Promise<BuildPageSrcdocResult> {
  const main = await readRemoteFile(call, [projectPath, relPath, accessToken], REMOTE_PREVIEW_MAX_BYTES).catch(
    (error) => {
      if (error instanceof RemoteFileTooLargeError) {
        throw new RemoteFileTooLargeError(t('This file is too large to preview over remote access.'));
      }
      if (error instanceof RemoteFileChangedError) {
        throw new RemoteFileChangedError(t('This file changed while it was being read.'));
      }
      throw error;
    }
  );
  const rootDoc = new DOMParser().parseFromString(new TextDecoder().decode(concat(main.parts)), 'text/html');
  const initialBytes = escapedBytes(serializeDocument(rootDoc)) + existingAttrAngleExtra(rootDoc, 0);
  const budget = createDocumentBudget(initialBytes, REMOTE_PREVIEW_MAX_BYTES);
  const { load, loadFile, report, isAllFailuresFinal } = createAssetLoader(
    call,
    projectPath,
    accessToken,
    options.onFailure
  );
  let inlinedSibling = false;
  const context: PageContext = {
    load,
    loadFile,
    budget,
    report,
    markInlined: () => {
      inlinedSibling = true;
    },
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
  commitFrames(rootNode);
  return {
    html: serializeDocument(rootNode.doc),
    inlinedSibling,
    allFailuresFinal: isAllFailuresFinal(),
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
