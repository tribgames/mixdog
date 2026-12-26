// The rendered contrast audit: the app's own components (transcript rows through the conversation's row renderer, in
// the coding transcript and the bot chat, the composer with its trays, menus, the effort pane, the Settings page)
// mounted in Chrome with the app's stylesheets, under the default look, every preset and sparse imports, in both
// appearances. Every visible text node is measured against the pixels it is drawn on: the page is captured with the
// glyphs hidden and each text box is read from that capture, so gradients, stacked washes and overlays count.
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { THEME_PRESETS } from './appearance/theme-presets.ts';
import { SPARSE_THEMES } from './test-support/sparse-themes.mjs';
import { build } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const resolveDir = fileURLToPath(new URL('.', import.meta.url));

const HARNESS = `
  import 'virtual:sync-markdown-worker';
  import './font-faces.css';
  import './ui/tokens.css';
  import './styles.css';
  import './desktop.css';
  import './pane-layout.css';
  import './pane-side-dock-bottom.css';
  import './mobile-web-runtime.css';
  import { createElement as h, Fragment } from 'react';
  import { createRoot } from 'react-dom/client';
  import { flushSync } from 'react-dom';
  import { applyStoredUserTheme, importUserTheme, setActiveUserTheme } from './appearance/user-theme';
  import { BtwCard } from './BtwCard';
  import { skinVars } from './desktop-skin';
  import { setDesktopThemePreference } from './desktop-theme';
  import { Composer } from './Composer';
  import { ComposerDock } from './ComposerDock';
  import { OpenSelect } from './OpenSelect';
  import { preloadSyncMarkdownParser } from './markdown-worker-client';
  import { writeCachedModelCatalog } from './model-catalog-cache';
  import { transcriptTurnKeys } from './renderer-logic.mjs';
  import { routeEffortPane, routeSpeedPane } from './route-editor-panes';
  import { SettingsConfirmDialog } from './settings/capability-controls';
  import { SkinPanel } from './settings/skin-panel';
  import { StudioDragGhost } from './studio-attach-drag';
  import { appendLiveTranscriptRows, projectSettledTranscriptRows } from './transcript-rows';
  import { useConversationRowRenderer } from './use-conversation-row-renderer';

  // The composer's model offers the Ultrafast tier, so its chip can name it.
  const MODEL = {
    provider: 'openai-oauth', model: 'test-model', label: 'Test model', fastCapable: true,
    modelParameterOptions: [{ id: 'serviceTier', label: 'Speed', kind: 'enum', options: [{ value: 'priority', label: 'Fast' }, { value: 'ultrafast', label: 'Ultrafast' }] }],
  };
  window.mixdogDesktop = {
    invokeCapability: async (request) => {
      if (request.capability === 'skillsStatus') return { value: { skills: [{ name: 'deploy', state: 'inUse' }] } };
      if (request.capability === 'getVoiceStatus') return { value: { installed: false } };
      return { value: {} };
    },
    readCapabilities: async (requests) =>
      requests.map((request) =>
        request.capability === 'skillsStatus'
          ? { ok: true, value: { skills: [{ name: 'deploy', state: 'inUse' }] } }
          : { ok: true, value: {} }
      ),
    searchProjectFiles: async () => [],
  };

  const AT = Date.now() - 60_000;
  const REPLY = [
    '# Heading one',
    '## Heading two with **bold** and \\\`code\\\`',
    '### Heading three',
    '',
    'Paragraph with **bold**, *italic*, ~~strike~~, \\\`inline code\\\`, **\\\`bold code\\\`**, a [link](https://example.com) and [**a bold link**](https://example.com).',
    '',
    'Linked code in a sentence: [\\\`Map\\\`](https://example.com) and on.',
    '',
    '- item with \\\`code\\\`',
    '- item with **bold**',
    '  - nested item with a [link](https://example.com)',
    '',
    '1. first',
    '2. second',
    '',
    '> A quote with **bold**, a [link](https://example.com) and \\\`code\\\`.',
    '>',
    '> > A nested quote with **bold** and a [link](https://example.com).',
    '',
    '| Column **one** | Column \\\`two\\\` | Column [\\\`Map\\\`](https://example.com) |',
    '| --- | --- | --- |',
    '| cell with **bold** | cell with a [link](https://example.com) | plain cell |',
    '| cell with \\\`code\\\` | plain cell | plain cell |',
    '',
    '\\\`\\\`\\\`ts',
    '// A comment over every token kind.',
    '@sealed',
    'export class Greeter<T> extends Base {',
    '  greet(name: string): number {',
    '    if (this.ready) return 42;',
    "    const text = 'hello ' + name;",
    '    return parseInt(text, 10);',
    '  }',
    '}',
    '\\\`\\\`\\\`',
    '',
    '---',
    '',
    'Closing line.',
  ].join('\\n');
  const SENT = [
    '> A passage quoted from the reply,',
    '> on two lines.',
    '',
    'Please run $deploy and look at [File #1: notes.md] and [Pasted text #1 +12 lines] again.',
  ].join('\\n');
  const items = [
    { kind: 'user', id: 'u1', at: AT, text: SENT, appliedSkills: ['deploy'] },
    { kind: 'assistant', id: 'a1', at: AT + 1000, text: REPLY },
    { kind: 'tool', id: 't1', name: 'shell', args: { command: 'ls -la' }, result: 'total 0', status: 'done', startedAt: AT + 2000, completedAt: AT + 2500 },
    { kind: 'tool', id: 't2', name: 'shell', args: { command: 'npm test' }, result: 'exit 1', isError: true, callErrorCount: 1, status: 'done', startedAt: AT + 3000, completedAt: AT + 3500 },
    { kind: 'tool', id: 't3', name: 'shell', args: { command: 'npm run build' }, status: 'running', startedAt: AT + 3600 },
    { kind: 'assistant', id: 'a2', at: AT + 4000, text: 'A second reply with **bold** and a [link](https://example.com).' },
    { kind: 'notice', id: 'n1', at: AT + 4100, text: 'A plain notice from the session.' },
    { kind: 'notice', id: 'n2', at: AT + 4200, tone: 'warn', text: 'The turn stopped: no reply for five minutes.' },
    { kind: 'notice', id: 'n3', at: AT + 4300, tone: 'error', text: 'The request failed: the provider refused it.' },
    {
      kind: 'tool', id: 't4', name: 'apply_patch', status: 'done', result: 'Done', startedAt: AT + 4400, completedAt: AT + 4500,
      args: { patch: '*** Begin Patch\\n*** Update File: src/app.ts\\n@@\\n-const a = 1;\\n+const a = 2;\\n+const b = 3;\\n*** End Patch' },
    },
    { kind: 'turndone', id: 'd1', at: AT + 5000, status: 'done', elapsedMs: 4200 },
  ];

  function Rows({ session, agentMode }) {
    const settled = projectSettledTranscriptRows({
      sessionKey: session, items, turnKeys: transcriptTurnKeys(items), failedTurns: new Set(),
    });
    const rows = appendLiveTranscriptRows({ sessionKey: session, settled, liveItem: null });
    const { renderTranscriptRow } = useConversationRowRenderer({
      snapshot: { sessionId: session }, disclosureScope: session, readOnly: false, transitioning: false,
      renderAssistantRow: undefined, onOpenSettings() {}, settledItems: items, settledTurnKeys: transcriptTurnKeys(items),
      optimisticActivityStartedAt: 0, submit: async () => true, questionCard: null, agentMode,
    });
    return h('div', { className: 'transcript' }, h('div', { className: 'thread' },
      rows.map((row, index) => h('div', { key: row.key, className: 'transcript-virtual-row' },
        h('div', { className: 'transcript-virtual-row-content', 'data-tag': row._tag },
          renderTranscriptRow(row, index, rows))))));
  }

  const composerProps = (scope, overrides) => ({
    turnBusy: false, commandBusy: false, transitioning: false, focusRequest: 0, historyScope: scope,
    identityScope: scope, recoveryScope: scope, projectScope: 'C:/project', sessionId: scope, hasConversation: true,
    provider: 'openai-oauth', model: 'test-model', effort: 'persistent', fast: false, fastCapable: true, paneActive: false,
    submit: async () => true, abort: async () => {}, invokeResult: (action) => action(), applySnapshot() {},
    onNewTask() {}, onResumeSession() {}, onOpenSessions() {}, onOpenProjects() {}, onOpenSettings() {},
    onOpenCommandSurface() {}, dropTargetRef: { current: null }, ...overrides,
  });
  const held = [{ id: 'q1', text: 'A message held for the end of this turn', submittedAt: AT }];
  const btw = { question: 'A side question?', status: 'answered', text: 'The side answer, with **bold**.' };

  // A fresh conversation's composer shows its placeholder. The model chip names its speed: Fast or Ultrafast.
  function Dock({ session, agentMode, draft, fresh = false, speed = 'fast' }) {
    const route = speed === 'ultrafast' ? { fast: true, modelParameters: { serviceTier: 'ultrafast' } } : { fast: true };
    return h('section', { className: 'conversation', 'data-chat-mode': agentMode ? 'agent' : undefined },
      h(ComposerDock, { sessionId: session, goalSubmissionId: '', showProjectSelector: false, agentMode,
        reviewItems: [], reviewActive: false, reviewBusy: false, reviewSessionId: session, reviewCwd: 'C:/project' },
        draft ? h(BtwCard, { card: btw, onClose() {}, onRetry() {} }) : null,
        h(Composer, composerProps(session, { agentMode, hasConversation: !fresh, heldItems: draft ? held : undefined, ...route }))));
  }
  const ghost = { current: null };

  const SELECT = [
    { value: 'one', label: 'Chosen option' },
    { value: 'two', label: 'Another option' },
    { value: 'three', label: 'Unavailable option', disabled: true },
    { value: 'four', label: 'Last option' },
  ];
  const EFFORTS = [
    { value: 'low', label: 'Low' }, { value: 'high', label: 'High' }, { value: 'persistent', label: 'Persistent' },
  ];

  // The panel reads the appearance as it renders: another look is another panel.
  function Page({ look }) {
    return h(Fragment, null,
      h('div', { className: 'audit-block', 'data-audit': 'coding' },
        h('section', { className: 'conversation' }, h(Rows, { session: 'sess_audit_coding', agentMode: false }))),
      h('div', { className: 'audit-block', 'data-audit': 'bot' },
        h('section', { className: 'conversation', 'data-chat-mode': 'agent' },
          h(Rows, { session: 'sess_home_audit', agentMode: true }))),
      h('div', { className: 'audit-block', 'data-audit': 'composer' },
        h(Dock, { session: 'sess_audit_draft', agentMode: false, draft: true }),
        h(Dock, { session: 'sess_audit_empty', agentMode: false, draft: false, fresh: true, speed: 'ultrafast' }),
        h(Dock, { session: 'sess_home_audit_chat', agentMode: true, draft: false })),
      // A narrow pane: the model chip moves into the composer card.
      h('div', { className: 'audit-block', 'data-audit': 'narrow', style: { width: '340px' } },
        h(Dock, { session: 'sess_audit_narrow_fast', agentMode: false, draft: false }),
        h(Dock, { session: 'sess_audit_narrow_ultra', agentMode: false, draft: false, speed: 'ultrafast' })),
      h('div', { className: 'audit-block', 'data-audit': 'controls' },
        h(OpenSelect, { options: SELECT, value: 'one', ariaLabel: 'Audit select', onChange() {} }),
        h('div', { className: 'route-sheet', role: 'menu', 'data-state': 'open', 'data-drilled': '', 'data-audit-effort': '' },
          h('div', { className: 'route-sheet-pane' }, routeEffortPane({
            effort: 'persistent', effortOptions: EFFORTS, tuningDisabled: false, onChangeEffort() {}, onOptionKeyDown() {},
          })),
        ),
        // The Speed pane with every tier, Fast chosen.
        h('div', { className: 'route-sheet', role: 'menu', 'data-state': 'open', 'data-drilled': '', 'data-audit-speed': '' },
          h('div', { className: 'route-sheet-pane' }, routeSpeedPane({
            speed: 'fast', fastAvailable: true, ultrafastAvailable: true, tuningDisabled: false, onChangeSpeed() {}, onOptionKeyDown() {},
          })),
        ),
        // The Studio's dragged ghost over a place that removes it.
        h(StudioDragGhost, { ghostRef: ghost, source: { from: 'recent', item: { kind: 'image' } }, action: 'remove' })),
      h('div', { className: 'audit-block mixdog-settings', 'data-audit': 'settings' }, h(SkinPanel, { key: look })),
    );
  }

  const frames = () => new Promise((resolve) => requestAnimationFrame(() => requestAnimationFrame(resolve)));
  // The page's reads have landed and its parts are fitted: its markup stands.
  const settled = async () => {
    for (let still = 0, before = ''; still < 6; ) {
      await frames();
      const { innerHTML } = document.getElementById('root');
      still = innerHTML === before ? still + 1 : 0;
      before = innerHTML;
    }
  };
  // A look is applied the way the app applies it: the appearance preference, then the colour theme through the
  // user-theme store (a preset id, an imported file, or none), which paints its own sheet.
  window.applyLook = async ({ mode, theme }) => {
    setDesktopThemePreference(mode === 'light' ? 'white' : 'dark');
    if (!theme) setActiveUserTheme(null);
    else if (theme.startsWith('preset:')) setActiveUserTheme(theme);
    else if (!importUserTheme(theme).ok) throw new Error('import refused');
    await frames();
    return { theme: document.documentElement.dataset.mixdogTheme, user: document.documentElement.dataset.mixdogUserTheme ?? null };
  };

  const root = createRoot(document.getElementById('root'));
  const dialogHost = document.body.appendChild(document.createElement('div'));
  const dialogRoot = createRoot(dialogHost);
  applyStoredUserTheme();
  writeCachedModelCatalog([MODEL]);
  // A destructive confirmation, open over the page while its button is measured.
  window.showDialog = async (open) => {
    flushSync(() => dialogRoot.render(open ? h(SettingsConfirmDialog, {
      options: { title: 'Delete this theme?', description: 'It is removed from this device.', confirmLabel: 'Delete', danger: true, onConfirm() {} },
      onClose() {},
    }) : null));
    await frames();
  };
  // A picture skin as desktop-skin.ts paints it: Glass flow on the plate of the look's own tone, both panel families
  // at 50% transparency; null takes it off.
  window.showSkin = async (plate) => {
    const html = document.documentElement;
    if (plate) {
      html.dataset.mixdogSkin = 'glass-flow';
      html.dataset.mixdogSkinPlate = plate;
      const vars = skinVars('glass-flow', { outerTransparency: 50, mainTransparency: 50, plate, accent: null }, plate);
      for (const [name, value] of Object.entries(vars)) html.style.setProperty(name, value);
    } else {
      delete html.dataset.mixdogSkin;
      delete html.dataset.mixdogSkinPlate;
      for (const name of [...html.style].filter((name) => name.startsWith('--mx-skin-'))) html.style.removeProperty(name);
    }
    await frames();
  };
  window.redrawPanel = (look) => flushSync(() => root.render(h(Page, { key: 'at rest', look })));
  // Each look mounts the page afresh, as opening it under that look would.
  window.mount = async (key) => {
    await preloadSyncMarkdownParser();
    flushSync(() => root.render(h(Page, { key })));
    await settled();
    // A conversation is a size container (it takes its pane's height): each is given the height its content needs.
    for (const conversation of document.querySelectorAll('.audit-block > .conversation')) {
      const thread = conversation.querySelector('.thread');
      conversation.style.height = thread ? thread.scrollHeight + 40 + 'px' : '340px';
    }
    // The finished file edit opened: its own row repeats the counts on the row's header plate.
    const edit = [...document.querySelectorAll('[data-audit="coding"] .tool-activity')].find((group) =>
      group.querySelector(':scope > .tool-activity-header .tool-diff-counts'));
    if (!edit) throw new Error('no file edit row');
    // The disclosure is remembered across mounts: opened once, it stays open.
    if (edit.dataset.open !== 'true') flushSync(() => edit.querySelector(':scope > .tool-activity-header').click());
    await settled();
    for (const conversation of document.querySelectorAll('[data-audit="coding"] > .conversation')) {
      conversation.style.height = conversation.querySelector('.thread').scrollHeight + 40 + 'px';
    }
    // A typed, recognised skill mention in the first composer (highlighted on the layer behind the field).
    const field = document.querySelector('[data-audit="composer"] .composer textarea');
    if (!field) throw new Error('no composer field: ' + document.getElementById('root').innerHTML.slice(0, 600));
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, 'value').set.call(field, 'Run $deploy on the staging host');
    field.dispatchEvent(new Event('input', { bubbles: true }));
    // The ghost shown where the pointer would hold it, beside the page's blocks over the canvas.
    ghost.current.style.visibility = 'visible';
    ghost.current.style.transform = 'translate(900px, 260px)';
    await settled();
    await document.fonts.ready;
  };
`;

