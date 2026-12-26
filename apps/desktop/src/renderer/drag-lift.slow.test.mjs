// The lifted card in Chrome: the held item at its own size and look, its place as large as before, the mark of the landing
// over the card (drag-lift.ts, desktop/drag-feedback.css).
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { appStyles } from './test-support/app-styles.mjs';
import { build, noLazyChunks } from './test-support/cached-build.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const HARNESS = `
  import "./process-shim";
  import "./ui/tokens.css";
  import { useState } from "react";
  import { createRoot } from "react-dom/client";
  import { AgentActivityTree } from "./agent-activity-groups";
  import { liftItem } from "./drag-lift";
  import { AgentGroupList } from "./island-agent-list";
  import { openSessionTerminalTab } from "./session-terminal-tabs";
  import { SessionRailCard } from "./SessionRailCard";
  import { SessionTerminalTabs } from "./SessionTerminalTabs";
  import { SessionSidebar } from "./session-sidebar";
  import { SidebarUsage } from "./SidebarUsage";
  import { useSideViewDrags } from "./side-view-drag";
  import { SideViewArrangementProvider, SideViewHeader, SideViewScope, SideViewTitle } from "./side-view-title";
  import { publishUsageDashboard } from "./usage-dashboard-store";
  import { WorkbenchSidePanel } from "./workbench-side-view-layout";

  window.liftItem = liftItem;
  window.mixdogDesktop = {
    sections: { core: async () => false, snapshot: async () => ({ status: "ready", entries: [] }), subscribe: () => () => {} },
    invokeCapability: async () => ({ value: { order: [] } }),
  };
  const now = Date.now();
  const row = (id, cwd, minutes) => ({
    id, title: "Session " + id, preview: "", updatedAt: now - minutes * 60000, activityAt: now - minutes * 60000,
    messageCount: 2, cwd, classification: "task", projectPath: null, working: false,
  });
  const free = Array.from({ length: 12 }, (_, index) => row("f" + index, "D:/x", index + 1));
  const sessions = [row("a1", "C:/work/alpha", 20), row("b1", "C:/work/beta", 30), row("b2", "C:/work/beta", 31), ...free];
  const projects = ["alpha", "beta"].map((name) => ({ path: "C:/work/" + name, name, alias: null }));
  const noop = () => {};
  const none = async () => {};
  // No session outside the projects, and one of them a favorite.
  const filed = [{ ...row("a2", "C:/work/alpha", 21), favorite: true }, ...sessions.slice(0, 3)];
  const Sidebar = ({ rows = sessions }) =>
    <SessionSidebar open sessions={rows} sessionsReady projects={projects} selection={{ kind: "new" }}
      onNewTask={noop} onNewStudio={noop} onResumeSession={noop} onRenameSession={none} onArchiveSession={none}
      onFavoriteSession={none} onDeleteSession={none} onMoveSessionToProject={none} />;

  // Rows that take their columns from their list; only the first agent has the steps' column filled.
  const agent = (id, extra) => ({ sessionId: id, agent: "worker", tag: id, provider: "anthropic", model: "claude-opus-4",
    effort: "high", status: "running", startedAt: now - 65000, ...extra });
  const nodes = [agent("one", { todo: { completed: 1, total: 3, tasks: [] } }), agent("two"), agent("three")].map((held, index) =>
    ({ agent: held, sessionId: held.sessionId, parentSessionId: "", depth: 0, posInSet: index + 1, setSize: 3, children: [] }));
  const quota = [{ label: "5H", usedPct: 12 }];
  const dashboard = { rows: ["openai-oauth", "anthropic-oauth"].map((id) => ({ id, group: "oauth", authenticated: true, windows: quota,
    credits: { balance: 1234, unit: "credits" }, resetCredits: { availableCount: 2, availableCredits: [], offerRevision: "r" } })) };
  const api = { invokeCapability: async ({ capability }) => ({ value: capability === "getUsageDashboard" ? dashboard : {} }) };
  const Rows = () => {
    publishUsageDashboard(dashboard);
    return <div style={{ width: 340 }}>
      <div className="utility-dock"><div className="schedules-page agent-activity-page"><section className="workflows-models">
        <AgentActivityTree group={{ ownerId: "own", nodes }} label="Agents" groupExpanded expandedSessionIds={new Set()} onSetExpanded={noop} />
      </section></div></div>
      <div className="session-rail" style={{ position: "static", width: 340 }}>
        <AgentGroupList sessionId="s" sizer={null} usage={{ agentRowTokens: new Map([["one", 15230]]), agentRowFloors: new Set() }}
          agents={nodes.map((node) => ({ node, state: "running", waitingForTasks: false, finished: false }))}
          className="composer-island-jobs composer-island-agents schedules-list agent-pool-list" />
      </div>
      <SidebarUsage api={api} />
    </div>;
  };

  const views = ["projects", "agents", "sessions"];
  const descriptors = new Map(views.map((id) => [id, { id, label: id, icon: () => null }]));
  const layout = { left: [views], right: [] };
  const arrangement = { layout, descriptors, canPlace: (id, { target }) => id !== target, place: noop };
  const Panel = () => {
    useSideViewDrags(arrangement);
    return <SideViewArrangementProvider value={arrangement}><div style={{ display: "flex", height: 600 }}>
    <WorkbenchSidePanel side="left" open embedded groups={[views]} activeRoot="projects" onSelect={noop}
      descriptors={descriptors}
      renderView={(id, active) => <SideViewScope id={id} active={active}><SideViewHeader><SideViewTitle>{id}</SideViewTitle></SideViewHeader></SideViewScope>} /></div></SideViewArrangementProvider>;
  };
  // Two sides whose views stand in the order window.arrange gives.
  const Long = ({ id }) => <div id={id} style={{ height: 400, overflow: "auto" }}><div style={{ height: 3000 }}>{id}</div></div>;
  const Sides = () => {
    const [{ shown, groups }, arrange] = useState({ shown: "projects", groups: [["projects", "agents"], ["sessions"]] });
    window.arrange = arrange;
    return <div style={{ display: "flex", height: 600 }}>
      <WorkbenchSidePanel side="left" open embedded groups={groups} activeRoot={shown} onSelect={noop} descriptors={descriptors}
        renderView={(id) => <Long id={"left-" + id} />} />
      <SessionRailCard leafId="L" sessionId="" width={300} reserve={308}
        parts={groups[0].map((id) => ({ id, render: () => <Long id={"right-" + id} /> }))} />
    </div>;
  };
  const attached = { arrangement: { layout: { left: [views], right: [], panel: ["terminal"] }, descriptors }, attachedLeafId: "L" };
  const Terminal = () => <SessionTerminalTabs sessionId="s" cwd="C:/work" active={false} place={attached} />;
  openSessionTerminalTab("s", "", "C:/work");
  const Page = { sides: Sides, terminal: Terminal, sidebar: Sidebar, filed: () => <Sidebar rows={filed} />, rows: Rows, panel: Panel }[location.hash.slice(1)];
  createRoot(document.getElementById("root")).render(<Page />);
