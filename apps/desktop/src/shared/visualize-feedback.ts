/**
 * User → agent feedback from a visualize HTML pane: point-and-comment pins
 * and `data-choice` picks. The page half is plain ES5 text run inside the
 * pane (injected by main on the desktop, inlined into the srcdoc on a paired
 * remote client); it talks to the renderer only by `postMessage` with the
 * `__mixdogVisualize` tag, and redacts secret-looking values (password/token
 * fields, long tokens) before anything leaves the page.
 *
 * Trust: the page script shares its world with the page's own scripts, so
 * every page message is untrusted. A pin starts only from a trusted click on
 * the panel's own Comment layer over the pane: the panel asks the page to
 * describe the element under that point (`pick` with a one-time id) and the
 * note is typed into the panel's own box. The page never creates a pin.
 */

import {
  INSPECT_SHARED_SOURCE,
  type PageInspection,
  VISUALIZE_INSPECT_LIB_SOURCE,
  visualizePageInspection,
} from './visualize-inspect';
import {
  VISUALIZE_ARIA_ROLES,
  VISUALIZE_INPUT_ROLES,
  VISUALIZE_TAG_ROLES,
  type VisualizeElementRole,
  visualizeElementRole,
} from './visualize-comment-kinds';
import { withHeadScript } from './sandbox-storage-shim';
import { MAX_VISUALIZE_TWEAKS_CHARS, type VisualizeTweakOp } from './visualize-tweaks';
import { type VisualizeFeedbackRect, visualizeUnitRect } from './visualize-rect';

export const VISUALIZE_FEEDBACK_TAG = '__mixdogVisualize';
/** Hover, selection and pins share this one pink (panel CSS: --mx-visualize-pin). */
export const VISUALIZE_PIN_COLOR = '#ff3b6b';

// The rectangle helpers live in visualize-rect.ts (the composer store needs
// them without this module's page sources); existing importers keep this path.
export {
  intersectRect,
  rectFromFractions,
  rectOfBox,
  rectToFractions,
  roundRect,
  sameRect,
  spanRect,
  type VisualizeFeedbackRect,
  visualizeUnitRect,
} from './visualize-rect';

/** One element as the page names it: a selector, its kind and a short text. */
export interface VisualizePageNode {
  selector: string;
  role: VisualizeElementRole;
  name: string;
}

/** The element a pick landed on, as the page describes it. `box` is in page
 *  (document) CSS px; `view` and `masks` in the pane's viewport, for the
 *  crop. `masksOverflow`: the page reported more secret fields than can be
 *  masked (or no usable mask list), so no crop may be taken. `path`: its
 *  nearest ancestors, outermost first; `child`: its first visible child. */
export interface VisualizePagePick extends VisualizePageNode {
  html: string;
  styles: Record<string, string>;
  box: VisualizeFeedbackRect;
  view: VisualizeFeedbackRect;
  masks: VisualizeFeedbackRect[];
  masksOverflow: boolean;
  path: VisualizePageNode[];
  child: VisualizePageNode | null;
}

/** Where a dragged area lies in the page: the smallest element whose border
 *  box wholly holds it and holds some of what is on top under it, the area
 *  as fractions (0-1) of that box, and the
 *  element's human path (its ancestors, then itself; empty for body/html).
 *  `seen`: what was on top under the area, the view its mark belongs to;
 *  `seenKey`: the page's name for those very elements while it stays loaded. */
export interface VisualizePageAnchor {
  selector: string;
  rect: VisualizeFeedbackRect;
  path: VisualizePageNode[];
  seen?: string[];
  seenKey?: string;
}

/** What lies in a dragged area of the page: how many elements sit wholly
 *  inside it (outermost only), the secret fields to mask in its crop, and
 *  the element it lies in (null: none holds it). */
export interface VisualizePageMeasure {
  count: number;
  masks: VisualizeFeedbackRect[];
  masksOverflow: boolean;
  anchor: VisualizePageAnchor | null;
}

/** A pin number the page draws: an element pin's on its element while that
 *  element is on top there, or an anchored region's (`region`: its pin id and
 *  its area as fractions of the element's border box) on that area while what
 *  was on top under it when it was made (`seen`) is on top there again. */
export interface VisualizePageMarker {
  n: number;
  selector: string;
  region?: { pin: string; rect: VisualizeFeedbackRect };
  seen?: string[];
  seenKey?: string;
}

/** Who made a pick, as the page tells it: its own script while nobody touches
 *  the page, a person, or a person by a press main does not hear. */
export type VisualizeChoiceBy = 'script' | 'person' | 'unheard';

/** Page → renderer. */
export type VisualizeFeedbackPageMessage =
  | { type: 'ready' }
  /** `pin`: the pick landed on that anchored region's number. */
  | { type: 'picked'; id: string; pick: VisualizePagePick; pin?: string }
  | ({ type: 'measured'; id: string } & VisualizePageMeasure)
  /** `selector`: the picked element, for its thumbnail. */
  | {
      type: 'choice';
      group: string;
      choice: string;
      label: string;
      selected: boolean;
      selector?: string;
      by: VisualizeChoiceBy;
    }
  | { type: 'exit-comment' }
  /** A web link the user clicked; `external`: Ctrl/Cmd asked for the system browser. */
  | { type: 'link'; url: string; external: boolean }
  /** The answer to `inspect` (screen reading: elements and layout findings). */
  | { type: 'inspected'; id: string; inspection: PageInspection | { error: string } }
  /** The page's mx-tweaks block text (null: it has none), sent once the page is ready. */
  | { type: 'tweaks'; raw: string | null }
  /** The page's document scroll position (settled), so a reload of the same file can restore it,
   *  and the viewport height it was read at. */
  | { type: 'scrolled'; x: number; y: number; height: number }
  /** The user did more in the page than scroll it. `fields`: what he filled in that it can be given back. */
  | { type: 'used'; fields: VisualizePageField[] }
  /** The element of the page that has its focus ('': none), for a reload to give it back. */
  | { type: 'focused'; selector: string }
  /** From the sound script (visualize-sound.ts), as it starts: it waits to hear whether the page is `seen`. */
  | { type: 'sounds' }
  /** From the same, out of sight: a frame inside the page may go on sounding out of its reach. */
  | { type: 'late' }
  /** From the same: where the page's players stand; `untold`: whether something the user had going, whose place is not among
   *  them, was stopped as it went out of sight; `watched`: whether one of them is in picture-in-picture. */
  | { type: 'media'; watched: boolean; untold: boolean; places: VisualizeMediaPlace[] }
  /** The answer to `picture`: whether a picture of the page may be kept (it shows no secret field and no other page). */
  | { type: 'pictured'; id: string; ok: boolean };

/** Where the `at`-th audio or video element of a page stands, in seconds. */
export interface VisualizeMediaPlace {
  at: number;
  time: number;
}

/** A form field as the user left it. */
export type VisualizePageField = { selector: string } & (
  | { value: string }
  | { checked: boolean }
  | { picked: number[] }
);

/** Renderer → page. `choices`: the picks the page marks, the queued ones and
 *  those already sent. Points are in the pane's viewport CSS px. */