/** Runs in the page: every visible text run (text nodes, field values, placeholders) with its boxes, ink and the
    expected roles (`expected`: name, selector, exemption) it stands for. */
function collectText(scope, expected) {
  // Every form a computed colour takes in Chrome: rgb()/rgba(), and color(srgb …) for a color-mix() or a wide-gamut
  // value. Anything else stops the audit rather than leaving the run out.
  const parse = (value, where) => {
    const legacy = /^rgba?\(([^)]+)\)$/.exec(value);
    if (legacy) {
      const parts = legacy[1]
        .split(/[\s,/]+/)
        .filter(Boolean)
        .map(Number);
      if (parts.length >= 3 && parts.every(Number.isFinite)) return { rgb: parts.slice(0, 3), alpha: parts[3] ?? 1 };
    }
    const srgb = /^color\(srgb ([^)]+)\)$/.exec(value);
    if (srgb) {
      const parts = srgb[1]
        .split(/[\s/]+/)
        .filter(Boolean)
        .map(Number);
      if (parts.length >= 3 && parts.every(Number.isFinite)) {
        return { rgb: parts.slice(0, 3).map((part) => Math.min(255, Math.max(0, part * 255))), alpha: parts[3] ?? 1 };
      }
    }
    throw new Error(`audit: cannot read the colour "${value}" of ${where}`);
  };
  const opacityOf = (element) => {
    let product = 1;
    for (let node = element; node && node.nodeType === 1; node = node.parentElement) {
      product *= Number(getComputedStyle(node).opacity);
    }
    return product;
  };
  const label = (element) => {
    const parts = [];
    for (let node = element; node && node !== document.body && parts.length < 5; node = node.parentElement) {
      const cls = typeof node.className === 'string' ? node.className.trim().split(/\s+/).slice(0, 2).join('.') : '';
      parts.unshift(`${node.localName}${cls ? `.${cls}` : ''}`);
    }
    return parts.join(' > ');
  };
  const visible = (element) => {
    for (let node = element; node && node.nodeType === 1; node = node.parentElement) {
      const style = getComputedStyle(node);
      if (style.display === 'none' || style.visibility === 'hidden' || Number(style.opacity) === 0) return false;
      if (style.clip && style.clip !== 'auto') return false;
      if (style.clipPath && style.clipPath !== 'none' && /inset\(50%/.test(style.clipPath)) return false;
    }
    return true;
  };
  // Only a disabled control's own label is exempt: text whose nearest control is itself disabled, outside any
  // description or status inside it. Text under a disabled container that is no control stays held to 4.5:1.
  const exemptOf = (element, placeholder) => {
    if (placeholder) return 'placeholder';
    const control = element.closest(
      'button, input, select, textarea, [role="option"], [role^="menuitem"], [role="tab"], [role="switch"], [role="checkbox"], [role="radio"]'
    );
    if (!control?.matches(':disabled, [aria-disabled="true"]')) return '';
    const note = element.closest('small, [role="note"], [role="status"], [role="alert"]');
    return note && control.contains(note) ? '' : 'disabled';
  };
  const runs = [];
  const add = (element, text, rects, colorValue, exempt) => {
    const ink = parse(colorValue, label(element));
    if (ink.alpha === 0) return;
    // A box another layer covers (an open menu over the page) is that layer's text to read, not this one's.
    // A field whose own text is transparent (the composer's, over its highlight layer) covers nothing.
    const seeThrough = (node) => {
      const style = getComputedStyle(node);
      return (
        /^(textarea|input)$/.test(node.localName) &&
        /rgba\(0, 0, 0, 0\)|transparent/.test(style.color) &&
        /rgba\(0, 0, 0, 0\)|transparent/.test(style.backgroundColor) &&
        style.backgroundImage === 'none'
      );
    };
    const uncovered = (r) => {
      for (const hit of document.elementsFromPoint(r.left + r.width / 2, r.top + r.height / 2)) {
        if (hit === element || element.contains(hit) || hit.contains(element)) return true;
        if (!seeThrough(hit)) return false;
      }
      return false;
    };
    const boxes = [...rects]
      .filter(
        (r) =>
          r.width >= 2 && r.height >= 4 && r.bottom > 0 && r.right > 0 && r.top < innerHeight && r.left < innerWidth
      )
      .filter(uncovered)
      .map((r) => ({ x: r.left, y: r.top, w: r.width, h: r.height }));
    if (!boxes.length) return;
    const style = getComputedStyle(element);
    runs.push({
      where: label(element),
      text: text.trim().slice(0, 48),
      ink: { rgb: ink.rgb, alpha: ink.alpha * opacityOf(element) },
      opacity: opacityOf(element),
      boxes,
      exempt,
      clipText: style.backgroundClip === 'text' || style.webkitBackgroundClip === 'text',
      roles: expected
        .filter((entry) => (entry.exempt ?? '') === exempt && element.closest(entry.selector))
        .map((entry) => entry.name),
    });
  };
  const roots = scope ? [...document.querySelectorAll(scope)] : [document.body];
  for (const rootNode of roots) {
    const walker = document.createTreeWalker(rootNode, NodeFilter.SHOW_TEXT);
    for (let node = walker.nextNode(); node; node = walker.nextNode()) {
      const element = node.parentElement;
      if (!node.textContent.trim() || !element || element.closest('textarea, script, style, svg')) continue;
      if (!visible(element)) continue;
      const range = document.createRange();
      range.selectNodeContents(node);
      const style = getComputedStyle(element);
      const fill =
        style.webkitTextFillColor && !/^rgba?\(0, 0, 0, 0\)$/.test(style.webkitTextFillColor)
          ? style.webkitTextFillColor
          : style.color;
      add(element, node.textContent, range.getClientRects(), fill, exemptOf(element, false));
    }
    for (const field of rootNode.querySelectorAll(
      'textarea, input:not([type]), input[type="text"], input[type="search"]'
    )) {
      if (!visible(field)) continue;
      const box = field.getBoundingClientRect();
      const style = getComputedStyle(field);
      const pad = (side) => Number.parseFloat(style[`padding${side}`]) + Number.parseFloat(style[`border${side}Width`]);
      const inner = [
        {
          left: box.left + pad('Left'),
          top: box.top + pad('Top'),
          width: Math.min(box.width - pad('Left') - pad('Right'), 200),
          height: Math.min(box.height - pad('Top') - pad('Bottom'), Number.parseFloat(style.lineHeight) || 20),
          right: 0,
          bottom: 1,
        },
      ].map((r) => ({ ...r, right: r.left + r.width, bottom: r.top + r.height }));
      if (field.value) {
        const fill = style.webkitTextFillColor || style.color;
        add(field, field.value, inner, fill, exemptOf(field, false));
      } else if (field.placeholder) {
        add(field, field.placeholder, inner, getComputedStyle(field, '::placeholder').color, 'placeholder');
      }
    }
  }
  return runs;
}