`;

let content;
test.before(async () => {
  const assets = ['.woff', '.woff2', '.ttf', '.svg', '.png', '.jpg'].map((name) => [name, 'dataurl']);
  const [bundle, styles] = await Promise.all([
    build({
      stdin: { resolveDir: fileURLToPath(new URL('.', import.meta.url)), loader: 'tsx', contents: HARNESS },
      bundle: true,
      write: false,
      logLevel: 'error',
      format: 'iife',
      jsx: 'automatic',
      outdir: 'drag-lift',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://mixdog.test/assets/index.js"' },
      loader: { ...Object.fromEntries(assets), '.webm': 'file' },
      plugins: [noLazyChunks],
    }),
    appStyles(),
  ]);
  const text = (type) => bundle.outputFiles.filter((file) => file.path.endsWith(type)).map((file) => file.text);
  content = { css: [styles, ...text('.css')].join('\n'), js: text('.js').join('\n') };
});

/** One surface of the harness, at rest once `ready` is on it. */
async function open(t, surface, ready) {
  const page = await freshPage(t);
  await page.setViewport({ width: 340, height: 900 });
  await page.setRequestInterception(true);
  page.on('request', (request) =>
    request.respond(
      request.url().endsWith('/TerminalPane')
        ? {
            contentType: 'text/javascript',
            body: 'export default () => null; export const terminalPaintsAtOnce = () => false;',
          }
        : {
            contentType: 'text/html',
            body: '<!doctype html><html data-mixdog-theme="basic"><body><div id="root" style="height:100%"></div></body></html>',
          }
    )
  );
  await page.goto(`http://mixdog.test/#${surface}`);
  await page.addStyleTag({ content: content.css });
  await page.addScriptTag({ content: content.js });
  await page.waitForSelector(ready);
  await page.evaluate(() => document.fonts.ready);
  // The groups open with a motion: a place read before it ends is not the resting one.
  await page.evaluate(() => {
    const ending = document.getAnimations().filter(({ effect }) => effect.getComputedTiming().endTime !== Infinity);
    return Promise.allSettled(ending.map(({ finished }) => finished));
  });
  await page.evaluate(() => {
    const BOXES = '#root :is(.project-group, .sidebar-recent, [data-session-id])';
    const rect = (node) => {
      const { left, top, width, height } = node.getBoundingClientRect();
      return [left, top, width, height];
    };
    window.boxes = () => [...document.querySelectorAll(BOXES)].map(rect);
    window.rect = rect;
    const dataTransfer = new DataTransfer();
    window.fire = (type, node, clientX, clientY) =>
      node.dispatchEvent(new DragEvent(type, { bubbles: true, cancelable: true, dataTransfer, clientX, clientY }));
  });
  return page;
}
const openSidebar = (t) => open(t, 'sidebar', '[data-session-id="f11"]');

