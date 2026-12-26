import { createRequire } from 'node:module';
import { act } from 'react';
import { pageParseBudget } from '../live-parse-budget';
import { REPLY_STYLE_KEY } from './reply-style.mjs';

// react-dom decides at load time whether a DOM exists, and jsdom is expensive to parse when a file only
// imports non-DOM helpers or skips DOM tests, so both load lazily on first use.
const require = createRequire(import.meta.url);
// These tests render again before a frame is drawn, on a machine whose speed is no reader's.
pageParseBudget.frameMs = Number.POSITIVE_INFINITY;
let cachedJsdom;
function getJsdom() {
  cachedJsdom ??= require('jsdom').JSDOM;
  return cachedJsdom;
}

/** jsdom renders no boxes, so nothing is ever measured but a page's frame and the picture over it: those are given a box at
 *  once, as in a window that shows them (visualize-frame-size.ts), so their pages load. */
export class FrameSizeObserver {
  #observed = new Set();
  #callback;
  constructor(callback) {
    this.#callback = callback;
  }
  observe(target) {
    if (!target.matches('iframe, .visualize-last-picture')) return;
    this.#observed.add(target);
    queueMicrotask(() => {
      if (this.#observed.has(target)) this.#callback([{ target, contentRect: { width: 400, height: 300 } }], this);
    });
  }
  unobserve(target) {
    this.#observed.delete(target);
  }
  disconnect() {
    this.#observed.clear();
  }
}

const BASE_GLOBALS = ['window', 'document', 'IS_REACT_ACT_ENVIRONMENT'];

/**
 * A `sections` source that carries only the core's `toolModules` section (the built-in features' state). A test sets
 * what the core "pushes" with `publish(value)`: before the store has loaded it is part of the app snapshot, afterwards
 * a push. Install it as `window.mixdogDesktop.sections`.
 */
export function toolModulesSource() {
  // One source may feed several stores (the window's, and one per api object a panel is given).
  const listeners = new Set();
  let revision = 0;
  const latest = new Map();
  const publishSection = (section, value) => {
    const entry = { section, key: null, revision: ++revision, value };
    latest.set(section, entry);
    for (const listener of [...listeners]) listener({ kind: 'sections', changes: [{ section, key: null, entry }] });
  };
  return {
    sections: {
      // These hosts answer capabilities themselves: no core endpoint behind the window.
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: [...latest.values()] }),
      subscribe: (next) => {
        listeners.add(next);
        return () => void listeners.delete(next);
      },
    },
    publish: (value) => publishSection('toolModules', value),
    /** Any other section a test needs the core to hold (`projects`, ...). */
    publishSection,
  };
}

/** Serves a host that describes the agent pool as `listAgentPool` / `subscribeAgentPool` and the catalog as the `listAgents`
 *  capability as a `sections` source carrying the `agentPool` and `agents` sections (desktop-services.md §15 P6, P14). */
function withSectionsForLegacyPool(host) {
  if (!host || typeof host !== 'object' || host.sections) return host;
  const has = (name) => typeof host[name] === 'function';
  if (!has('listAgentPool') && !has('subscribeAgentPool') && !has('invokeCapability')) return host;
  let revision = 0;
  const entry = (section, value) => ({ section, key: null, revision: ++revision, value });
  const sections = {
    core: async () => false,
    async snapshot() {
      const entries = [];
      const pool = has('listAgentPool') ? await host.listAgentPool() : null;
      if (pool) entries.push(entry('agentPool', pool));
      if (has('invokeCapability')) {
        const agents = await host.invokeCapability({ capability: 'listAgents', args: [] }).catch(() => null);
        if (Array.isArray(agents?.value)) entries.push(entry('agents', agents.value));
      }
      return { status: 'ready', entries };
    },
    subscribe(listener) {
      const stop = host.subscribeAgentPool?.((rows) =>
        listener({
          kind: 'sections',
          changes: [{ section: 'agentPool', key: null, entry: entry('agentPool', rows) }],
        })
      );
      return typeof stop === 'function' ? stop : () => {};
    },
  };
  // Not enumerable: tests that list a host's methods see only the ones they wrote.
  return Object.defineProperty(host, 'sections', { value: sections, configurable: true });
}