/** Runs in the page: each run's lowest contrast, read under its glyphs. The page is captured as shown, with the
    glyphs hidden (what lies under them), and with every glyph filled black and then white: where those two differ is
    where a glyph is drawn and how much of the pixel it covers, whatever its ink, so a glyph its backdrop hides is
    still found. A pixel is this run's when its glyph covers at least half of it and the shown pixel is this run's ink
    laid over the backdrop at that coverage (a neighbour's glyph reaching into the box is not). The worst backdrop
    under those pixels decides, however few pixels it covers. A box with no glyph found is read whole. */
async function measureRuns(shownPng, hiddenPng, blackPng, whitePng, runs) {
  const pixels = async (png) => {
    const bitmap = await createImageBitmap(await (await fetch(`data:image/png;base64,${png}`)).blob());
    const canvas = new OffscreenCanvas(bitmap.width, bitmap.height);
    const context = canvas.getContext('2d', { willReadFrequently: true });
    context.drawImage(bitmap, 0, 0);
    bitmap.close();
    return context.getImageData(0, 0, canvas.width, canvas.height);
  };
  const shown = await pixels(shownPng);
  const hidden = await pixels(hiddenPng);
  const black = await pixels(blackPng);
  const white = await pixels(whitePng);
  const { width, height } = hidden;
  const channel = (value) => {
    const c = value / 255;
    return c <= 0.04045 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4;
  };
  const lum = ([r, g, b]) => 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
  return runs.map((run) => {
    const { rgb, alpha } = run.ink;
    const read = (glyphsOnly) => {
      const seen = new Set();
      let worst = Number.POSITIVE_INFINITY;
      let under = null;
      for (const box of run.boxes) {
        // Whole pixels of the box only: a pixel its edge cuts is shared with what lies beside it (a chip's border).
        const inner = (from, size, limit) => {
          const start = Math.max(0, Math.ceil(from));
          const end = Math.min(limit, Math.floor(from + size));
          return end > start ? [start, end] : [Math.max(0, Math.floor(from)), Math.min(limit, Math.ceil(from + size))];
        };
        const [x0, x1] = inner(box.x, box.w, width);
        const [y0, y1] = inner(box.y, box.h, height);
        for (let y = y0; y < y1; y += 1) {
          for (let x = x0; x < x1; x += 1) {
            const at = (y * width + x) * 4;
            const key = (hidden.data[at] << 16) | (hidden.data[at + 1] << 8) | hidden.data[at + 2];
            if (seen.has(key)) continue;
            let coverage;
            if (glyphsOnly) {
              const spread = Math.max(
                Math.abs(white.data[at] - black.data[at]),
                Math.abs(white.data[at + 1] - black.data[at + 1]),
                Math.abs(white.data[at + 2] - black.data[at + 2])
              );
              coverage = spread / (255 * run.opacity);
              if (coverage < 0.5) continue;
            }
            const back = [hidden.data[at], hidden.data[at + 1], hidden.data[at + 2]];
            const ink = rgb.map((value, i) => value * alpha + back[i] * (1 - alpha));
            if (glyphsOnly) {
              const drawnInThisInk = ink.every(
                (value, i) => Math.abs(back[i] + Math.min(1, coverage) * (value - back[i]) - shown.data[at + i]) <= 24
              );
              if (!drawnInThisInk) continue;
            }
            seen.add(key);
            const foreground = lum(ink);
            const background = lum(back);
            const ratio = (Math.max(foreground, background) + 0.05) / (Math.min(foreground, background) + 0.05);
            if (ratio < worst) {
              worst = ratio;
              under = back;
            }
          }
        }
      }
      return { ratio: worst, under };
    };
    const glyphs = read(true);
    return { ...run, ...(glyphs.under ? glyphs : read(false)) };
  });
}