test('a dragged folder is held with its rows, as it looks in the list; its place stays as high and the line lies over the card', async (t) => {
  const page = await openSidebar(t);
  const before = await page.evaluate(() => window.boxes());
  const at = await page.evaluate(() => {
    const [first, second] = document.querySelectorAll('.project-group').values().map(window.rect);
    window.fire('dragstart', document.querySelectorAll('.project-folder')[1], second[0] + 40, second[1] + 10);
    return [first[0] + 60 - 40, first[1] + 5 - 10];
  });
  await page.waitForSelector('.project-group[data-reordering]');
  await page.evaluate(() => {
    const first = document.querySelector('.project-group');
    const [left, top] = window.rect(first);
    window.fire('dragover', first, left + 60, top + 5);
  });
  await page.waitForSelector('.drag-lift-mark');
  const held = await page.evaluate(() => {
    const { rect } = window;
    const place = document.querySelector('[data-lifted]');
    const item = document.querySelector('.drag-lift-item');
    const [from, to] = [rect(place), rect(item)];
    const inside = (node, [left, top]) => {
      const [x, y, width, height] = rect(node);
      return [x - left, y - top, width, height].map(Math.round);
    };
    const mark = document.querySelector('.drag-lift-mark');
    const line = getComputedStyle(document.querySelector('[data-drop-position]'), '::after');
    const button = item.querySelector('button');
    button.focus();
    return {
      at: to.slice(0, 2),
      sizes: [from, to].map((box) => box.slice(2)),
      rows: [...item.querySelectorAll('[data-session-id]')].map((node) => node.dataset.sessionId),
      // What is hidden until the pointer is on it has no place in the picture.
      differs: [...place.querySelectorAll('.project-folder, .session-row, .session-row-title, b, svg')].filter(
        (node, index) =>
          node.checkVisibility() &&
          String(inside(node, from)) !==
            String(
              inside([...item.querySelectorAll('.project-folder, .session-row, .session-row-title, b, svg')][index], to)
            )
      ).length,
      seen: [...place.children].map((node) => getComputedStyle(node).opacity),
      gap: getComputedStyle(place, '::after').backgroundColor !== 'rgba(0, 0, 0, 0)',
      markOverCard: !!(document.querySelector('.drag-lift-card').compareDocumentPosition(mark) & 4),
      markHeight: [rect(mark)[3], Number.parseFloat(line.height)],
      focused: document.activeElement === button,
      hit: !!document.elementFromPoint(to[0] + 60, to[1] + 12).closest('.drag-lift'),
      // Chromium ends a drag at once whose element is not under the pointer it began at.
      grabbed: !!document.elementFromPoint(from[0] + 60, from[1] + 12).closest('.project-folder'),
    };
  });
  assert.deepEqual(held.rows, ['b1', 'b2']);
  assert.ok(
    Math.abs(held.at[0] - at[0]) < 1 && Math.abs(held.at[1] - at[1]) < 1,
    `${held.at} is where it was grabbed: ${at}`
  );
  assert.deepEqual(held.sizes[0], held.sizes[1]);
  assert.equal(held.differs, 0);
  assert.deepEqual([...new Set(held.seen)], ['0'], 'nothing is left on its place');
  assert.equal(held.gap, true);
  assert.equal(held.markOverCard, true);
  assert.equal(held.markHeight[0], held.markHeight[1]);
  assert.deepEqual([held.focused, held.hit, held.grabbed], [false, false, true]);
  assert.deepEqual(await page.evaluate(() => window.boxes()), before, 'the list stands still');
  await page.evaluate(() => window.fire('dragend', document.querySelectorAll('#root .project-folder')[1]));
  assert.equal(await page.$('.drag-lift, [data-lifted]'), null);
});

