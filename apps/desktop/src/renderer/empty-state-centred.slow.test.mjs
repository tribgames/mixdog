import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import puppeteer from 'puppeteer-core';
import { launchPuppeteerBrowser } from '../../../../src/runtime/shared/browser-launch.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

// The shared empty state (.mx-empty-state) in real renderer CSS, real
// components, headless Chrome: a pane or list with nothing to show centres its
// line in the area it stands in for, at every size.

const noLazyChunks = {
  name: 'no-lazy-chunks',
  setup(builder) {
    builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
    builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
      contents: 'export default class {};',
      loader: 'js',
    }));
    builder.onResolve({ filter: /.*/ }, (args) =>
      args.kind === 'dynamic-import' ? { path: args.path, external: true } : null
    );
  },
};

let stylesBuild;
/** A page with the renderer's stylesheets, `body` as markup and `harness`
 *  (TSX, resolved from this folder) run on it; `phone` marks and sizes it as
 *  the paired phone's. */
async function openPage(t, harness, body, { phone = false } = {}) {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  const assets = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl', '.png': 'dataurl' };
  stylesBuild ??= build({
    stdin: {
      resolveDir,
      loader: 'css',
      contents:
        '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css"; @import "./pane-layout.css";',
    },
    outfile: 'empty-state-centred.css',
    bundle: true,
    write: false,
    logLevel: 'error',
    loader: { ...assets, '.jpg': 'dataurl' },
  });
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: harness },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      jsx: 'automatic',
      outdir: 'empty-state-centred',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://mixdog.test/assets/index.js"' },
      loader: { ...assets, '.jpg': 'dataurl', '.md': 'text', '.webm': 'file' },
      plugins: [noLazyChunks],
    }),
    stylesBuild,
  ]);
  const css = [styles, bundle].flatMap((result) => result.outputFiles.filter((file) => file.path.endsWith('.css')));
  const page = await freshPage(t, { launch: (options) => launchPuppeteerBrowser(puppeteer, options) });
  await page.setViewport(
    phone ? { width: 412, height: 900, isMobile: true, hasTouch: true } : { width: 1200, height: 900 }
  );
  // Served from an origin, not set on about:blank: the panes keep their choices in localStorage.
  const html = `<!doctype html><html${phone ? ' data-mixdog-mobile-tabs' : ''}><head>
    <meta name="viewport" content="width=device-width, initial-scale=1">
    <style>${css.map((file) => file.text).join('\n')}</style></head><body>${body}</body></html>`;
  await page.setRequestInterception(true);
  page.on('request', (request) => request.respond({ contentType: 'text/html', body: html }));
  await page.goto('http://empty-state-centred.test/');
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  return page;
}

const resize = (page, width, height) =>
  page.$eval('#frame', (frame, [w, h]) => Object.assign(frame.style, { width: `${w}px`, height: `${h}px` }), [
    width,
    height,
  ]);

// The Visualize side panel with nothing opened showed its line directly under
// the header, left-aligned, the rest of the tall pane empty.
test('Visualize with nothing opened centres its line under the header at every pane size', async (t) => {
  const page = await openPage(
    t,
    `
      import { createRoot } from 'react-dom/client';
      import { VisualizePane } from './VisualizePane';
      window.mixdogDesktop = { visualizeCommand: async () => ({}) };
      createRoot(document.querySelector('.workbench-side-section-body')).render(
        <VisualizePane sessionId="s1" active onClose={() => {}} />
      );
    `,
    // The right dock around the panel, as the shell mounts it.
    `<div id="frame" style="display:flex;width:360px;height:800px">
      <aside class="workbench-side-panel" data-side="right" style="width:100%"><div class="workbench-side-panel-content">
      <div class="workbench-side-panel-body"><section class="workbench-side-section" data-sectioned="false">
      <div class="workbench-side-section-body"></div></section></div></div></aside></div>`
  );
  await page.waitForSelector('.visualize-pane .visualize-empty');
  // The line's glyphs against the area the empty pane leaves under its header.
  const measure = () =>
    page.$eval('.visualize-pane .visualize-empty', (empty) => {
      const range = document.createRange();
      range.selectNodeContents(empty);
      const text = range.getBoundingClientRect();
      const pane = empty.closest('.visualize-pane').getBoundingClientRect();
      const above = empty.previousElementSibling.getBoundingClientRect();
      return {
        dx: (text.left + text.right) / 2 - (pane.left + pane.right) / 2,
        dy: (text.top + text.bottom) / 2 - (above.bottom + pane.bottom) / 2,
        paneHeight: pane.height,
      };
    });
  for (const [width, height] of [
    [360, 800],
    [240, 360],
    [640, 1200],
  ]) {
    await resize(page, width, height);
    const { dx, dy, paneHeight } = await measure();
    assert.ok(Math.abs(paneHeight - height) < 1, `the pane fills the ${width}x${height} dock (${paneHeight})`);
    assert.ok(Math.abs(dx) < 1, `centred horizontally at ${width}x${height} (off by ${dx})`);
    assert.ok(Math.abs(dy) < 1, `centred vertically at ${width}x${height} (off by ${dy})`);
  }
});