/** Every glyph of `boxes` filled with one colour (transparent: hidden), its shadow and decorations gone. */
const glyphsFilled = (fill, boxes = '*') => `
  ${['', '::before', '::after', '::placeholder', '::marker'].map((part) => boxes + part).join(', ')} {
    -webkit-text-fill-color: ${fill} !important;
    text-shadow: none !important;
    text-decoration-color: transparent !important;
    caret-color: transparent !important;
  }
  [data-audit-clip-text] { background: none !important; }`;

async function auditPass(page, scope) {
  const runs = await page.evaluate(collectText, scope, EXPECTED);
  // A scoped pass captures only the box around its scope; its runs are moved into that capture.
  const clip = await page.evaluate((scope) => {
    for (const element of document.querySelectorAll('*')) {
      const style = getComputedStyle(element);
      if (style.backgroundClip === 'text' || style.webkitBackgroundClip === 'text') element.dataset.auditClipText = '';
    }
    if (!scope) return null;
    const rects = [...document.querySelectorAll(scope)].map((element) => element.getBoundingClientRect());
    const x = Math.max(0, Math.floor(Math.min(...rects.map((r) => r.left))));
    const y = Math.max(0, Math.floor(Math.min(...rects.map((r) => r.top))));
    const right = Math.min(innerWidth, Math.ceil(Math.max(...rects.map((r) => r.right))));
    const bottom = Math.min(innerHeight, Math.ceil(Math.max(...rects.map((r) => r.bottom))));
    return { x, y, width: right - x, height: bottom - y };
  }, scope);
  const placed = clip
    ? runs.map((run) => ({ ...run, boxes: run.boxes.map((box) => ({ ...box, x: box.x - clip.x, y: box.y - clip.y })) }))
    : runs;
  const capture = () =>
    page.screenshot({
      encoding: 'base64',
      optimizeForSpeed: true,
      captureBeyondViewport: false,
      ...(clip ? { clip } : {}),
    });
  // Only the scope's own text is read and painted anew: the rest of the page stands without its glyphs in every capture.
  const inside = scope ? `:is(${scope}, :is(${scope}) *)` : '*';
  const outside = scope && (await page.addStyleTag({ content: glyphsFilled('transparent', `:not(${inside})`) }));
  const shown = await capture();
  const style = await page.addStyleTag({ content: glyphsFilled('transparent', inside) });
  const recolor = async (fill) => {
    await style.evaluate((node, css) => {
      node.textContent = css;
    }, glyphsFilled(fill, inside));
    return capture();
  };
  const hidden = await capture();
  const black = await recolor('#000');
  const white = await recolor('#fff');
  for (const sheet of [style, outside].filter(Boolean)) {
    await sheet.evaluate((node) => node.remove());
    await sheet.dispose();
  }
  if (process.env.AUDIT_DEBUG && !auditPass.saved) {
    auditPass.saved = true;
    const { writeFileSync } = await import('node:fs');
    writeFileSync(`${process.env.AUDIT_DEBUG}/hidden.png`, Buffer.from(hidden, 'base64'));
    writeFileSync(`${process.env.AUDIT_DEBUG}/shown.png`, Buffer.from(shown, 'base64'));
    writeFileSync(`${process.env.AUDIT_DEBUG}/runs.json`, JSON.stringify(runs, null, 1));
  }
  return page.evaluate(measureRuns, shown, hidden, black, white, placed);
}