// The app's Chromium ends a drag at once whose row is not under the pointer when its dragstart returns; a newer Chrome
// keeps it, so the hit is what is asked here.
for (const [empty, surface, id, section] of [
  ['Favorites', 'sidebar', 'f0', '.sidebar-favorites'],
  ['Recent', 'filed', 'b1', '#recent-session-list'],
])
  test(`with ${empty} empty a session row is still under the pointer as its drag begins, and that section comes after`, async (t) => {
    const page = await open(t, surface, `[data-session-id="${id}"]`);
    const shown = () => page.evaluate((selector) => !!document.querySelector(selector), section);
    assert.equal(await shown(), false);
    const under = await page.evaluate(async (held) => {
      const row = document.querySelector(`[data-session-id="${held}"]`);
      const [left, top] = window.rect(row);
      window.fire('dragstart', row, left + 60, top + 15);
      await null;
      return row.contains(document.elementFromPoint(left + 60, top + 15));
    }, id);
    assert.equal(under, true);
    await page.waitForSelector(section);
    assert.equal(await page.$eval('[data-lifted]', (node) => node.dataset.sessionId), id);
    await page.evaluate((held) => window.fire('dragend', document.querySelector(`[data-session-id="${held}"]`)), id);
    await page.waitForFunction((selector) => !document.querySelector(selector), {}, section);

    // Let go before the section came: it stays away.
    await page.evaluate(async (held) => {
      const row = document.querySelector(`[data-session-id="${held}"]`);
      window.fire('dragstart', row, 60, 60);
      window.fire('dragend', row);
      await new Promise((done) => setTimeout(done, 50));
    }, id);
    assert.equal(await shown(), false);
  });

test('a tall section shows 240px and fades; a card with a text grows with the UI size', async (t) => {
  const page = await openSidebar(t);
  const tall = await page.evaluate(() => {
    const section = document.querySelector('[data-session-id="f0"]').closest('.sidebar-recent');
    const header = section.querySelector('.sidebar-category-header');
    window.fire('dragstart', header, 50, window.rect(header)[1] + 10);
    const face = document.querySelector('.drag-lift-face');
    const seen = [window.rect(section)[3] > 300, window.rect(face)[3], getComputedStyle(face).maskImage !== 'none'];
    window.fire('dragend', header);
    return seen;
  });
  assert.deepEqual(tall, [true, 240, true]);

  const [small, large] = await page.evaluate(() => {
    const held = window.liftItem('2 items', { clientX: 20, clientY: 20 });
    const card = document.querySelector('.drag-lift-card');
    return ['1', '1.5'].map((scale) => {
      document.documentElement.style.setProperty('--mx-ui-scale', scale);
      const size = card.offsetHeight;
      if (scale === '1.5') held.end();
      return size;
    });
  });
  assert.ok(large >= small * 1.4, `${small}px, then ${large}px`);
});