// An empty request log kept its line in a cell just under the headers, and in
// a card narrower than the 908px table it centred on the table, out of view.
test('an empty usage table centres its line in the visible table body, the header untouched', async (t) => {
  const page = await openPage(
    t,
    `
      import { createRoot } from 'react-dom/client';
      import { UsageRequestLog } from './UsageRequestLog';
      const api = {
        invokeCapability: async () => ({ value: { requests: [], models: [], period: { view: 'hour' }, generatedAt: Date.now() } }),
      };
      window.mixdogDesktop = api;
      createRoot(document.querySelector('.command-surface-content')).render(<UsageRequestLog api={api} />);
    `,
    // The usage dialog's body column, at the size under test.
    `<div id="frame" class="command-surface" data-surface="stats" style="display:flex;flex-direction:column;width:420px;height:640px">
      <div class="command-surface-content"></div></div>`
  );
  await page.waitForSelector('.request-log-table .usage-empty .mx-empty-state');
  const measure = () =>
    page.$eval('.request-log-table .usage-empty .mx-empty-state', (empty) => {
      const range = document.createRange();
      range.selectNodeContents(empty);
      const text = range.getBoundingClientRect();
      const shell = empty.closest('.usage-table-shell');
      const box = shell.getBoundingClientRect();
      const table = shell.querySelector('table');
      const head = shell.querySelector('thead').getBoundingClientRect();
      // The header's own height: the same table at its content height.
      table.style.height = 'auto';
      const ownHeadHeight = shell.querySelector('thead').getBoundingClientRect().height;
      table.style.height = '';
      const left = box.left + shell.clientLeft;
      return {
        dx: (text.left + text.right) / 2 - (left + left + shell.clientWidth) / 2,
        dy: (text.top + text.bottom) / 2 - (head.bottom + box.top + shell.clientTop + shell.clientHeight) / 2,
        headHeight: head.height,
        ownHeadHeight,
        overflowY: shell.scrollHeight - shell.clientHeight,
        tableWidth: shell.querySelector('table').getBoundingClientRect().width,
      };
    });
  for (const [width, height] of [
    [420, 640],
    [1100, 900],
  ]) {
    await resize(page, width, height);
    const { dx, dy, headHeight, ownHeadHeight, overflowY, tableWidth } = await measure();
    if (width < 908) assert.ok(tableWidth >= 908, `the table keeps its width at ${width}px (${tableWidth})`);
    assert.ok(Math.abs(headHeight - ownHeadHeight) < 1, `the header keeps its own height (${headHeight})`);
    assert.ok(overflowY <= 1, `the body fills the card without scrolling (${overflowY})`);
    assert.ok(Math.abs(dx) < 1, `centred in the visible width at ${width}x${height} (off by ${dx})`);
    assert.ok(Math.abs(dy) < 1, `centred under the header at ${width}x${height} (off by ${dy})`);
  }
});