export type VisualizeFeedbackParentMessage =
  | {
      type: 'state';
      comment: boolean;
      markers: VisualizePageMarker[];
      choices: Array<{ group: string; choice: string }>;
      /** Element kind nouns in the UI language, for the hover label. */
      nouns?: Record<string, string>;
    }
  | { type: 'hover'; x: number; y: number }
  /** Move the hovered target to its parent (`up`) or back toward the point (`down`). */
  | { type: 'hover-step'; dir: 'up' | 'down' }
  | { type: 'pick'; id: string; x: number; y: number }
  /** The element a comment is being written for (null: none); `pin`: the
   *  anchored region it is written for. */
  | { type: 'select'; selector: string | null; pin?: string | null }
  /** Count and mask what lies in a viewport area; answered as `measured`. */
  | { type: 'measure'; id: string; rect: VisualizeFeedbackRect }
  /** Re-describe a pinned element (fresh box and secret-field masks) right
   *  before its crop; answered as `picked` with this id. */
  | { type: 'describe'; id: string; selector: string }
  /** Read the page (elements and layout findings); answered as `inspected`. */
  | { type: 'inspect'; id: string; selector?: string }
  /** Outline one element (the Elements list's hover); null clears it. */
  | { type: 'highlight'; selector: string | null }
  | { type: 'scroll'; dx: number; dy: number }
  /** Put the document at an absolute scroll position (a reloaded page, before it is shown). */
  | { type: 'scroll-to'; x: number; y: number }
  /** Fill in what the user had filled in a page that was let go. */
  | { type: 'fill'; fields: VisualizePageField[] }
  /** The page has the focus of the one it replaced: on this element of it. */
  | { type: 'focus'; selector: string }
  /** Whether the page can be seen. Out of sight its sound script lets it make no sound. */
  | { type: 'seen'; on: boolean }
  /** To the same: that frame does sound; it is unloaded until the page is seen. */
  | { type: 'empty' }
  /** To the same: the players of a page that was let go stand here, paused. */
  | { type: 'media-to'; places: VisualizeMediaPlace[] }
  /** Ask whether a picture of the page may be kept; answered as `pictured`. */
  | { type: 'picture'; id: string }
  /** Set (or, value: null, remove) the tweak overrides on the page root. */
  | { type: 'tweaks'; ops: VisualizeTweakOp[] }
  /** The page's mx-tweaks block is malformed: the page logs it as a console error. */
  | { type: 'tweaks-problem'; reason: string }
  | { type: 'hide' }
  | { type: 'show' };

const MAX_SELECTOR = 1_000;
const MAX_LABEL = 120;
const MAX_NAME = 80;
const MAX_HTML = 600;
const MAX_STYLES = 16;
/** Ancestors a pick names (its crumbs). */
export const MAX_VISUALIZE_PATH = 4;
/** Most secret-field masks one crop carries; more and the crop is dropped. */
export const MAX_VISUALIZE_MASKS = 16;
const MAX_MEASURE_COUNT = 10_000;
/** Most fields a page is given back, and the longest text of one: with more, the page is held but nothing is copied. */
const MAX_VISUALIZE_FIELDS = 64;
const MAX_VISUALIZE_FIELD_CHARS = 4_000;
/** Distinct elements a mark's sample points (5×5) can see. */
const MAX_VISUALIZE_SEEN = 25;
/** Most players a page is given back the place of. */
const MAX_VISUALIZE_PLACES = 32;

/** Send `message` to a pane's page script. */
export function postToPage(
  frame: { readonly contentWindow: { postMessage(message: unknown, targetOrigin: string): void } | null },
  message: VisualizeFeedbackParentMessage
): void {
  frame.contentWindow?.postMessage({ ...message, [VISUALIZE_FEEDBACK_TAG]: 1 }, '*');
}

const clip = (value: unknown, max: number): string => (typeof value === 'string' ? value.slice(0, max) : '');

/** An http(s) address a page names, normalized; '' for anything else. */
function webUrl(value: unknown): string {
  if (typeof value !== 'string' || value.length > 2_048) return '';
  try {
    const url = new URL(value);
    return url.protocol === 'http:' || url.protocol === 'https:' ? url.href : '';
  } catch {
    return '';
  }
}

function finite(value: unknown): number {
  return typeof value === 'number' && Number.isFinite(value) ? Math.round(value * 100) / 100 : 0;
}

function rect(value: unknown): VisualizeFeedbackRect {
  const raw = value && typeof value === 'object' ? (value as Record<string, unknown>) : {};
  return {
    x: finite(raw.x),
    y: finite(raw.y),
    width: Math.max(0, finite(raw.width)),
    height: Math.max(0, finite(raw.height)),
  };
}

/** A page message, bounded and typed, or null. The page is project content,
 *  so nothing it sends is trusted beyond its shape. */
export function visualizeFeedbackPageMessage(value: unknown): VisualizeFeedbackPageMessage | null {
  if (!value || typeof value !== 'object') return null;
  const data = value as Record<string, unknown>;
  if (data[VISUALIZE_FEEDBACK_TAG] !== 1) return null;
  if (data.type === 'ready' || data.type === 'exit-comment' || data.type === 'sounds' || data.type === 'late')
    return { type: data.type };
  if (data.type === 'scrolled') {
    return { type: 'scrolled', x: finite(data.x), y: finite(data.y), height: finite(data.height) };
  }
  if (data.type === 'used') {
    const raw = Array.isArray(data.fields) ? data.fields.slice(0, MAX_VISUALIZE_FIELDS) : [];
    return { type: 'used', fields: raw.flatMap(pageField) };
  }
  if (data.type === 'focused') return { type: 'focused', selector: clip(data.selector, MAX_SELECTOR) };
  if (data.type === 'media') {
    const raw = Array.isArray(data.places) ? data.places.slice(0, MAX_VISUALIZE_PLACES) : [];
    return {
      type: 'media',
      watched: data.watched === true,
      untold: data.untold === true,
      places: raw.flatMap(mediaPlace),
    };
  }
  if (data.type === 'pictured') {
    const id = clip(data.id, 64);
    return id ? { type: 'pictured', id, ok: data.ok === true } : null;
  }
  if (data.type === 'link') {
    const url = webUrl(data.url);
    return url ? { type: 'link', url, external: data.external === true } : null;
  }
  if (data.type === 'inspected') {
    const inspection = visualizePageInspection(data.inspection);
    const id = clip(data.id, 64);
    return inspection && id ? { type: 'inspected', id, inspection } : null;
  }
  if (data.type === 'tweaks') {
    return { type: 'tweaks', raw: typeof data.raw === 'string' ? data.raw.slice(0, MAX_VISUALIZE_TWEAKS_CHARS) : null };
  }
  if (data.type === 'choice') {
    const choice = clip(data.choice, MAX_LABEL);
    if (!choice) return null;
    const selector = clip(data.selector, MAX_SELECTOR);
    return {
      type: 'choice',
      group: clip(data.group, MAX_LABEL),
      choice,
      label: clip(data.label, MAX_LABEL),
      selected: data.selected === true,
      ...(selector ? { selector } : {}),
      by: data.by === 'person' || data.by === 'unheard' ? data.by : 'script',
    };
  }
  if (data.type === 'measured') {
    const id = clip(data.id, 64);
    if (!id) return null;
    const count = typeof data.count === 'number' && Number.isFinite(data.count) ? Math.round(data.count) : 0;
    return {
      type: 'measured',
      id,
      count: Math.min(MAX_MEASURE_COUNT, Math.max(0, count)),
      ...maskList(data),
      anchor: pageAnchor(data.anchor),
    };
  }
  return data.type === 'picked' ? pickedMessage(data) : null;
}

function pickedMessage(data: Record<string, unknown>): VisualizeFeedbackPageMessage | null {
  if (!data.pick || typeof data.pick !== 'object') return null;
  const id = clip(data.id, 64);
  const pick = data.pick as Record<string, unknown>;
  const node = pageNode(pick);
  if (!id || !node) return null;
  const styles: Record<string, string> = {};
  if (pick.styles && typeof pick.styles === 'object') {
    for (const [key, style] of Object.entries(pick.styles as Record<string, unknown>).slice(0, MAX_STYLES)) {
      if (/^[a-z-]{1,40}$/.test(key) && typeof style === 'string' && style) styles[key] = style.slice(0, MAX_LABEL);
    }
  }
  const pin = clip(data.pin, 64);
  return {
    type: 'picked',
    id,
    ...(pin ? { pin } : {}),
    pick: {
      ...node,
      html: clip(pick.html, MAX_HTML),
      styles,
      box: rect(pick.box),
      view: rect(pick.view),
      ...maskList(pick),
      path: pageNodes(pick.path, MAX_VISUALIZE_PATH),
      child: pageNode(pick.child),
    },
  };
}