test('a row that shares its columns with its list looks on the card as it did there', async (t) => {
  const page = await open(t, 'rows', '.sidebar-usage-reset-line');
  const differs = await page.evaluate(() =>
    ['.agent-activity-page', '.composer-island-agents', '.sidebar-usage-list'].map((list) => {
      const rows = document.querySelectorAll(`${list} :is(.agent-pool-row, .sidebar-usage-row)`);
      const item = rows[list === '.sidebar-usage-list' ? 0 : 1];
      const held = window.liftItem(item, { clientX: 0, clientY: 0 });
      const card = document.querySelector('.drag-lift-item');
      const parts = (node) => {
        const [left, top] = window.rect(node);
        return [...node.querySelectorAll('*')].map((part) => {
          const [x, y, width, height] = window.rect(part);
          return width || height ? [x - left, y - top, width, height].map((value) => Math.round(value * 2) / 2) : null;
        });
      };
      const [there, here] = [parts(item), parts(card)];
      const wrong = there.flatMap((box, index) =>
        String(box) === String(here[index])
          ? []
          : [`${card.querySelectorAll('*')[index].className}: ${here[index]}, not ${box}`]
      );
      held.end();
      return [list, there.length > 5, wrong];
    })
  );
  assert.deepEqual(differs, [
    ['.agent-activity-page', true, []],
    ['.composer-island-agents', true, []],
    ['.sidebar-usage-list', true, []],
  ]);
});

test('a press on the name of a view takes no focus; the Tab key reaches it', async (t) => {
  const page = await open(t, 'panel', '[data-side-view-title="sessions"]');
  const name = '[data-side-view-title="projects"] [role="button"]';
  const [x, y] = await page.$eval(name, (node) => {
    const [left, top, width, height] = window.rect(node);
    return [left + width / 2, top + height / 2];
  });
  await page.mouse.click(x, y);
  const focused = () =>
    page.evaluate(() => document.activeElement.closest('[data-side-view-title]')?.dataset.sideViewTitle);
  assert.equal(await focused(), undefined);
  await page.keyboard.press('Tab');
  assert.equal(await focused(), 'projects');
});

test('a fast drag of a panel’s edge beside a title changes its width; the title itself still takes the view', async (t) => {
  const page = await open(t, 'panel', '[data-side-view-title="sessions"]');
  await page.setViewport({ width: 900, height: 900 });
  const middle = (selector) =>
    page.$eval(selector, (node) => {
      const [left, top, width, height] = window.rect(node);
      return [left + width / 2, top + height / 2];
    });
  await page.evaluate(() => {
    window.taken = [];
    document.addEventListener('dragstart', (event) => window.taken.push(event.target.dataset?.sideViewTitle));
  });
  const width = () => page.$eval('.workbench-side-panel', (panel) => panel.getBoundingClientRect().width);
  const title = '[data-side-view-title="projects"]';
  const [x] = await middle('.workbench-side-panel-resize');
  const [titleX, y] = await middle(title);
  const before = await width();
  await page.mouse.move(x, y);
  await page.mouse.down();
  for (const by of [20, 40, 60]) {
    await page.mouse.move(x + by, y);
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  }
  await page.mouse.up();
  assert.deepEqual(await page.evaluate(() => window.taken), []);
  assert.equal(await width(), before + 60);

  await page.mouse.move(titleX, y);
  await page.mouse.down();
  await page.mouse.move(titleX + 20, y, { steps: 4 });
  await page.waitForFunction(() => window.taken.length > 0);
  assert.deepEqual(await page.evaluate(() => window.taken), ['projects']);
  await page.mouse.up();
});