// The Bots page without a bot kept its line under the page header while
// Projects and Schedules centred theirs.
test('a rail page with nothing in it centres its empty state in the page', async (t) => {
  const page = await openPage(
    t,
    `
      import { createRoot } from 'react-dom/client';
      import { ArrangedSections } from './agent-section-order';
      import { MixyEmptyState } from './mixy-first';
      createRoot(document.getElementById('bots')).render(
        <ArrangedSections
          order={['bots', 'rooms', 'agents']}
          present={{ bots: true, rooms: false, agents: false }}
          blocks={{ bots: () => <MixyEmptyState onCreate={() => {}} />, rooms: () => null, agents: () => null }}
        />
      );
    `,
    // The page inside the rail column the shell gives it.
    `<div id="frame" style="display:flex;width:260px;height:700px">
      <aside class="utility-dock" style="display:flex;flex-direction:column;width:260px">
        <div class="utility-dock-body" style="flex:1 1 0;min-height:0">
          <div class="utility-dock-pane" style="height:100%">
            <div id="bots" class="schedules-page agent-activity-page" data-page></div></div></div></aside></div>`
  );
  await page.waitForSelector('#bots .mixy-empty');
  const measure = (selector) =>
    page.$eval(selector, (empty) => {
      const area = empty.closest('[data-page]');
      const box = area.getBoundingClientRect();
      const style = getComputedStyle(area);
      const top = box.top + Number.parseFloat(style.paddingTop);
      const bottom = box.bottom - Number.parseFloat(style.paddingBottom);
      const content = empty.getBoundingClientRect();
      const range = document.createRange();
      range.selectNodeContents(empty);
      const text = range.getBoundingClientRect();
      return {
        pageHeight: box.height,
        fills: content.height / (bottom - top),
        dy: (text.top + text.bottom) / 2 - (top + bottom) / 2,
      };
    });
  for (const height of [700, 420]) {
    await resize(page, 520, height);
    for (const [name, selector] of [['Bots', '#bots .mixy-empty']]) {
      const { pageHeight, fills, dy } = await measure(selector);
      assert.ok(pageHeight > height - 40, `the ${name} page takes the ${height}px rail (${pageHeight})`);
      assert.ok(fills > 0.99, `the ${name} empty state takes the page (${fills})`);
      assert.ok(Math.abs(dy) < 1, `${name} centred at ${height}px (off by ${dy})`);
    }
  }
});