let assets;
async function openAudit(t) {
  assets ??= build({
    stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
    outdir: 'theme-contrast-audit',
    bundle: true,
    write: false,
    format: 'iife',
    jsx: 'automatic',
    logLevel: 'error',
    define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
    // Pictures and skin loops are not read for text: they bundle as unserved file names.
    loader: {
      '.woff': 'dataurl',
      '.woff2': 'dataurl',
      '.ttf': 'dataurl',
      '.svg': 'dataurl',
      '.png': 'file',
      '.jpg': 'file',
      '.jpeg': 'file',
      '.webp': 'file',
      '.gif': 'file',
      '.webm': 'file',
      '.mp4': 'file',
    },
    plugins: [
      {
        name: 'audit-stubs',
        setup(builder) {
          builder.onResolve({ filter: /^virtual:sync-markdown-worker$/ }, (args) => ({
            path: args.path,
            namespace: 'sync-worker',
          }));
          builder.onLoad({ filter: /.*/, namespace: 'sync-worker' }, () => ({
            resolveDir,
            loader: 'ts',
            contents: `
              import { parseMarkdownToHast } from './markdown-ast';
              window.Worker = class {
                listeners = [];
                addEventListener(type, listener) { if (type === 'message') this.listeners.push(listener); }
                postMessage({ id, text }) {
                  setTimeout(() => { for (const listener of this.listeners) listener({ data: { id, root: parseMarkdownToHast(text) } }); });
                }
                terminate() {}
              };`,
          }));
          builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
          builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
            contents: 'export default class {};',
            loader: 'js',
          }));
          builder.onResolve({ filter: /monaco/ }, (args) => ({ path: args.path, namespace: 'without-editor' }));
          builder.onLoad({ filter: /.*/, namespace: 'without-editor' }, () => ({
            contents: 'module.exports = new Proxy({}, { get: () => () => null });',
            loader: 'js',
          }));
        },
      },
    ],
  });
  const bundle = await assets;
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  page.on('console', (message) => {
    if (message.type() === 'error') errors.push(message.text().slice(0, 400));
  });
  await page.setViewport({ width: 1280, height: 900, deviceScaleFactor: 1 });
  // A real origin: the appearance preference and the colour themes live in localStorage, which about:blank lacks.
  // The skin's picture is served from the bundle, so a skin's glass is measured over it.
  const served = new Map(bundle.outputFiles.map((entry) => [entry.path.split(/[\\/]/).pop(), entry.contents]));
  await page.setRequestInterception(true);
  page.on('request', (request) => {
    const url = request.url();
    const file = url.startsWith('http://mixdog.audit/') && served.get(url.slice('http://mixdog.audit/'.length));
    if (file)
      request.respond({
        contentType: url.endsWith('.jpg') ? 'image/jpeg' : 'application/octet-stream',
        body: Buffer.from(file),
      });
    else if (url.startsWith('http://mixdog.audit/'))
      request.respond({
        contentType: 'text/html',
        body: '<!doctype html><html data-mixdog-theme="basic"><head></head><body><div id="root"></div></body></html>',
      });
    else request.abort();
  });
  await page.goto('http://mixdog.audit/');
  for (const file of bundle.outputFiles.filter((entry) => entry.path.endsWith('.css'))) {
    await page.addStyleTag({ content: file.text });
  }
  await page.addStyleTag({
    content: `
      *, *::before, *::after { transition: none !important; animation: none !important; }
      body { margin: 0; background: var(--mx-workspace-sheet); }
      #root { display: block; }
      .audit-block { position: relative; width: 760px; padding: 16px; }
      .audit-block .transcript { overflow: visible !important; }
      .audit-block.mixdog-settings { height: auto !important; max-height: none !important; overflow: visible !important; }
      .audit-block .route-sheet { position: relative !important; inset: auto !important; transform: none !important; }`,
  });
  // Freeze Date.now so running-tool elapsed text cannot tick across a width boundary mid-auditPass.
  await page.addScriptTag({
    content: 'window.process = { env: {}, platform: "win32" }; Date.now = () => 1767268800000;',
  });
  await page.addScriptTag({ content: bundle.outputFiles.find((entry) => entry.path.endsWith('.js')).text });
  assert.deepEqual(errors, [], 'the harness loads');
  return { page, errors };
}