test('the line over the card rests where a side view cuts the part it goes to in two', async (t) => {
  const page = await open(t, 'panel', '[data-side-view-title="sessions"]');
  await page.evaluate(() =>
    window.fire('dragstart', document.querySelector('[data-side-view-title="sessions"]'), 60, 420)
  );
  await page.waitForSelector('.workbench-side-section[data-reordering]');
  for (const [part, edge, y] of [
    ['projects', 'bottom', 30],
    ['agents', 'bottom', 230],
    ['agents', 'top', 340],
    ['projects', 'bottom', 20],
  ]) {
    await page.evaluate((at) => {
      window.fire('dragover', document.querySelector('.workbench-side-panel-body'), 100, at);
    }, y);
    await page.waitForSelector(`.side-view-drop[data-drop-slot="left--${part}-${edge}"]`);
    const [line, expected] = await page.evaluate(async (id) => {
      const mark = document.querySelector('.side-view-drop');
      await Promise.allSettled(mark.getAnimations().map(({ finished }) => finished));
      await new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done)));
      const [left, top, width, height] = window.rect(document.querySelector(`[data-side-part="${id}"]`));
      return [window.rect(document.querySelector('.drag-lift-mark')), [left, top + height / 2 - 1, width, 2]];
    }, part);
    assert.deepEqual(line.map(Math.round), expected.map(Math.round), `${part} ${edge}`);
  }
});

test('views keep what they are scrolled to while another is put above them, on both sides', async (t) => {
  const page = await open(t, 'sides', '#right-agents');
  const scrolls = () =>
    page.evaluate(() =>
      Object.fromEntries(
        [...document.querySelectorAll('[id^="left-"], [id^="right-"]')]
          .filter((view) => view.checkVisibility())
          .map((view) => [view.id, view.scrollTop])
          .sort()
      )
    );
  const arrange = async (shown, groups) => {
    await page.evaluate((next) => window.arrange(next), { shown, groups });
    await page.evaluate(() => new Promise((done) => requestAnimationFrame(() => requestAnimationFrame(done))));
  };
  await arrange('sessions', [['projects', 'agents'], ['sessions']]);
  await page.evaluate(() => document.querySelector('#left-sessions').scrollTo(0, 300));
  await arrange('projects', [['projects', 'agents'], ['sessions']]);
  await page.evaluate(() => {
    for (const side of ['left', 'right']) {
      document.querySelector(`#${side}-projects`).scrollTo(0, 100);
      document.querySelector(`#${side}-agents`).scrollTo(0, 200);
    }
  });
  await arrange('agents', [['agents', 'projects'], ['sessions']]);
  assert.deepEqual(await scrolls(), {
    'left-agents': 200,
    'left-projects': 100,
    'right-agents': 200,
    'right-projects': 100,
  });
  await arrange('sessions', [['agents', 'projects'], ['sessions']]);
  assert.equal((await scrolls())['left-sessions'], 300, 'a hidden view was not moved');
});

test('the name of a tab of an attached terminal is edited as text: the pointer selects it, its menu is its own', async (t) => {
  const page = await open(t, 'terminal', '.browser-tab-select');
  await page.evaluate(() => {
    window.seen = [];
    for (const type of ['dragstart', 'contextmenu'])
      window.addEventListener(type, (event) => window.seen.push([type, event.defaultPrevented]));
    document
      .querySelector('.browser-tab-select')
      .dispatchEvent(new MouseEvent('dblclick', { bubbles: true, cancelable: true }));
  });
  const field = await page.waitForSelector('.browser-tab-rename');
  await field.evaluate((input) => {
    input.value = 'Build server';
    input.setSelectionRange(0, 0);
  });
  const box = await field.boundingBox();
  const y = box.y + box.height / 2;
  await page.mouse.move(box.x + 8, y);
  await page.mouse.down();
  await page.mouse.move(box.x + 30, y, { steps: 4 });
  await page.mouse.move(box.x + 50, y, { steps: 4 });
  await page.mouse.up();
  const selected = () => field.evaluate((input) => input.selectionEnd - input.selectionStart);
  assert.ok((await selected()) > 2, `${await selected()} letters are selected`);
  await page.mouse.click(box.x + 20, y, { button: 'right' });
  assert.deepEqual(await page.evaluate(() => window.seen), [['contextmenu', false]]);
  assert.equal(await page.$('[role="menu"]'), null);
});