// Every surface with a lone notice, in its real shell, with nothing or a failure to show.
const GALLERY = `
  import './process-shim';
  import { createRoot } from 'react-dom/client';
  import { setAgentPanelTab } from './agent-panel-tab';
  import { BrowserPageOverlays } from './browser-page-overlays';
  import { CommandSurface } from './CommandSurface';
  import { GitDiffPane } from './GitDiffPane';
  import { GithubPanel } from './github/GithubPanel';
  import { MessageUndoDialog } from './MessageUndoDialog';
  import { PaneSurfaceGate } from './PaneSurfaceGate';
  import { ProgressSpinner } from './ProgressSpinner';
  import { ProjectsPane } from './ProjectsView';
  import { PullRequestEditor } from './PullRequestEditor';
  import { PullRequestsPane } from './PullRequestsPane';
  import { RemoteBrowserContent } from './RemoteBrowserChrome';
  import { ScreenHeaderRow, ScreenStateCard } from './RemoteScreenChrome';
  import { ReviewPane } from './ReviewPane';
  import { AgentPanel } from './RoutinesPane';
  import { SchedulesPane } from './SchedulesView';
  import { SessionDiffPane } from './SessionDiffPane';
  import { SessionSidebar } from './session-sidebar';
  import { SessionUnavailableCover } from './session-unavailable-cover';
  import { SettingsPanelPlaceholder } from './settings/capability-controls';
  import { DeveloperPanel } from './settings/developer-panel';
  import { HarnessPageShell } from './settings/harness-shared';
  import { HarnessSystemPreview } from './settings/harness-system-preview';
  import { NotificationsPanel } from './settings/notification-panel';
  import { SidebarLoadingDialog } from './sidebar-dialog';
  import { SidebarPanelBoundary } from './sidebar-panel-surface';
  import { SidebarUsage } from './SidebarUsage';
  import { SkillsPane } from './SkillsView';
  import { StudioGallery } from './studio-gallery';
  import { publishUsageDashboard } from './usage-dashboard-store';
  import { UtilityDock } from './UtilityDock';
  import { WorkbenchSidePanel } from './workbench-side-view-layout';
  import './desktop/32-browser-pane.css';

  const noop = () => {};
  // Held until the next surface is shown: the reads of some panes are shared, and one never answered would hold the next.
  const held = [];
  const never = () => new Promise((resolve) => held.push(resolve));
  const fails = async () => { throw new Error('read failed'); };
  // The desktop bridge: \`api\` is the shown surface's own answers; any other call answers with nothing.
  let api = {};
  const bridge = {
    projectRecovery: async () => ({ records: [] }),
    ghPrDefaultBranch: async () => 'main',
    sections: {
      core: async () => false,
      snapshot: async () => ({ status: 'ready', entries: [{ section: 'agentPool', key: null, revision: 1, value: [] }] }),
      subscribe: () => noop,
    },
    invokeCapability: async ({ capability }) => ({
      value: api.capability ? await api.capability() : capability === 'getLeadStatus' ? { created: false, name: '' } : {},
    }),
    readCapabilities: async (requests) =>
      Promise.all(requests.map(async (request) => ({ ok: true, ...(await bridge.invokeCapability(request)) }))),
  };
  const host = new Proxy({}, {
    get: (_, name) =>
      api[name] ?? bridge[name] ?? (String(name).startsWith('subscribe') ? () => noop : async () => []),
  });
  window.mixdogDesktop = host;

  const side = (edge, id, body) => (
    <WorkbenchSidePanel side={edge} open embedded hideTabs groups={[[id]]} activeRoot={id}
      onSelect={noop}
      descriptors={new Map([[id, { id, label: id, icon: () => null }]])} renderView={() => body} />
  );
  const sidebar = (body) => side('left', 'page',
    <SessionSidebar open sessions={[]} sessionsReady projects={[]} selection={{ kind: 'new' }}
      onNewTask={noop} onNewStudio={noop} onResumeSession={noop} panelActive={Boolean(body)} panelTitle="Page">
      {body}
    </SessionSidebar>);
  const dock = (tab, projectPath) => side('left', tab,
    <UtilityDock open tab={tab} snapshot={{}} title={tab} projectPath={projectPath} onSelectProject={noop} />);
  // The side panel that holds the usage panel gives it its own whole height.
  const usage = (rows) => {
    if (rows) publishUsageDashboard({ rows });
    return side('left', 'usage', <div className="side-usage-slot"><SidebarUsage api={host} onAddProviders={noop} /></div>);
  };
  const settings = (body) => (
    <section className="mixdog-settings mixdog-settings-v2" style={{ width: '100%', height: '100%' }}>
      <div className="mixdog-settings__panel">
        <header className="mixdog-settings__header"><h1>Settings</h1></header>
        <div className="mixdog-settings__body"><div className="mixdog-settings__category-stage">
          <PaneSurfaceGate ready label=""><div className="capability-settings-content">{body}</div></PaneSurfaceGate>
        </div></div>
      </div>
    </section>
  );
  const preview = (fetchPreview) => settings(
    <HarnessPageShell category="system" preview={<HarnessSystemPreview fetchPreview={fetchPreview} onBack={noop} />}>
      {null}
    </HarnessPageShell>);
  const studio = (props) => (
    <div className="studio-root"><div className="studio-pane"><div className="studio-shell"><div className="studio-stage-host">
      <StudioGallery boards={[]} openBoard={null} checkedIds={new Set()} durations={{}} failedThumbs={{}} thumbs={{}}
        gridRef={{ current: null }} resultsRef={{ current: null }} gridWidth={400} hasAvailableLane hoverId="" kind="image"
        kindCounts={{}} kindsOffered={['image']} layoutSections={[]} loading={false} localTransport pendingJobs={[]}
        tileSizes={[]} visibleAssets={[]} {...props} />
    </div></div></div></div>
  );
  const remoteBrowser = (failure) => (
    <div className="browser-remote-stage">
      <RemoteBrowserContent contentRef={{ current: null }} imageRef={{ current: null }} videoRef={{ current: null }}
        input={{}} touch={{}} imageUrl="" title="" pictureStyle={null} zoom={{ level: 1, set: noop }} failure={failure}
        actionFailure="" setActionFailure={noop} touchDot={null} zoomPill={false} showsVideo={false} covered
        finishComposition={noop} />
    </div>
  );
  const botPanel = (tab, id) => {
    setAgentPanelTab(tab);
    return side('right', 'bot', <AgentPanel sessionId={'sess_home_' + id} active api={host} />);
  };
  const Broken = () => { throw new Error('chunk'); };
  const git = { repository: true, branch: 'main', files: [], ahead: 0, behind: 0, upstream: 'origin/main', remoteUrl: '' };
  const change = { kind: 'diff', project: 'C:/p', rel: 'a.ts', source: 'unstaged' };
  const noPrompt = async () => ({
    text: '', totalChars: 0, sections: [], tailReminders: [], blocks: {}, tools: { immediate: [], deferred: [] },
  });

  // name: [the notice's text, the surface, the bridge's own answers]
  const SURFACES = {
    'Usage that failed to load': ["Couldn't load usage.", () => usage(null), { capability: async () => ({ rows: [] }) }],
    'Usage with nothing connected': ['No usage limits to show', () =>
      usage([{ id: 'openai-oauth', group: 'oauth', authenticated: false, windows: [] }])],
    Sessions: ['No sessions.', () => sidebar(null)],
    Schedules: ['Create the representative bot first.', () => sidebar(<SchedulesPane active />)],
    Projects: ['No projects.', () =>
      sidebar(<ProjectsPane active projects={[]} projectsReady onAddProject={noop} onMemoryControl={never} />)],
    'Skills being read': ['Loading skills…', () => sidebar(<SkillsPane active />), { capability: never }],
    Skills: ['No skills.', () => sidebar(<SkillsPane active />)],
    'a rail page that failed to load': ['Page could not be loaded.', () =>
      sidebar(<SidebarPanelBoundary label="Page" active><Broken /></SidebarPanelBoundary>)],
    Bots: ['No bots.', () => dock('agents')],
    Search: ['Open a project to browse its files.', () => dock('search')],
    'Source control': ['No changes in this project.', () => dock('source-control', 'C:/p'), { gitStatus: async () => git }],
    History: ['No commits found.', () => {
      const open = () => {
        const history = document.querySelectorAll('.dock-scm-view-controls [role="radio"]')[1];
        if (history) history.click();
        else requestAnimationFrame(open);
      };
      open();
      return dock('source-control', 'C:/p');
    }, { gitStatus: async () => git }],
    'Pull requests': ['No open pull requests', () => side('left', 'pull-requests',
      <aside className="utility-dock"><div className="utility-dock-body"><div className="utility-dock-pane" data-tab="source-control">
        <div className="dock-source-control"><div className="dock-scm-view-stage">
          <PullRequestsPane projectPath="C:/p" prUrl="" repositoryUrl="" currentBranch="main" createHint="" />
        </div></div></div></div></aside>)],
    Routines: ['No routines.', () => botPanel('routines', 'a1')],
    'a bot profile that failed to load': ["Couldn't load this profile.", () => botPanel('profile', 'b2'), { capability: fails }],
    'Changes that failed to load': ["Couldn't read this session's changes.", () =>
      side('right', 'changes', <SessionDiffPane sessionId="s1" active onClose={noop} />), { capability: fails }],
    Changes: ['No changes from this session.', () =>
      side('right', 'changes', <SessionDiffPane sessionId="s2" active onClose={noop} />)],
    GitHub: ['No items on this page.', () => <GithubPanel projectPath="C:/p" section="issues" />],
    'GitHub that failed to load': ['Something went wrong.', () => <GithubPanel projectPath="C:/p" section="issues" />,
      { githubRequest: fails }],
    'a pull request that failed to load': ['Something went wrong.', () =>
      <PullRequestEditor projectPath="C:/p" number={1} mode="details" active />, { ghPrView: fails, ghPrDetail: fails }],
    'a diff being read': ['Loading diff…', () => <GitDiffPane selection={change} active />, { gitDiff: never }],
    'a diff that failed to load': ['Something went wrong.', () => <GitDiffPane selection={change} active />, { gitDiff: fails }],
    Review: ['Working tree clean.', () => <ReviewPane cwd="C:/p" />,
      { gitStatus: async () => git, gitReview: async () => ({ base: 'HEAD', files: [] }) }],
    'Studio being read': ['', () => studio({ loading: true })],
    'Studio without a provider': ['No image provider connected.', () => studio({ hasAvailableLane: false })],
    'an empty Studio board': ['“Trips” is empty', () => studio({ openBoard: { id: 'b', name: 'Trips', count: 0 } })],
    'a browser page that failed': ['Page not found', () => <BrowserPageOverlays painted currentUrl="http://x" onRetry={noop}
      pageFailure={{ title: 'Page not found', detail: 'Check the address.' }} />],
    'the PC browser being connected': ['Connecting to desktop Browser Use…', () => remoteBrowser('')],
    'the PC browser that failed': ['Could not connect to browser screen', () => remoteBrowser('No answer.')],
    'the PC screen being connected': ['Connecting to PC screen…', () =>
      <div className="remote-screen-pane">
        <ScreenHeaderRow title="Screen" onClose={noop} />
        <div className="remote-screen-stage">
          <ScreenStateCard><ProgressSpinner size={24} /><span>Connecting to PC screen…</span></ScreenStateCard>
        </div>
      </div>],
    'a session that cannot be read': ['Session unavailable', () => <SessionUnavailableCover onRetry={noop} />],
    'a settings page being read': ['Loading providers…', () =>
      settings(<SettingsPanelPlaceholder label="Loading providers…" />)],
    'Developer settings': ['No developer options available.', () =>
      settings(<DeveloperPanel api={host} data={{ developer: { sections: [] } }} />)],
    'Notification settings that failed to load': ["Couldn't load notification settings.", () =>
      settings(<NotificationsPanel api={host} />), { capability: fails, getNotificationPreferences: fails }],
    'a prompt preview that failed': ["Couldn't load preview.", () => preview(fails)],
    'an empty prompt preview': ['The assembled prompt is empty.', () => preview(noPrompt)],
    'the usage dialog that failed to load': ["Couldn't load usage.", () =>
      <CommandSurface surface="stats" open onClose={noop} api={host} />, { capability: fails }],
    'a dialog being read': ['Loading…', () => <SidebarLoadingDialog title="Schedule" onClose={noop} />],
    'an undo being read': ['Loading…', () =>
      <MessageUndoDialog anchor={null} changed={false} onCancel={noop} onConfirm={noop} />],
  };
  window.surfaces = Object.keys(SURFACES);
  let root = null;
  let shown = '';
  window.show = (name) => {
    root?.unmount();
    for (const resolve of held.splice(0)) resolve({});
    const [text, render, answers = {}] = SURFACES[name];
    shown = text;
    api = answers;
    root = createRoot(document.getElementById('frame'));
    root.render(<div className="gallery-pane">{render()}</div>);
  };

  const box = (node) => node.getBoundingClientRect();
  const painted = (node) => {
    const { width, height } = box(node);
    return width > 0 && height > 0 && getComputedStyle(node).visibility === 'visible';
  };
  const inked = (node) => painted(node) && !node.matches('.sr-only') && (node.innerText.trim() !== '' ||
    [node, ...node.querySelectorAll('*')].some((mark) => mark.matches('svg, img, input, button') && painted(mark)));
  // Its notice, by the shared class or by what a surface had instead of it.
  let state = null;
  window.ready = () => {
    state = [...document.querySelectorAll('.mx-empty-state, .error-notice, .studio-blank, .harness-preview-empty')]
      .find((node) => painted(node) && node.innerText.replace(/\\s+/g, ' ').includes(shown));
    return Boolean(state);
  };
  /** The notice's group (everything it draws, as one box) against the area its pane leaves between what stands above it
   *  and below it. */
  window.measure = () => {
    const pane = state.closest(
      '.workbench-side-section-body, .mixdog-settings__panel, [role="dialog"], [role="alertdialog"], #frame');
    const parts = [...state.childNodes].flatMap((node) => {
      const range = document.createRange();
      range.selectNodeContents(node);
      return node.nodeType === 3 ? [...range.getClientRects()] : painted(node) ? [box(node)] : [];
    }).filter((part) => part.width > 0);
    const group = {
      left: Math.min(...parts.map((part) => part.left)), right: Math.max(...parts.map((part) => part.right)),
      top: Math.min(...parts.map((part) => part.top)), bottom: Math.max(...parts.map((part) => part.bottom)),
    };
    const { left, right, top, bottom } = box(pane);
    const area = { left, right, top, bottom };
    for (let node = state; node !== pane; node = node.parentElement) {
      for (const sibling of node.parentElement.children) {
        if (sibling === node || getComputedStyle(sibling).position === 'absolute' || !inked(sibling)) continue;
        if (sibling.compareDocumentPosition(node) & Node.DOCUMENT_POSITION_FOLLOWING)
          area.top = Math.max(area.top, box(sibling).bottom);
        else area.bottom = Math.min(area.bottom, box(sibling).top);
      }
    }
    return {
      dx: (group.left + group.right - area.left - area.right) / 2,
      dy: (group.top + group.bottom - area.top - area.bottom) / 2,
      above: area.top - group.top, below: group.bottom - area.bottom,
      areaHeight: area.bottom - area.top, groupHeight: group.bottom - group.top,
      // A line beside its spinner wraps only in a narrow pane.
      row: getComputedStyle(state).flexDirection === 'row',
    };
  };
  /** The height the pane has beyond what shows the notice whole: its padding, and its lines at their line height, which
   *  the glyph boxes of \`measure\` fall short of by as much as the system's font does. */
  window.spare = () => {
    const { height } = box(state);
    const { cssText } = state.style;
    state.style.cssText += '; flex: none; height: max-content';
    const own = box(state).height;
    state.style.cssText = cssText;
    return height - own;
  };
  window.scrollToEnd = () => {
    for (let node = state; node; node = node.parentElement) node.scrollTop = node.scrollHeight;
  };
`;