async function mountPage(page, errors, key) {
  await page
    .evaluate((key) => window.mount(key), key)
    .catch((error) => {
      throw new Error(`${error.message}\n${errors.join('\n')}`);
    });
  const height = await page.evaluate(() => Math.ceil(document.documentElement.scrollHeight));
  await page.setViewport({ width: 1280, height, deviceScaleFactor: 1 });
}

/** Audited by their pixels: the built-in look, which no theme's guard fits, and the preset the guard fits the most of,
 *  the code card's hues too. Which ink stands on which plate is the page's and the stylesheets', the same in every look:
 *  the other looks only give the tokens other colours. */
const LOOKS = [
  { name: 'Default look', theme: null },
  { name: 'Kanagawa', theme: 'preset:kanagawa' },
].filter((look) => !process.env.AUDIT_ONLY || process.env.AUDIT_ONLY.split(',').includes(look.name));
/** Read by their computed colours. */
const OTHER_LOOKS = [
  ...THEME_PRESETS.filter(({ id }) => id !== 'preset:kanagawa').map(({ name, id }) => ({ name, theme: id })),
  ...SPARSE_THEMES.map((theme) => ({ name: theme.name, theme: JSON.stringify(theme) })),
];
/** What may sit under 4.5:1, and the floor it must still clear. A disabled control's own label (exempt from WCAG
    1.4.3) is drawn at `--mx-op-disabled` of its ink, which reaches 2.5:1 at least on the menu plates of every look;
    placeholder text is held to the full 4.5:1. */
const EXEMPT_FLOOR = { placeholder: 4.5, disabled: 2.5 };

const SPEED_ROW = '[data-audit-speed] .route-sheet-option';
const CHIP_BELOW = '[data-audit="composer"] .model-trigger';
const CHIP_IN = '[data-audit="narrow"] .model-trigger';
const DANGER_BUTTON = '.mx-dialog-card .mx-button.is-danger';
/** The roles and states every look must have measured: a role the page stops drawing, or text the audit skips, fails
    the run instead of leaving it green. */