/**
 * @param {import('node:test').TestContext | null} t  registers restore via t.after when given
 * @param {object} [options]
 * @param {string} [options.html]            document markup
 * @param {object} [options.jsdom]           extra JSDOM options (url defaults to https://mixdog.test/)
 * @param {string[]} [options.expose]        window properties also installed as globals (HTMLElement, Node, ...)
 * @param {Record<string, unknown>} [options.globals]  arbitrary extra globals (e.g. navigator override)
 * @param {string} [options.replyStyle]      how much of a turn's work the conversation shows (default all of it)
 * @param {boolean} [options.actEnvironment] set IS_REACT_ACT_ENVIRONMENT (default true)
 * @param {string|false} [options.rootId]    when set, createRoot on that element and unmount on restore ('root' default with default html)
 */
export function installTestDom(t, options = {}) {
  const {
    html = '<!doctype html><html><body><div id="root"></div></body></html>',
    jsdom = {},
    expose = [],
    globals = {},
    replyStyle = 'full',
    actEnvironment = true,
    rootId = false,
  } = options;
  const JSDOM = getJsdom();
  const dom = new JSDOM(html, { url: 'https://mixdog.test/', ...jsdom });
  const { window } = dom;
  if (replyStyle && window.origin !== 'null') window.localStorage.setItem(REPLY_STYLE_KEY, replyStyle);
  // Frames still pending at restore are cancelled: one firing after it would
  // find requestAnimationFrame gone.
  const frames = new Set();
  // jsdom has no Web Animations: an element runs no animations (the
  // decorative loops lock their phase through getAnimations on mount).
  window.Element.prototype.getAnimations = () => [];
  window.Document.prototype.getAnimations = () => [];
  let desktopHost;
  Object.defineProperty(window, 'mixdogDesktop', {
    configurable: true,
    enumerable: true,
    get: () => desktopHost,
    set: (host) => {
      desktopHost = withSectionsForLegacyPool(host);
    },
  });
  const installed = {
    window,
    document: window.document,
    // Node has no animation frames and jsdom only has them when pretending to
    // be visible; renderer code that waits for "the next frame" (the markdown
    // parse allowance) needs one that fires.
    requestAnimationFrame: (callback) => {
      const handle = setTimeout(() => {
        frames.delete(handle);
        callback(performance.now());
      }, 16);
      frames.add(handle);
      return handle;
    },
    cancelAnimationFrame: (handle) => {
      frames.delete(handle);
      clearTimeout(handle);
    },
    // A suite that drives resizes installs its own, before this call or through `globals`.
    ResizeObserver: globalThis.ResizeObserver ?? FrameSizeObserver,
    ...Object.fromEntries(expose.map((key) => [key, window[key]])),
    ...globals,
  };
  if (actEnvironment) installed.IS_REACT_ACT_ENVIRONMENT = true;
  const keys = [...new Set([...BASE_GLOBALS, ...Object.keys(installed)])];
  const previous = new Map(keys.map((key) => [key, Object.getOwnPropertyDescriptor(globalThis, key)]));
  for (const [key, value] of Object.entries(installed)) {
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
  }
  const root = rootId ? require('react-dom/client').createRoot(window.document.getElementById(rootId)) : null;
  const restore = () => {
    for (const handle of frames) clearTimeout(handle);
    frames.clear();
    window.close();
    for (const [key, descriptor] of previous) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  };
  if (t) {
    t.after(async () => {
      if (root) await act(async () => root.unmount());
      restore();
    });
  }
  return { dom, window, document: window.document, root, restore };
}