function mediaPlace(value: unknown): VisualizeMediaPlace[] {
  if (!value || typeof value !== 'object') return [];
  const raw = value as Record<string, unknown>;
  const time = finite(raw.time);
  return Number.isInteger(raw.at) && (raw.at as number) >= 0 && time > 0 ? [{ at: raw.at as number, time }] : [];
}

function pageField(value: unknown): VisualizePageField[] {
  if (!value || typeof value !== 'object') return [];
  const raw = value as Record<string, unknown>;
  const selector = clip(raw.selector, MAX_SELECTOR);
  if (!selector) return [];
  if (typeof raw.checked === 'boolean') return [{ selector, checked: raw.checked }];
  if (Array.isArray(raw.picked)) {
    const picked = raw.picked.slice(0, MAX_VISUALIZE_FIELDS).filter((n): n is number => Number.isInteger(n));
    return [{ selector, picked }];
  }
  return typeof raw.value === 'string' && raw.value.length <= MAX_VISUALIZE_FIELD_CHARS
    ? [{ selector, value: raw.value }]
    : [];
}

/** `seen` selectors, bounded; nothing when there are none. */
function seenList(value: unknown): { seen?: string[] } {
  const raw = Array.isArray(value) ? value.slice(0, MAX_VISUALIZE_SEEN) : [];
  const seen = [...new Set(raw.map((entry) => clip(entry, MAX_SELECTOR)).filter(Boolean))];
  return seen.length ? { seen } : {};
}

function pageNode(value: unknown): VisualizePageNode | null {
  if (!value || typeof value !== 'object') return null;
  const raw = value as Record<string, unknown>;
  const selector = clip(raw.selector, MAX_SELECTOR);
  return selector ? { selector, role: visualizeElementRole(raw.role), name: clip(raw.name, MAX_NAME) } : null;
}

function pageNodes(value: unknown, max: number): VisualizePageNode[] {
  const nodes = Array.isArray(value) ? value.slice(-max).map(pageNode) : [];
  return nodes.every((node) => node !== null) ? (nodes as VisualizePageNode[]) : [];
}

function pageAnchor(value: unknown): VisualizePageAnchor | null {
  if (!value || typeof value !== 'object') return null;
  const raw = value as Record<string, unknown>;
  const selector = clip(raw.selector, MAX_SELECTOR);
  const area = raw.rect && typeof raw.rect === 'object' ? (raw.rect as Record<string, unknown>) : {};
  const numbers = [area.x, area.y, area.width, area.height];
  if (!selector || !numbers.every((n) => typeof n === 'number' && Number.isFinite(n))) return null;
  const rect = visualizeUnitRect(area as unknown as VisualizeFeedbackRect);
  const seenKey = clip(raw.seenKey, 40);
  return rect
    ? {
        selector,
        rect,
        path: pageNodes(raw.path, MAX_VISUALIZE_PATH + 1),
        ...seenList(raw.seen),
        ...(seenKey ? { seenKey } : {}),
      }
    : null;
}

/** Fail closed: a crop is only ever taken with every secret field masked. */
function maskList(raw: Record<string, unknown>): { masks: VisualizeFeedbackRect[]; masksOverflow: boolean } {
  const masks = Array.isArray(raw.masks) ? raw.masks : null;
  const masksOverflow = raw.masksOverflow === true || !masks || masks.length > MAX_VISUALIZE_MASKS;
  return { masks: masksOverflow ? [] : (masks ?? []).map(rect), masksOverflow };
}