for (const phone of [false, true]) {
  const surface = phone ? 'phone' : 'desktop';
  test(`every lone notice stands in the middle of its pane, tall and short, on the ${surface}`, async (t) => {
    const page = await openPage(
      t,
      GALLERY,
      `<style>
        #frame { position: relative; overflow: hidden; }
        .gallery-pane { position: relative; display: flex; flex-direction: column; height: 100%; }
        .gallery-pane:has(> .workbench-side-panel) { flex-direction: row; }
        .gallery-pane > .workbench-side-panel { flex: 1; width: 100% !important; max-width: none !important; }
        .side-usage-slot, .side-usage-slot > .sidebar-usage { height: 100%; display: flex; flex-direction: column; }
        .side-usage-slot > .sidebar-usage > .pane-surface-gate {
          flex: 1 1 auto; min-height: 0; overflow-y: auto; scrollbar-gutter: stable;
        }
        .mx-empty-state * { animation: none !important; }
      </style><div id="frame"></div>`,
      { phone }
    );
    const paneWidth = phone ? 412 : 300;
    const at = async (height, width = paneWidth) => {
      await page.setViewport({ width: phone ? 412 : 1200, height, isMobile: phone, hasTouch: phone });
      await resize(page, width, height);
      return page.evaluate(() => window.measure());
    };
    const off = [];
    for (const name of await page.evaluate(() => window.surfaces)) {
      await page.setViewport({ width: phone ? 412 : 1200, height: 800, isMobile: phone, hasTouch: phone });
      await resize(page, phone ? 412 : 300, 800);
      await page.evaluate((shown) => window.show(shown), name);
      const ready = await page.waitForFunction(() => window.ready(), { timeout: 5000 }).catch(() => null);
      if (!ready) {
        off.push(`${name}: its notice never showed`);
        continue;
      }
      const tall = await at(800);
      const spare = await page.evaluate(() => window.spare());
      // The panel of the report, 379px tall; a pane whose own bars need more has just the room of its notice.
      const low = await at(Math.max(379, Math.ceil(800 - spare)));
      for (const [height, { dx, dy }] of [
        ['tall', tall],
        ['low', low],
      ])
        if (!(Math.abs(dx) <= 1 && Math.abs(dy) <= 1)) off.push(`${name}, ${height}: off by ${dx}, ${dy}`);
      // Shorter than the notice: it starts at the top and scrolls to its end.
      const width = tall.row ? 96 : paneWidth;
      const full = await at(800, width);
      const short = await at(Math.round(800 - full.areaHeight + full.groupHeight * 0.6), width);
      if (!(short.above <= 1)) off.push(`${name}, short: cut off by ${short.above} at the top`);
      await page.evaluate(() => window.scrollToEnd());
      const end = await page.evaluate(() => window.measure());
      if (!(end.below <= 1)) off.push(`${name}, short: ${end.below} out of reach at the bottom`);
    }
    assert.deepEqual(off, []);
  });
}