const EXPECTED = [
  ['reply heading', '[data-audit="coding"] .markdown h1'],
  ['reply prose', '[data-audit="coding"] .markdown p'],
  ['reply bold', '[data-audit="coding"] .markdown p strong'],
  ['reply italic', '[data-audit="coding"] .markdown p em'],
  ['reply strike', '[data-audit="coding"] .markdown p :is(del, s)'],
  ['inline code', '[data-audit="coding"] .markdown p > code'],
  ['bold inline code', '[data-audit="coding"] .markdown strong > code'],
  ['link', '[data-audit="coding"] .markdown p > a'],
  ['linked code in a paragraph', '[data-audit="coding"] .markdown p a code'],
  ['linked code in a table heading', '[data-audit="coding"] .markdown th a code'],
  ['list item', '[data-audit="coding"] .markdown li'],
  ['quote', '[data-audit="coding"] .markdown blockquote'],
  ['nested quote', '[data-audit="coding"] .markdown blockquote blockquote'],
  ['table heading', '[data-audit="coding"] .markdown th'],
  ['table cell', '[data-audit="coding"] .markdown td'],
  ['code card', '[data-audit="coding"] .markdown pre'],
  ['sent message', '[data-audit="coding"] .message.user .message-body'],
  ['quoted reply in a sent message', '[data-audit="coding"] .message.user .message-quote'],
  ['skill mention in a sent message', '[data-audit="coding"] .message.user .skill-mention-token'],
  ['tool row', '[data-audit="coding"] .tool-activity-header'],
  ['changed-line additions', '[data-audit="coding"] .tool-diff-counts > i'],
  ['changed-line deletions', '[data-audit="coding"] .tool-diff-counts > em'],
  [
    'changed-line additions on an expanded row',
    '[data-audit="coding"] .tool-activity-item-header .tool-diff-counts > i',
  ],
  [
    'changed-line deletions on an expanded row',
    '[data-audit="coding"] .tool-activity-item-header .tool-diff-counts > em',
  ],
  ['notice', '[data-audit="coding"] .notice:not(.warn, .error)'],
  ['warning notice', '[data-audit="coding"] .notice.warn'],
  ['error notice', '[data-audit="coding"] .notice.error'],
  ['bot chat reply', '[data-audit="bot"] .message.assistant .markdown p'],
  ['bot chat linked code', '[data-audit="bot"] .markdown th a code'],
  ['bot chat sent message', '[data-audit="bot"] .message.user .message-body'],
  ['bot chat quoted reply', '[data-audit="bot"] .message.user .message-quote'],
  ['bot chat skill mention', '[data-audit="bot"] .message.user .skill-mention-token'],
  ['composer skill mention', '[data-audit="composer"] .composer .skill-mention-token'],
  ['composer placeholder', '[data-audit="composer"] .composer textarea', 'placeholder'],
  ['queued tray', '[data-audit="composer"] .composer-queue-body'],
  ['side-question tray', '[data-audit="composer"] .btw-card'],
  ['Fast on the model chip below the composer', `${CHIP_BELOW}:not(:hover) .model-route-label-fast`],
  ['Fast on the model chip below the composer, hovered', `${CHIP_BELOW}:hover .model-route-label-fast`],
  ['Ultrafast on the model chip below the composer', `${CHIP_BELOW}:not(:hover) .model-route-label-ultra`],
  ['Ultrafast on the model chip below the composer, hovered', `${CHIP_BELOW}:hover .model-route-label-ultra`],
  ['Fast on the model chip in the composer', `${CHIP_IN}:not(:hover) .model-route-label-fast`],
  ['Fast on the model chip in the composer, hovered', `${CHIP_IN}:hover .model-route-label-fast`],
  ['Ultrafast on the model chip in the composer', `${CHIP_IN}:not(:hover) .model-route-label-ultra`],
  ['Ultrafast on the model chip in the composer, hovered', `${CHIP_IN}:hover .model-route-label-ultra`],
  ['Drop to remove label', '.studio-drag-say'],
  ['destructive button at rest', `${DANGER_BUTTON}:not(:hover)`],
  ['destructive button hovered', `${DANGER_BUTTON}:hover:not(:active)`],
  ['destructive button pressed', `${DANGER_BUTTON}:active`],
  ['destructive button under a picture skin, at rest', `:root[data-mixdog-skin] ${DANGER_BUTTON}:not(:hover)`],
  ['destructive button under a picture skin, hovered', `:root[data-mixdog-skin] ${DANGER_BUTTON}:hover:not(:active)`],
  ['destructive button under a picture skin, pressed', `:root[data-mixdog-skin] ${DANGER_BUTTON}:active`],
  ['menu row', '.mx-menu .mx-menu-item:not([aria-selected="true"], :hover, :disabled)'],
  ['chosen row', '.mx-menu .mx-menu-item[aria-selected="true"]:not(:hover)'],
  ['active row', '.mx-menu .mx-menu-item:hover:not([aria-selected="true"])'],
  ['chosen and active row', '.mx-menu .mx-menu-item[aria-selected="true"]:hover'],
  ['disabled row label', '.mx-menu .mx-menu-item:disabled', 'disabled'],
  ['Persistent at rest', '[data-audit-effort] .persistent-option:not(:hover) .persistent-label'],
  ['Persistent hovered', '[data-audit-effort] .persistent-option:hover .persistent-label'],
  ['Standard at rest', `${SPEED_ROW}:first-child:not(:hover) .route-sheet-option-copy > span`],
  ['Standard hovered', `${SPEED_ROW}:first-child:hover .route-sheet-option-copy > span`],
  ['Fast at rest', `${SPEED_ROW}:not(:hover) .model-route-label-fast`],
  ['Fast hovered', `${SPEED_ROW}:hover .model-route-label-fast`],
  ['Ultrafast at rest', `${SPEED_ROW}:not(:hover) .model-route-label-ultra`],
  ['Ultrafast hovered', `${SPEED_ROW}:hover .model-route-label-ultra`],
  ['speed description at rest', `${SPEED_ROW}:not(:hover) small`],
  ['speed description hovered', `${SPEED_ROW}:hover small`],
  ['settings row', '[data-audit="settings"]'],
].map(([name, selector, exempt]) => ({ name, selector, exempt }));

async function openSelect(page, label) {
  // A keyboard-style activation (detail 0) opens it wherever the pointer is.
  await page.$eval(`button[aria-label="${label}"]`, (trigger) => trigger.click());
  await page.waitForSelector('[role="listbox"] [role="option"]');
  return page.$$('[role="listbox"] [role="option"]');
}

async function auditLook(page, errors, look, mode) {
  await page.mouse.move(1270, 2);
  const applied = await page.evaluate((look) => window.applyLook(look), { mode, theme: look.theme });
  assert.equal(applied.theme, mode === 'light' ? 'light' : 'basic', look.name);
  assert.equal(applied.user === null, look.theme === null, look.name);
  await mountPage(page, errors, `${look.name} ${mode}`);
  await page.mouse.move(1270, 2);
  const all = await auditPass(page, null);
  // A select open with a plain row under the pointer: chosen, active and disabled rows at once.
  await (await openSelect(page, 'Audit select'))[1].hover();
  const rows = await auditPass(page, '.mx-menu');
  await page.keyboard.press('Escape');
  // Settings' Color theme menu reopened with its chosen row under the pointer: the selected and active plates stacked.
  const options = await openSelect(page, 'Color theme');
  const chosen = await page.$('[role="listbox"] [role="option"][aria-selected="true"]');
  assert.ok(options.length > 1 && chosen, look.name);
  await chosen.hover();
  const stacked = await auditPass(page, '.mx-menu');
  await page.keyboard.press('Escape');
  // The effort pane with its chosen Persistent row under the pointer.
  await page.hover('[data-audit-effort] .persistent-option');
  const effort = await auditPass(page, '[data-audit-effort]');
  // The Speed pane with each tier under the pointer in turn.
  const speed = [];
  const tiers = await page.$$(SPEED_ROW);
  assert.equal(tiers.length, 3, look.name);
  for (const tier of tiers) {
    await tier.hover();
    speed.push(...(await auditPass(page, '[data-audit-speed]')));
  }
  // The model chips naming a speed, each under the pointer in turn: below the composer and, in the narrow pane, in it.
  const chips = [];
  for (const chip of await page.$$(`${CHIP_BELOW}, ${CHIP_IN}`)) {
    if (!(await chip.$('.model-route-label-fast, .model-route-label-ultra'))) continue;
    await chip.hover();
    chips.push(...(await auditPass(page, '.model-trigger:hover')));
  }
  // A destructive confirmation over the page: its button at rest, hovered and pressed.
  await page.mouse.move(1270, 2);
  await page.evaluate(() => window.showDialog(true));
  const dialog = [...(await auditPass(page, '.mx-dialog-card'))];
  await page.hover(DANGER_BUTTON);
  dialog.push(...(await auditPass(page, '.mx-dialog-card')));
  await page.mouse.down();
  dialog.push(...(await auditPass(page, '.mx-dialog-card')));
  await page.mouse.up();
  // The same confirmation under a picture skin on the look's own tone.
  await page.mouse.move(1270, 2);
  await page.evaluate((plate) => window.showSkin(plate), mode);
  dialog.push(...(await auditPass(page, '.mx-dialog-card')));
  await page.hover(DANGER_BUTTON);
  dialog.push(...(await auditPass(page, '.mx-dialog-card')));
  await page.mouse.down();
  dialog.push(...(await auditPass(page, '.mx-dialog-card')));
  await page.mouse.up();
  await page.mouse.move(1270, 2);
  await page.evaluate(() => window.showSkin(null));
  await page.evaluate(() => window.showDialog(false));
  await page.mouse.move(1270, 2);
  return [...all, ...rows, ...stacked, ...effort, ...speed, ...chips, ...dialog];
}