// Plain ES5 (no bundler helpers may leak into the page). `target` is the
// window feedback goes to: the panel's renderer.
const FEEDBACK_SOURCE = String.raw`(function (target) {
  var KEY = '__mixdogVisualizeFeedback';
  var TAG = '__mixdogVisualize';
  var MAX_MASKS = ${MAX_VISUALIZE_MASKS};
  var MAX_PATH = ${MAX_VISUALIZE_PATH};
  var MAX_WALK = 4000;
  var TAG_ROLES = ${JSON.stringify(VISUALIZE_TAG_ROLES)};
  var INPUT_ROLES = ${JSON.stringify(VISUALIZE_INPUT_ROLES)};
  var ARIA_ROLES = ${JSON.stringify(VISUALIZE_ARIA_ROLES)};
  var PIN = '${VISUALIZE_PIN_COLOR}';
  var PIN_RGB = '${hexRgb(VISUALIZE_PIN_COLOR)}';
  if (!target || target === window) return false;
  if (window[KEY]) return true;
  var api = {};
  window[KEY] = api;
  // hover: the element under the point; lifted: the hover target after
  // Alt+Up/Down (hover or one of its ancestors); badges: drawn pin numbers.
  // selectedPin: the anchored region a comment is being written for.
  var state = { comment: false, markers: [], hover: null, lifted: null, selected: null, selectedPin: null, focus: null, nouns: {}, badges: [], frame: 0, hideTimer: 0 };

  ${INSPECT_SHARED_SOURCE}
  var inspector = ${VISUALIZE_INSPECT_LIB_SOURCE};
  var STYLE_KEYS = ['display', 'position', 'width', 'height', 'margin', 'padding', 'color', 'background-color', 'font-family', 'font-size', 'font-weight', 'border-radius'];

  function secretFieldsIn(node) {
    var list = secretField(node) ? [node] : [];
    var inner = node.querySelectorAll ? node.querySelectorAll('input, textarea') : [];
    for (var i = 0; i < inner.length; i++) if (secretField(inner[i])) list.push(inner[i]);
    return list;
  }
  function htmlOf(node) {
    var clone = node.cloneNode(true);
    var own = clone.querySelectorAll ? clone.querySelectorAll('mixdog-visualize-feedback, mixdog-visualize-marks') : [];
    for (var d = 0; d < own.length; d++) own[d].parentNode.removeChild(own[d]);
    var fields = secretFieldsIn(clone);
    for (var i = 0; i < fields.length; i++) {
      if (fields[i].hasAttribute('value')) fields[i].setAttribute('value', '[redacted]');
      if (fields[i].tagName.toLowerCase() === 'textarea') fields[i].textContent = '[redacted]';
    }
    return cut(redact(clone.outerHTML || '').replace(/\s+/g, ' ').trim(), 600);
  }
  function escapeIdent(value) {
    if (window.CSS && typeof window.CSS.escape === 'function') return window.CSS.escape(value);
    return String(value).replace(/[^a-zA-Z0-9_-]/g, function (c) { return '\\' + c; });
  }
  function uniqueId(node) {
    var id = node.getAttribute('id');
    if (!id) return '';
    var selector = '#' + escapeIdent(id);
    try { return document.querySelectorAll(selector).length === 1 ? selector : ''; } catch (error) { return ''; }
  }
  function selectorFor(node) {
    var parts = [];
    for (var current = node; current && current.nodeType === 1; current = current.parentElement) {
      var id = uniqueId(current);
      if (id) { parts.unshift(id); break; }
      var tag = current.tagName.toLowerCase();
      var part = tag;
      var parent = current.parentElement;
      if (parent && tag !== 'html' && tag !== 'body') {
        var count = 0;
        var index = 0;
        for (var sibling = parent.firstElementChild; sibling; sibling = sibling.nextElementSibling) {
          if (sibling.tagName === current.tagName) {
            count += 1;
            if (sibling === current) index = count;
          }
        }
        if (count > 1) part += ':nth-of-type(' + index + ')';
      }
      parts.unshift(part);
      if (tag === 'body' || tag === 'html') break;
    }
    return parts.join(' > ');
  }
  function own(table, key) { return Object.prototype.hasOwnProperty.call(table, key) ? table[key] : ''; }
  function roleOf(node) {
    var aria = own(ARIA_ROLES, String(node.getAttribute('role') || '').toLowerCase().split(/\s+/)[0]);
    if (aria) return aria;
    var tag = node.tagName.toLowerCase();
    if (tag === 'input') {
      var typed = own(INPUT_ROLES, String(node.getAttribute('type') || '').toLowerCase());
      if (typed) return typed;
    }
    return own(TAG_ROLES, tag) || 'box';
  }
  // The element's text without what a secret field inside it holds (the
  // fields htmlOf redacts) or the overlay; enough of it for a name.
  function textOf(node) {
    var out = '';
    var stack = [node];
    while (stack.length && out.length < 400) {
      var current = stack.pop();
      if (current.nodeType === 3) { out += current.nodeValue; continue; }
      if (current.nodeType !== 1 || current === host || secretField(current)) continue;
      var tag = current.tagName.toLowerCase();
      if (tag === 'mixdog-visualize-feedback' || tag === 'mixdog-visualize-marks') continue;
      for (var child = current.lastChild; child; child = child.previousSibling) stack.push(child);
    }
    return out;
  }
  // A short human text for the element; never a field's value.
  function nameOf(node) {
    if (secretField(node)) return '';
    var tag = node.tagName.toLowerCase();
    var field = tag === 'input' || tag === 'textarea' || tag === 'select';
    var text = node.getAttribute('aria-label') || node.getAttribute('alt') || node.getAttribute('title') ||
      (field ? node.getAttribute('placeholder') || '' : textOf(node));
    return cut(redact(String(text).replace(/\s+/g, ' ').replace(/^\s+|\s+$/g, '')), 40);
  }
  function nodeInfo(node) { return { selector: selectorFor(node), role: roleOf(node), name: nameOf(node) }; }
  function ancestorOf(node) {
    var up = node && node.parentElement;
    return up && up !== document.body && up !== document.documentElement ? up : null;
  }
  function pathOf(node) {
    var list = [];
    for (var up = ancestorOf(node); up && list.length < MAX_PATH; up = ancestorOf(up)) list.unshift(nodeInfo(up));
    return list;
  }
  function visibleChild(node) {
    for (var child = node.firstElementChild; child; child = child.nextElementSibling) {
      if (child === host) continue;
      var r = child.getBoundingClientRect();
      if (r.width && r.height) return child;
    }
    return null;
  }
  function stylesOf(node) {
    var out = {};
    var computed = window.getComputedStyle ? window.getComputedStyle(node) : null;
    if (!computed) return out;
    for (var i = 0; i < STYLE_KEYS.length; i++) {
      var value = computed.getPropertyValue(STYLE_KEYS[i]);
      if (value) out[STYLE_KEYS[i]] = cut(redact(value), 120);
    }
    return out;
  }
  function rectOf(node) {
    var r = node.getBoundingClientRect();
    return { x: r.left, y: r.top, width: r.width, height: r.height };
  }
  // The points a mark's area (viewport px) is read at: the same fractions of
  // it each time, the edge ones 1px inside, so a strip left at an edge counts.
  var SAMPLE = [0, 0.25, 0.5, 0.75, 1];
  function inset(fraction, size) {
    return size < 2 ? size / 2 : Math.min(size - 1, Math.max(1, fraction * size));
  }
  function samplePoints(left, top, width, height) {
    var points = [];
    for (var i = 0; i < SAMPLE.length; i++) {
      for (var j = 0; j < SAMPLE.length; j++) points.push({ x: left + inset(SAMPLE[i], width), y: top + inset(SAMPLE[j], height) });
    }
    return points;
  }
  // What is on top under a dragged area as its mark is made: the view the mark belongs to.
  function seenUnder(area) {
    var seen = [];
    var points = samplePoints(area.x, area.y, area.width, area.height);
    for (var i = 0; i < points.length; i++) {
      var hit = topAt(points[i].x, points[i].y);
      if (hit && seen.indexOf(hit) < 0) seen.push(hit);
    }
    return seen;
  }
  // The seen elements themselves, under a key the region's anchor carries:
  // while they stay in the page they are the view, whatever a later sibling
  // does to a selector. Once one has left the page (a view drawn again), the
  // selectors name its successors: at each selector an element of the tag, id,
  // classes and attribute names seen there, that was not already there unseen. A key from before a reload names
  // nothing here. Kept for the marks the panel holds and the newest measure.
  var seenNodes = new Map();
  var seenKeys = 0;
  var newestSeen = '';
  function nodeKind(node) {
    var names = [];
    for (var i = 0; i < node.attributes.length; i++) {
      var name = node.attributes[i].name;
      if (name !== 'id' && name !== 'class' && name !== 'style') names.push(name);
    }
    return node.tagName + '#' + node.id + '.' + (node.getAttribute('class') || '') + '[' + names.sort().join(' ') + ']';
  }
  function keepSeen(nodes) {
    seenKeys += 1;
    var key = 'k' + seenKeys + '-' + Math.random().toString(36).slice(2, 10);
    var present = new WeakSet();
    var all = document.querySelectorAll('*');
    for (var i = 0; i < all.length; i++) present.add(all[i]);
    var kinds = new Map();
    for (var n = 0; n < nodes.length; n++) {
      var selector = selectorFor(nodes[n]);
      kinds.set(selector, (kinds.get(selector) || []).concat(nodeKind(nodes[n])));
    }
    seenNodes.set(key, { nodes: nodes, present: present, kinds: kinds });
    newestSeen = key;
    return key;
  }
  function dropUnmarkedSeen(markers) {
    var held = new Map();
    for (var i = 0; i < markers.length; i++) {
      var key = markers[i] && markers[i].seenKey;
      if (typeof key === 'string' && seenNodes.has(key)) held.set(key, seenNodes.get(key));
    }
    if (newestSeen && seenNodes.has(newestSeen)) held.set(newestSeen, seenNodes.get(newestSeen));
    seenNodes = held;
  }
  function seenElements(selectors, key) {
    var kept = typeof key === 'string' ? seenNodes.get(key) || null : null;
    if (kept) {
      var whole = true;
      for (var i = 0; i < kept.nodes.length; i++) {
        if (!kept.nodes[i].isConnected) {
          whole = false;
          break;
        }
      }
      if (whole) return kept.nodes;
    }
    var found = [];
    for (var s = 0; s < selectors.length; s++) {
      var node = find(selectors[s]);
      if (!node) continue;
      var kinds = kept ? kept.kinds.get(selectors[s]) || [] : [];
      if (kept && kept.nodes.indexOf(node) < 0 && (kept.present.has(node) || kinds.indexOf(nodeKind(node)) < 0)) continue;
      found.push(node);
    }
    return found;
  }
  function selectorsOf(nodes) {
    var out = [];
    for (var i = 0; i < nodes.length; i++) {
      var selector = selectorFor(nodes[i]);
      if (out.indexOf(selector) < 0) out.push(selector);
    }
    return out;
  }
  function describe(node) {
    var view = rectOf(node);
    var masks = [];
    var fields = secretFieldsIn(node);
    for (var i = 0; i < fields.length; i++) {
      var mask = rectOf(fields[i]);
      if (mask.width && mask.height) masks.push(mask);
    }
    // More secret fields than masks: report none, and the panel takes no crop.
    var overflow = masks.length > MAX_MASKS;
    var child = visibleChild(node);
    return {
      selector: selectorFor(node),
      role: roleOf(node),
      name: nameOf(node),
      path: pathOf(node),
      child: child ? nodeInfo(child) : null,
      html: htmlOf(node),
      styles: stylesOf(node),
      box: {
        x: Math.round(view.x + (window.scrollX || 0)),
        y: Math.round(view.y + (window.scrollY || 0)),
        width: Math.round(view.width),
        height: Math.round(view.height)
      },
      view: view,
      masks: overflow ? [] : masks,
      masksOverflow: overflow
    };
  }
  // A dragged area (viewport px): the outermost elements wholly inside it,
  // and every secret field it touches.
  function measure(area) {
    var right = area.x + area.width;
    var bottom = area.y + area.height;
    var count = 0;
    var walked = 0;
    var stack = document.body ? [document.body] : [];
    while (stack.length && walked < MAX_WALK) {
      var node = stack.pop();
      for (var child = node.lastElementChild; child; child = child.previousElementSibling) {
        if (child === host) continue;
        walked += 1;
        var r = child.getBoundingClientRect();
        if (r.width && r.height && r.left >= area.x && r.top >= area.y && r.right <= right && r.bottom <= bottom) count += 1;
        else stack.push(child);
      }
    }
    var masks = [];
    var fields = document.querySelectorAll('input, textarea');
    for (var i = 0; i < fields.length; i++) {
      if (!secretField(fields[i])) continue;
      var m = rectOf(fields[i]);
      if (m.width && m.height && m.x < right && m.y < bottom && m.x + m.width > area.x && m.y + m.height > area.y) masks.push(m);
    }
    var overflow = masks.length > MAX_MASKS;
    return { count: count, masks: overflow ? [] : masks, masksOverflow: overflow, anchor: anchorOf(area) };
  }
  function fraction(value) { return Math.round(Math.min(1, Math.max(0, value)) * 10000) / 10000; }
  function holdsAny(node, nodes) {
    for (var i = 0; i < nodes.length; i++) if (node === nodes[i] || node.contains(nodes[i])) return true;
    return false;
  }
  function anchorOf(area) {
    var right = area.x + area.width;
    var bottom = area.y + area.height;
    var seen = seenUnder(area);
    var best = null;
    var bestBox = null;
    var walked = 0;
    var stack = [document.documentElement];
    while (stack.length && walked < MAX_WALK) {
      var node = stack.pop();
      walked += 1;
      var r = node.getBoundingClientRect();
      // Parents come before their children: an equal box goes to the child.
      // A box holding none of what is seen there (a closed layer) is not it.
      if (r.width && r.height && r.left <= area.x && r.top <= area.y && r.right >= right && r.bottom >= bottom &&
        (!seen.length || holdsAny(node, seen)) &&
        (!bestBox || r.width * r.height <= bestBox.width * bestBox.height)) {
        best = node;
        bestBox = r;
      }
      for (var child = node.lastElementChild; child; child = child.previousElementSibling) {
        var tag = child.tagName.toLowerCase();
        if (child !== host && tag !== 'mixdog-visualize-feedback' && tag !== 'mixdog-visualize-marks') stack.push(child);
      }
    }
    if (!best) return null;
    var root = best === document.body || best === document.documentElement;
    return {
      selector: selectorFor(best),
      rect: {
        x: fraction((area.x - bestBox.left) / bestBox.width),
        y: fraction((area.y - bestBox.top) / bestBox.height),
        width: fraction(area.width / bestBox.width),
        height: fraction(area.height / bestBox.height)
      },
      path: root ? [] : pathOf(best).concat([nodeInfo(best)]),
      seen: selectorsOf(seen),
      seenKey: keepSeen(seen)
    };
  }
  function post(message) {
    message[TAG] = 1;
    try { target.postMessage(message, '*'); } catch (error) {}
  }

  var host = document.createElement('mixdog-visualize-feedback');
  host.style.cssText = 'all:initial;position:fixed;left:0;top:0;width:0;height:0;overflow:visible;z-index:2147483647;pointer-events:none;';
  var root = host.attachShadow({ mode: 'closed' });
  // Constructed sheets first: a page CSP without 'unsafe-inline' styles
  // blocks a <style> element (and would report it), not the CSSOM.
  function addSheet(owner, css, before) {
    if (window.CSSStyleSheet && 'adoptedStyleSheets' in owner) {
      try {
        var constructed = new CSSStyleSheet();
        constructed.replaceSync(css);
        var adopted = Array.prototype.slice.call(owner.adoptedStyleSheets);
        owner.adoptedStyleSheets = before ? [constructed].concat(adopted) : adopted.concat([constructed]);
        return;
      } catch (error) {}
    }
    var element = document.createElement('style');
    element.setAttribute('data-mixdog-visualize', '');
    element.textContent = css;
    var parent = owner === document ? (document.head || document.documentElement) : owner;
    parent.insertBefore(element, before ? parent.firstChild : null);
  }
  addSheet(root, '.box{position:fixed;box-sizing:border-box;border-radius:3px;pointer-events:none}' +
    // Saved pins: the full pin colour with a light halo, for contrast on any
    // picture; hover and selected stay stronger (the panel's region boxes match).
    '.pin{outline:1.5px solid ' + PIN + ';outline-offset:1px;box-shadow:0 0 0 1px rgba(255,255,255,.55)}' +
    '.hover{outline:2px solid ' + PIN + ';outline-offset:1px;box-shadow:0 0 0 1px rgba(255,255,255,.55);background:rgba(' + PIN_RGB + ',.1)}' +
    '.sel{outline:2px solid ' + PIN + ';outline-offset:1px;box-shadow:0 0 0 5px rgba(' + PIN_RGB + ',.22)}' +
    '.num{position:fixed;min-width:20px;height:20px;padding:0 4px;box-sizing:border-box;border:2px solid #fff;border-radius:10px;background:' + PIN + ';color:#fff;font:700 11px/16px system-ui,-apple-system,sans-serif;text-align:center;box-shadow:0 1px 3px rgba(0,0,0,.35);pointer-events:none}' +
    '.tag{position:fixed;max-width:min(360px,calc(100vw - 16px));overflow:hidden;text-overflow:ellipsis;white-space:nowrap;box-sizing:border-box;padding:3px 8px;border-radius:6px;background:#18181b;color:#f2f2f2;font:12px/1.5 system-ui,-apple-system,"Segoe UI",sans-serif;box-shadow:0 2px 8px rgba(0,0,0,.3);pointer-events:none}' +
    '.tag em{font-style:normal;color:#a8a8a8;margin-left:6px;font-variant-numeric:tabular-nums}', false);
  var layer = document.createElement('div');
  root.appendChild(layer);

  function find(selector) {
    try { return document.querySelector(selector); } catch (error) { return null; }
  }
  function addBox(r, className) {
    var box = document.createElement('div');
    box.className = 'box ' + className;
    box.style.left = r.left + 'px';
    box.style.top = r.top + 'px';
    box.style.width = r.width + 'px';
    box.style.height = r.height + 'px';
    layer.appendChild(box);
  }
  function addNumber(r, n, selector, pin) {
    var badge = document.createElement('div');
    badge.className = 'num';
    badge.textContent = String(n);
    var left = Math.max(2, r.left - 10);
    var top = Math.max(2, r.top - 10);
    badge.style.left = left + 'px';
    badge.style.top = top + 'px';
    layer.appendChild(badge);
    state.badges.push({ selector: selector, pin: pin || '', left: left, top: top });
  }
  // An anchored region's box now: its fractions of the element's live box.
  function regionBox(r, area) {
    if (!area || typeof area !== 'object') return null;
    var numbers = [area.x, area.y, area.width, area.height];
    for (var i = 0; i < numbers.length; i++) if (typeof numbers[i] !== 'number' || !isFinite(numbers[i])) return null;
    return { left: r.left + area.x * r.width, top: r.top + area.y * r.height, width: area.width * r.width, height: area.height * r.height };
  }
  // What a marker names as on top under it when it was made (null: a mark
  // stored without it).
  function seenOf(marker) {
    var list = marker && Array.isArray(marker.seen) ? marker.seen : [];
    var out = [];
    for (var i = 0; i < list.length; i++) if (typeof list[i] === 'string' && list[i]) out.push(list[i]);
    return out.length ? out : null;
  }
  // Points (viewport px) along a drawn SVG shape: a line of a chart paints
  // only its stroke, which a grid over its box misses.
  function outlinePoints(node) {
    var out = [];
    if (typeof node.getTotalLength !== 'function' || typeof node.getScreenCTM !== 'function') return out;
    var matrix = node.getScreenCTM();
    var length = node.getTotalLength();
    if (!matrix || !(length > 0)) return out;
    for (var i = 0; i <= 16; i++) {
      var at = node.getPointAtLength((length * i) / 16);
      out.push({ x: matrix.a * at.x + matrix.c * at.y + matrix.e, y: matrix.b * at.x + matrix.d * at.y + matrix.f });
    }
    return out;
  }
  // Whether a mark's area (viewport px) shows its view now. An element's mark:
  // at one of its points the element, or something inside it, is on top. A
  // region's: what is on top is content seen there when it was made, or lies
  // inside such content below its anchor (the anchor itself holds every
  // view); one stored without that counts like an element's.
  // Hit testing leaves out what is scrolled, clipped or painted over.
  function inView(node, area, seen, seenKey) {
    // Only the part of the area on screen is read: a tall element scrolled
    // part-way still fills the viewport.
    var left = Math.max(0, area.left);
    var top = Math.max(0, area.top);
    var right = Math.min(window.innerWidth, area.left + area.width);
    var bottom = Math.min(window.innerHeight, area.top + area.height);
    if (right < left || bottom < top) return false;
    var own = seen ? seenElements(seen, seenKey) : [];
    var points = samplePoints(left, top, right - left, bottom - top);
    if (!seen) points = points.concat(outlinePoints(node));
    for (var i = 0; i < points.length; i++) {
      var hit = topAt(points[i].x, points[i].y);
      if (!hit) continue;
      if (!seen) {
        if (hit === node || node.contains(hit)) return true;
        continue;
      }
      for (var k = 0; k < own.length; k++) {
        if (hit === own[k] || (own[k] !== node && node.contains(own[k]) && own[k].contains(hit))) return true;
      }
    }
    return false;
  }
  // "Button · Save  120×32" under the hovered element (above it near the bottom).
  function addTag(node, r) {
    var info = nodeInfo(node);
    var noun = typeof state.nouns[info.role] === 'string' ? cut(state.nouns[info.role], 40) : info.role;
    var tag = document.createElement('div');
    tag.className = 'tag';
    tag.textContent = info.name ? noun + ' \u00b7 ' + info.name : noun;
    var size = document.createElement('em');
    size.textContent = Math.round(r.width) + '\u00d7' + Math.round(r.height);
    tag.appendChild(size);
    tag.style.left = Math.max(4, r.left) + 'px';
    var below = r.bottom + 6;
    tag.style.top = (below + 26 > window.innerHeight ? Math.max(4, r.top - 30) : below) + 'px';
    layer.appendChild(tag);
  }
  function draw() {
    state.frame = 0;
    state.badges = [];
    if (!host.isConnected) document.documentElement.appendChild(host);
    while (layer.firstChild) layer.removeChild(layer.firstChild);
    var selected = state.comment && state.selected ? find(state.selected) : null;
    var selectedBox = selected ? selected.getBoundingClientRect() : null;
    var shownSelected = selected && inView(selected, selectedBox, null) ? selected : null;
    for (var i = 0; i < state.markers.length; i++) {
      var marker = state.markers[i];
      var node = marker && typeof marker.selector === 'string' ? find(marker.selector) : null;
      if (!node) continue;
      var r = node.getBoundingClientRect();
      if (!r.width && !r.height) continue;
      if (marker.region && typeof marker.region === 'object') {
        var pin = typeof marker.region.pin === 'string' ? marker.region.pin : '';
        var area = regionBox(r, marker.region.rect);
        if (!pin || !area || !inView(node, area, seenOf(marker), marker.seenKey)) continue;
        addBox(area, state.comment && pin === state.selectedPin ? 'sel' : 'pin');
        addNumber(area, marker.n, marker.selector, pin);
        continue;
      }
      if (!inView(node, r, null)) continue;
      if (node !== shownSelected) addBox(r, 'pin');
      addNumber(r, marker.n, marker.selector);
    }
    if (shownSelected) addBox(selectedBox, 'sel');
    var hovered = state.comment && !selected && state.lifted && state.lifted.isConnected ? state.lifted : null;
    if (hovered) {
      var h = hovered.getBoundingClientRect();
      addBox(h, 'hover');
      addTag(hovered, h);
    }
    // The panel's Elements list points at one element.
    if (state.focus && state.focus.isConnected) addBox(state.focus.getBoundingClientRect(), 'hover');
  }
  // A pin number under the point (a click there reopens the pin).
  function badgeAt(x, y) {
    for (var i = state.badges.length - 1; i >= 0; i--) {
      var b = state.badges[i];
      if (x >= b.left && x <= b.left + 20 && y >= b.top && y <= b.top + 20) return b;
    }
    return null;
  }
  function schedule() {
    if (!state.frame) state.frame = requestAnimationFrame(draw);
  }
  function show() {
    clearTimeout(state.hideTimer);
    host.style.visibility = '';
    schedule();
  }
  function elementAt(x, y) {
    var node = topAt(x, y);
    return node !== document.documentElement ? node : null;
  }
  // What paints on top at a point, the page background included (a pick never takes that).
  function topAt(x, y) {
    if (typeof x !== 'number' || typeof y !== 'number' || !document.elementFromPoint) return null;
    var node = document.elementFromPoint(x, y);
    return node && node.nodeType === 1 && node !== host ? node : null;
  }

  // Tweaks: the page reports its 'mx-tweaks' block; the panel parses it and
  // sends back the root overrides to set. Names are re-checked here.
  function readTweaks() {
    var node = document.getElementById('mx-tweaks');
    if (!node || node.tagName.toLowerCase() !== 'script') return null;
    return String(node.textContent || '').slice(0, 20000);
  }
  var tweakOriginals = {};
  function applyTweaks(ops) {
    if (!Array.isArray(ops)) return;
    var root = document.documentElement;
    for (var i = 0; i < ops.length && i < 16; i++) {
      var op = ops[i];
      if (!op || typeof op !== 'object') continue;
      var value = typeof op.value === 'string' ? op.value.slice(0, 80) : null;
      if (typeof op.var === 'string' && /^--[a-z0-9-]{1,40}$/.test(op.var)) {
        if (value === null) root.style.removeProperty(op.var);
        else root.style.setProperty(op.var, value);
      } else if (typeof op.attr === 'string' && /^data-[a-z0-9-]{1,40}$/.test(op.attr)) {
        if (!(op.attr in tweakOriginals)) tweakOriginals[op.attr] = root.getAttribute(op.attr);
        var original = tweakOriginals[op.attr];
        var next = value === null ? original : value;
        if (next === null) root.removeAttribute(op.attr);
        else root.setAttribute(op.attr, next);
      }
    }
  }

  function groupOf(node) { return cut(redact(node.getAttribute('data-choice-group') || ''), 120); }
  function choiceOf(node) { return cut(redact(node.getAttribute('data-choice') || ''), 120); }
  function choiceLabel(node) {
    var text = node.getAttribute('data-choice-label') || node.getAttribute('aria-label') || node.textContent || '';
    return cut(redact(text.replace(/\s+/g, ' ').replace(/^\s+|\s+$/g, '')), 80);
  }
  // The person's press being handled, by the trusted event it comes as: a click the page makes of it is the person's too.
  // Main counts a mouse, Enter and Space in this page; a finger, a pen, any other key (the arrows of a radio group) and a
  // screen reader's press it does not ('unheard').
  var press = '';
  var held = false;
  function onPress(event) {
    if (!event.isTrusted) return;
    var counted = event.key === 'Enter' || event.key === ' ';
    if (event.type === 'keyup') {
      if (counted) setTimeout(function () { held = false; }, 0);
      return;
    }
    if (event.type === 'keydown') held = counted;
    var heard = event.type === 'click' && event.pointerType ? event.pointerType === 'mouse' : held;
    press = heard ? 'person' : 'unheard';
    setTimeout(function () { press = ''; }, 0);
  }
  // One press is one choice: a label's click goes on to its field as a second one.
  var chosen = null;
  function choose(start) {
    var node = start && start.closest ? start.closest('[data-choice]') : null;
    if (!node || node === chosen) return;
    chosen = node;
    setTimeout(function () { chosen = null; }, 0);
    var group = groupOf(node);
    var choice = choiceOf(node);
    if (!choice) return;
    var selected = !node.hasAttribute('data-choice-selected');
    var all = document.querySelectorAll('[data-choice]');
    for (var i = 0; i < all.length; i++) if (groupOf(all[i]) === group) all[i].removeAttribute('data-choice-selected');
    if (selected) node.setAttribute('data-choice-selected', '');
    // A browser without this API tells a person by the press alone.
    var active = navigator.userActivation;
    var by = press || (active && active.isActive ? 'person' : 'script');
    post({ type: 'choice', group: group, choice: choice, label: choiceLabel(node), selected: selected, selector: selectorFor(node), by: by });
  }
  function markChoices(list) {
    var all = document.querySelectorAll('[data-choice]');
    for (var i = 0; i < all.length; i++) {
      var on = false;
      for (var j = 0; j < list.length; j++) {
        if (list[j] && list[j].group === groupOf(all[i]) && list[j].choice === choiceOf(all[i])) on = true;
      }
      if (on) all[i].setAttribute('data-choice-selected', '');
      else all[i].removeAttribute('data-choice-selected');
    }
  }

  // What the page's own scripts made of anything the user did in it cannot be
  // read, nor given back: that he did anything is told. What he filled in is
  // told as it changes, but never a secret-looking field or value.
  var MAX_FIELDS = ${MAX_VISUALIZE_FIELDS};
  var MAX_FIELD = ${MAX_VISUALIZE_FIELD_CHARS};
  var touched = [];
  var useTimer = 0;
  var used = false;
  var bar = false;
  function pickedOf(node, byDefault) {
    var out = [];
    for (var i = 0; i < node.options.length; i++) if (byDefault ? node.options[i].defaultSelected : node.options[i].selected) out.push(i);
    if (byDefault && !out.length && !node.multiple && node.options.length) out.push(0);
    return out;
  }
  // Null: as the page made it, or not to be told.
  function fieldOf(node) {
    var tag = node.tagName.toLowerCase();
    var type = tag === 'input' ? node.type : '';
    if (tag !== 'input' && tag !== 'textarea' && tag !== 'select') return null;
    if (node.getRootNode() !== document) return null;
    if (type === 'checkbox' || type === 'radio') {
      return node.checked === node.defaultChecked ? null : { selector: selectorFor(node), checked: node.checked };
    }
    if (tag === 'select') {
      var picked = pickedOf(node, false);
      return picked.join() === pickedOf(node, true).join() ? null : { selector: selectorFor(node), picked: picked };
    }
    if (node.value === node.defaultValue || node.value.length > MAX_FIELD) return null;
    if (type === 'file' || secretField(node) || redact(node.value) !== node.value) return null;
    return { selector: selectorFor(node), value: node.value };
  }
  function tellUsed() {
    useTimer = 0;
    touched = touched.filter(function (node) { return node.isConnected; });
    var fields = touched.map(fieldOf).filter(Boolean);
    post({ type: 'used', fields: fields.length > MAX_FIELDS ? [] : fields });
  }
  function use() {
    used = true;
    if (!useTimer) useTimer = setTimeout(tellUsed, 100);
  }
  function touch(node) {
    if (!node || node.nodeType !== 1) return;
    if (touched.indexOf(node) < 0) touched.push(node);
    use();
  }
  // A finger that pans the page ends in a cancel, never in an up; a press on
  // the page's own scrollbar is no more than a scroll.
  function onAct(event) {
    if (used || !event.isTrusted) return;
    if (event.type === 'keydown' && /^(Shift|Control|Alt|AltGraph|Meta|Escape)$/.test(event.key)) return;
    if (event.type === 'pointerdown' || event.type === 'pointerup') {
      if ((event.type === 'pointerdown') !== (event.pointerType === 'mouse')) return;
      var root = document.documentElement;
      if (event.target === root && (event.clientX >= root.clientWidth || event.clientY >= root.clientHeight)) {
        bar = true;
        return;
      }
    }
    use();
  }
  // What this did not hear: done before it came, or in a page inside this one.
  function noteUsed() {
    var active = navigator.userActivation;
    var inside = document.activeElement && /^i?frame$/i.test(document.activeElement.tagName);
    if (!used && active && active.hasBeenActive && (!bar || inside)) use();
  }
  ['pointerdown', 'pointerup', 'keydown', 'drop'].forEach(function (type) { addEventListener(type, onAct, true); });
  // A wheel the page took for itself, as a chart does to zoom.
  addEventListener('wheel', function (event) {
    if (!used && event.isTrusted) setTimeout(function () { if (event.defaultPrevented) use(); }, 0);
  }, { capture: true, passive: true });
  function onFill(event) {
    if (!event.isTrusted) return;
    touch(event.composedPath ? event.composedPath()[0] : event.target);
  }
  addEventListener('input', onFill, true);
  addEventListener('change', onFill, true);
  addEventListener('reset', function () { if (used) use(); }, true);
  // Through the element's own setter, with its events: a page that keeps its
  // fields' values itself takes them as typed.
  function setNative(node, name, value) {
    var own = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(node), name);
    if (own && own.set) own.set.call(node, value);
    else node[name] = value;
  }
  function fill(fields) {
    for (var i = 0; i < fields.length && i < MAX_FIELDS; i++) {
      var field = fields[i];
      var node = field && typeof field.selector === 'string' ? find(field.selector) : null;
      var tag = node ? node.tagName.toLowerCase() : '';
      if (tag !== 'input' && tag !== 'textarea' && tag !== 'select') continue;
      try {
        if (typeof field.checked === 'boolean') {
          // A click is what a page listens to for these; it flips the state itself.
          if (node.checked !== field.checked) node.click();
        } else {
          if (Array.isArray(field.picked) && node.options) {
            for (var o = 0; o < node.options.length; o++) node.options[o].selected = field.picked.indexOf(o) >= 0;
          } else if (typeof field.value === 'string') setNative(node, 'value', field.value);
          node.dispatchEvent(new Event('input', { bubbles: true }));
          node.dispatchEvent(new Event('change', { bubbles: true }));
        }
      } catch (error) { continue; }
      touch(node);
    }
  }

  // As an element loses the focus to another the document has it for a moment; as the frame does, the element keeps it.
  function tellFocus() {
    var node = document.activeElement;
    var held = node && node !== document.body && node !== document.documentElement;
    post({ type: 'focused', selector: held ? selectorFor(node) : '' });
  }
  addEventListener('focusin', tellFocus, true);
  addEventListener('focusout', tellFocus, true);

  // A picture of the page is kept only when nothing in it is secret: no
  // secret-looking field in view, and no other page inside, which this one cannot read.
  function picturable(scope) {
    var all = scope.querySelectorAll('*');
    for (var i = 0; i < all.length; i++) {
      var node = all[i];
      if (/^(iframe|frame|object|embed)$/i.test(node.tagName)) return false;
      if (secretField(node)) {
        var box = node.getBoundingClientRect();
        if (box.width && box.height) return false;
      }
      if (node.shadowRoot && !picturable(node.shadowRoot)) return false;
    }
    return true;
  }

  // Comment mode lays the panel's own layer over the pane, so a page click
  // here is always an ordinary click (a choice, or the page's own). The panel
  // takes a choice only with a person behind it (visualize-feedback-gate).
  ['keydown', 'keyup', 'click'].forEach(function (type) { addEventListener(type, onPress, true); });
  // On the document, not the window: iOS makes a tap on a plain element a click only for a listener on it or on a node above it.
  document.addEventListener('click', function (event) {
    if (!state.comment) choose(event.target);
  }, true);
  addEventListener('click', function (event) {
    if (state.comment || event.defaultPrevented || event.button !== 0) return;
    var link = event.target && event.target.closest ? event.target.closest('a[href]') : null;
    if (!link) return;
    var url;
    try { url = new URL(link.href, location.href); } catch (error) { return; }
    if (url.protocol !== 'http:' && url.protocol !== 'https:') return;
    var blank = (link.getAttribute('target') || '').toLowerCase() === '_blank';
    if (!blank && url.origin === new URL(location.href).origin) return;
    event.preventDefault();
    post({ type: 'link', url: url.href, external: Boolean(event.ctrlKey || event.metaKey) });
  });
  addEventListener('keydown', function (event) {
    if (event.key === 'Escape' && state.comment) post({ type: 'exit-comment' });
  }, true);
  // A press on the page gives it the keyboard. In a frame, focus moves in only
  // as the default of the press: a game that cancels pointerdown/mousedown (no
  // text selection, no drag) kept the keys going to the app (its composer).
  addEventListener('pointerdown', function () {
    if (!document.hasFocus()) window.focus();
  }, true);

  api.apply = function (message) {
    if (!message || typeof message !== 'object') return;
    if (message.type === 'show') { show(); return; }
    if (message.type === 'hide') {
      host.style.visibility = 'hidden';
      clearTimeout(state.hideTimer);
      state.hideTimer = setTimeout(show, 3000);
      return;
    }
    if (message.type === 'hover') {
      var hovered = state.comment ? elementAt(message.x, message.y) : null;
      if (hovered !== state.hover) { state.hover = hovered; state.lifted = hovered; schedule(); }
      return;
    }
    if (message.type === 'hover-step') {
      if (!state.comment || !state.lifted) return;
      if (message.dir === 'up') {
        state.lifted = ancestorOf(state.lifted) || state.lifted;
      } else if (message.dir === 'down') {
        var down = null;
        if (state.hover && state.lifted !== state.hover && state.lifted.contains(state.hover)) {
          for (down = state.hover; down.parentElement !== state.lifted; down = down.parentElement) {}
        } else {
          down = visibleChild(state.lifted);
        }
        if (down) state.lifted = down;
      }
      schedule();
      return;
    }
    if (message.type === 'pick') {
      // The numbers as the page shows now: a view change may not have been drawn yet.
      cancelAnimationFrame(state.frame);
      draw();
      var at = elementAt(message.x, message.y);
      var badge = badgeAt(message.x, message.y);
      var badged = badge ? find(badge.selector) : null;
      var picked = badged ||
        (at && state.lifted && state.lifted.isConnected && state.lifted.contains(at) ? state.lifted : at);
      if (!picked || typeof message.id !== 'string') return;
      var answer = { type: 'picked', id: message.id, pick: describe(picked) };
      // An anchored region's number names its pin.
      if (badged && badge.pin) answer.pin = badge.pin;
      post(answer);
      return;
    }
    if (message.type === 'select') {
      state.selected = typeof message.selector === 'string' ? message.selector : null;
      state.selectedPin = typeof message.pin === 'string' ? message.pin : null;
      schedule();
      return;
    }
    if (message.type === 'measure') {
      var area = message.rect;
      if (typeof message.id !== 'string' || !area || typeof area !== 'object') return;
      var numbers = [area.x, area.y, area.width, area.height];
      for (var n = 0; n < numbers.length; n++) if (typeof numbers[n] !== 'number' || !isFinite(numbers[n])) return;
      var measured = measure(area);
      post({ type: 'measured', id: message.id, count: measured.count, masks: measured.masks, masksOverflow: measured.masksOverflow, anchor: measured.anchor });
      return;
    }
    if (message.type === 'highlight') {
      state.focus = typeof message.selector === 'string' ? find(message.selector) : null;
      schedule();
      return;
    }
    if (message.type === 'inspect') {
      if (typeof message.id !== 'string') return;
      var inspected;
      try { inspected = inspector.inspect({ selector: typeof message.selector === 'string' ? message.selector : '' }); } catch (error) { inspected = { error: 'the page could not be read' }; }
      post({ type: 'inspected', id: message.id, inspection: inspected });
      return;
    }
    if (message.type === 'describe') {
      var pinned = typeof message.selector === 'string' ? find(message.selector) : null;
      if (pinned && typeof message.id === 'string') post({ type: 'picked', id: message.id, pick: describe(pinned) });
      return;
    }
    if (message.type === 'tweaks') { applyTweaks(message.ops); return; }
    if (message.type === 'tweaks-problem') {
      if (typeof message.reason === 'string') console.error('tweaks: ' + message.reason.slice(0, 200));
      return;
    }
    if (message.type === 'scroll') {
      if (typeof message.dx === 'number' && typeof message.dy === 'number') window.scrollBy(message.dx, message.dy);
      return;
    }
    if (message.type === 'scroll-to') {
      if (typeof message.x === 'number' && typeof message.y === 'number') window.scrollTo(message.x, message.y);
      return;
    }
    if (message.type === 'fill') {
      if (Array.isArray(message.fields)) fill(message.fields);
      return;
    }
    if (message.type === 'focus') {
      var field = typeof message.selector === 'string' ? find(message.selector) : null;
      if (field) field.focus({ preventScroll: true });
      return;
    }
    if (message.type === 'picture') {
      if (typeof message.id === 'string') post({ type: 'pictured', id: message.id, ok: picturable(document) });
      return;
    }
    if (message.type === 'seen') { noteUsed(); return; }
    if (message.type !== 'state') return;
    state.comment = message.comment === true;
    if (!state.comment) { state.hover = null; state.lifted = null; }
    if (message.nouns && typeof message.nouns === 'object') state.nouns = message.nouns;
    state.markers = Array.isArray(message.markers) ? message.markers : [];
    dropUnmarkedSeen(state.markers);
    if (Array.isArray(message.choices)) markChoices(message.choices);
    schedule();
  };
  addEventListener('message', function (event) {
    if (event.source !== target || !event.data || event.data[TAG] !== 1) return;
    api.apply(event.data);
  });

  function install() {
    if (!host.isConnected) document.documentElement.appendChild(host);
    // The default selected look: zero specificity, so any mockup rule wins.
    addSheet(document, ':where([data-choice]){cursor:pointer}' +
      ':where([data-choice][data-choice-selected]){outline:2px solid #2f6feb;outline-offset:2px;box-shadow:0 0 0 5px rgba(47,111,235,.18)}', true);
    // The page itself always scrolls under the wheel or a finger: a nested box
    // with overscroll-behavior contain/none (common in app-style mockups) kept
    // the gesture even when it had nothing to scroll. A layered !important
    // outranks the page's own, unlayered !important.
    addSheet(document, '@layer mixdog-visualize-scroll{body *{overscroll-behavior:auto!important}}', false);
    addEventListener('scroll', schedule, true);
    addEventListener('resize', schedule);
    // What covers a mark can change with no DOM change: a :target or checkbox
    // lightbox, a :focus-within menu, a popover, fullscreen, the end of a fade.
    var cover = ['click', 'focusin', 'focusout', 'hashchange', 'change', 'toggle', 'fullscreenchange', 'transitionend', 'animationend'];
    for (var c = 0; c < cover.length; c++) addEventListener(cover[c], schedule, true);
    // The document's own scroll (not an inner box's), settled: a reload of the same file restores it.
    var scrollTimer = 0;
    addEventListener('scroll', function () {
      if (scrollTimer) return;
      scrollTimer = setTimeout(function () { scrollTimer = 0; post({ type: 'scrolled', x: window.scrollX, y: window.scrollY, height: window.innerHeight }); }, 100);
    });
    if (window.MutationObserver) {
      new MutationObserver(schedule).observe(document.documentElement, { subtree: true, childList: true, attributes: true, characterData: true });
    }
    post({ type: 'ready' });
    post({ type: 'tweaks', raw: readTweaks() });
    noteUsed();
    if (document.hasFocus()) tellFocus();
  }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', install);
  else install();
  return true;
})`;

function hexRgb(hex: string): string {
  const value = Number.parseInt(hex.slice(1), 16);
  return `${(value >> 16) & 255},${(value >> 8) & 255},${value & 255}`;
}

/** The page half, posting to `window.parent` (the panel's renderer). */
export function visualizeFeedbackScript(): string {
  return `(${FEEDBACK_SOURCE})(window.parent)`;
}

/** The page half for tests: posting to `targetExpression` instead. */
export function visualizeFeedbackScriptFor(targetExpression: string): string {
  return `(${FEEDBACK_SOURCE})(${targetExpression})`;
}

/** A remote pane's self-contained page with the page half inlined first in
 *  its head (the sandboxed frame runs inline scripts through the relay's
 *  /preview-frame page). */
export function withVisualizeFeedbackScript(html: string): string {
  return withHeadScript(html, visualizeFeedbackScript());
}