// Each streamed chunk of a reply restyled every block of it: the empty state's
// sibling rule made every element a :has() anchor over its children.
test('text added to the last block of a long reply restyles that block, not its siblings', async (t) => {
  const blocks = Array.from({ length: 300 }, (_, i) => `<p>Paragraph ${i} with <strong>bold</strong> words.</p>`).join(
    ''
  );
  const page = await openPage(t, '', `<div class="markdown">${blocks}</div>`);
  await page.evaluate(() => document.body.offsetHeight);
  await page.tracing.start({ categories: ['devtools.timeline'] });
  await page.evaluate(async () => {
    const last = document.querySelector('.markdown > p:last-child');
    for (let i = 0; i < 5; i += 1) {
      const span = document.createElement('span');
      span.textContent = ` chunk ${i}`;
      last.append(span);
      getComputedStyle(span).color;
      await new Promise((resolve) => requestAnimationFrame(resolve));
    }
  });
  const { traceEvents } = JSON.parse(new TextDecoder().decode(await page.tracing.stop()));
  const recalcs = traceEvents.filter((event) => event.name === 'UpdateLayoutTree');
  assert.ok(recalcs.length >= 5, `a style recalc per chunk was traced (${recalcs.length})`);
  for (const event of recalcs)
    assert.equal(typeof event.args?.elementCount, 'number', 'each recalc counts its elements');
  const restyled = recalcs.reduce((sum, event) => sum + event.args.elementCount, 0);
  assert.ok(restyled < 300, `five chunks restyled ${restyled} elements of a 300-block reply`);
});