export async function auditLooks(t) {
  const { page, errors } = await openAudit(t);
  const failures = [];
  const counts = [];
  const exempted = [];
  for (const look of LOOKS) {
    for (const mode of ['dark', 'light']) {
      const runs = await auditLook(page, errors, look, mode);
      counts.push(`${look.name} ${mode}: ${runs.length}`);
      const measured = new Set(runs.filter((run) => Number.isFinite(run.ratio)).flatMap((run) => run.roles));
      for (const { name } of EXPECTED)
        if (!measured.has(name)) failures.push(`${look.name} ${mode} [not measured] ${name}`);
      for (const run of runs) {
        const floor = run.exempt ? EXEMPT_FLOOR[run.exempt] : 4.5;
        if (run.clipText) failures.push(`${look.name} ${mode} [clip-text] ${run.where} "${run.text}"`);
        else if (run.ratio < floor)
          failures.push(
            `${look.name} ${mode} ${run.ratio.toFixed(3)}:1 ${run.exempt || ''} ${run.where} "${run.text}" ink ${run.ink.rgb}/${run.ink.alpha.toFixed(2)} on ${run.under}`
          );
        else if (run.ratio < 4.5)
          exempted.push(`${look.name} ${mode} ${run.ratio.toFixed(3)}:1 ${run.exempt} "${run.text}"`);
      }
    }
  }
  console.log(counts.join('\n'));
  console.log(`exempt under 4.5:1:\n${exempted.join('\n')}`);
  if (process.env.AUDIT_DEBUG) {
    const { writeFileSync } = await import('node:fs');
    writeFileSync(`${process.env.AUDIT_DEBUG}/failures.txt`, failures.join('\n'));
  }
  assert.deepEqual(errors, []);
  assert.equal(failures.length, 0, failures.join('\n'));
}

/** Runs in the page: the contrast each run's ink has on the backgrounds of the boxes it stands in, laid over each other. */
function composedContrast(runs) {
  const canvas = new OffscreenCanvas(1, 1).getContext('2d', { willReadFrequently: true });
  const seen = new Map();
  const laid = (color, opacity, under) => {
    const key = `${color} ${opacity} ${under}`;
    if (!seen.has(key)) seen.set(key, drawn(color, opacity, under));
    return seen.get(key);
  };
  const drawn = (color, opacity, under) => {
    canvas.globalAlpha = 1;
    canvas.fillStyle = `rgb(${under})`;
    canvas.fillRect(0, 0, 1, 1);
    canvas.globalAlpha = opacity;
    canvas.fillStyle = color;
    canvas.fillRect(0, 0, 1, 1);
    return [...canvas.getImageData(0, 0, 1, 1).data].slice(0, 3);
  };
  const channel = (value) => (value <= 10.31 ? value / 255 / 12.92 : ((value / 255 + 0.055) / 1.055) ** 2.4);
  const lum = ([r, g, b]) => 0.2126 * channel(r) + 0.7152 * channel(g) + 0.0722 * channel(b);
  return runs.map(({ ink, boxes: [box], ...run }) => {
    const at = document.elementsFromPoint(box.x + box.w / 2, box.y + box.h / 2);
    const plates = at.toReversed().map((element) => {
      const { backgroundColor, backgroundImage, opacity } = getComputedStyle(element);
      return { backgroundColor, picture: backgroundImage !== 'none' && backgroundColor === 'rgba(0, 0, 0, 0)', opacity };
    });
    const under = plates.reduce(
      (color, { backgroundColor, opacity }) => laid(backgroundColor, Number(opacity), color),
      [0, 0, 0]
    );
    const [a, b] = [lum(laid(`rgb(${ink.rgb})`, ink.alpha, under)), lum(under)].sort((x, y) => y - x);
    return { ...run, ink, under, ratio: (a + 0.05) / (b + 0.05), picture: plates.some(({ picture }) => picture) };
  });
}

/** The page at rest in every other look, by the colours its styles compute to. The rows, menus and buttons under a pointer
    are the arithmetic's (appearance/theme-presets.test.mjs), which the pixels above hold it to. */
export async function auditOtherLooks(t) {
  const { page, errors } = await openAudit(t);
  await mountPage(page, errors, 'at rest');
  await page.mouse.move(1270, 2);
  const failures = [];
  for (const look of OTHER_LOOKS)
    for (const mode of ['dark', 'light']) {
      const applied = await page.evaluate(
        async (next, name) => {
          const drawn = await window.applyLook(next);
          window.redrawPanel(name);
          return drawn;
        },
        { mode, theme: look.theme },
        `${look.name} ${mode}`
      );
      assert.ok(applied.user !== null && applied.theme === (mode === 'light' ? 'light' : 'basic'), look.name);
      const runs = await page.evaluate(composedContrast, await page.evaluate(collectText, null, EXPECTED));
      assert.ok(runs.length > 200, `${look.name} ${mode}: ${runs.length} runs`);
      for (const run of runs)
        if (run.ratio < (run.exempt ? EXEMPT_FLOOR[run.exempt] : 4.5))
          failures.push(
            `${look.name} ${mode} ${run.ratio.toFixed(3)}:1 ${run.where} "${run.text}" ink ${run.ink.rgb}/${run.ink.alpha.toFixed(2)} on ${run.under}${run.picture ? ' PICTURE' : ''}`
          );
    }
  assert.deepEqual(errors, []);
  assert.equal(failures.length, 0, failures.join('\n'));
}

export async function auditGlyphBackdrop(t) {
  const page = await freshPage(t);
  await page.setViewport({ width: 400, height: 120, deviceScaleFactor: 1 });
  // 60% white, 40% a near-ink plate under one run: its glyphs over the plate are all but invisible (1.03:1).
  await page.setContent(`<body style="margin:0"><p id="run" style="margin:20px;font:24px sans-serif;color:#1a1a1a;
    background:linear-gradient(to right,#fff 0 60%,#202020 60% 100%);white-space:nowrap">Mostly readable text here</p></body>`);
  const [run] = await auditPass(page, '#run');
  assert.ok(run.ratio < 1.1, `read ${run.ratio.toFixed(2)}:1 on ${run.under}`);
}