// A loading line under a stacked spinner sat about 12px below the middle.
test('a loading state keeps its spinner beside the line, the line on the centre', async (t) => {
  const page = await openPage(
    t,
    `
      import { createRoot } from 'react-dom/client';
      import { EditorPaneLoadingSurface } from './editor-pane-surfaces';
      createRoot(document.getElementById('frame')).render(<EditorPaneLoadingSurface breadcrumbs={null} />);
    `,
    '<div id="frame" style="display:flex;flex-direction:column;width:480px;height:600px"></div>'
  );
  await page.waitForSelector('.editor-pane-notice.mx-empty-state p');
  const { spinnerMid, textMid, areaMid } = await page.$eval('.editor-pane-notice', (notice) => {
    const spinner = notice.querySelector('.progress-spinner').getBoundingClientRect();
    const text = notice.querySelector('p').getBoundingClientRect();
    const area = notice.getBoundingClientRect();
    return {
      spinnerMid: (spinner.top + spinner.bottom) / 2,
      textMid: (text.top + text.bottom) / 2,
      areaMid: (area.top + area.bottom) / 2,
    };
  });
  assert.ok(Math.abs(spinnerMid - textMid) < 1, `spinner beside the line (${spinnerMid} vs ${textMid})`);
  assert.ok(Math.abs(textMid - areaMid) < 1, `the line on the centre (off by ${textMid - areaMid})`);
});
