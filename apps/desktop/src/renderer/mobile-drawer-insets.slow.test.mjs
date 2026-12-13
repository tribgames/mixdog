import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { pageAtRest } from './test-support/page-at-rest.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const rowShell = (inner) => `
  <div class="sidebar-drawer-frame" data-state="open" data-motion="instant">
    <nav class="activity-rail"></nav>
    <aside class="workbench-side-panel" data-side="left">
      <div class="workbench-side-panel-content"><div class="workbench-side-panel-body">${inner}</div></div>
    </aside>
  </div>`;

const sectioned = (inner) =>
  `<section class="workbench-side-section"><div class="workbench-side-section-body">${inner}</div></section>`;

const header = (title) => `
  <header class="session-panel-header"><span class="session-panel-title">${title}</span>
    <div class="session-panel-header-actions"><button class="session-panel-action" type="button"></button></div></header>`;

const PAGES = {
  // schedules and sessions sit in the left panel's section body, like the app.
  agents: rowShell(`
    <aside class="utility-dock">
      <header class="utility-dock-header session-panel-header" data-tab="agents"><span class="session-panel-title">봇</span>
        <div class="session-panel-header-actions"><button class="session-panel-action" type="button"></button></div></header>
      <div class="utility-dock-body"><div class="utility-dock-pane" data-tab="agents" data-surface-active="true">
        <div class="schedules-page agent-activity-page">
          <ul class="agent-contact-list">
            <li class="agent-chat-row" data-kind="contact" data-agent-contact="lead" id="lead"><button class="agent-chat-row-main" type="button"><span class="agent-chat-avatar"></span><span class="agent-chat-body agent-contact-body"><b class="agent-chat-title">Mixy</b></span></button></li>
            <li class="agent-chat-row" data-kind="contact" data-agent-contact="a" id="plain"><button class="agent-chat-row-main" type="button"><span class="agent-chat-avatar"></span><span class="agent-chat-body agent-contact-body"><b class="agent-chat-title">리서처</b><span class="agent-chat-preview">아직 메시지가 없습니다</span></span></button></li>
            <li class="agent-chat-row selected" data-kind="contact" data-agent-contact="b" id="selected"><button class="agent-chat-row-main" type="button"><span class="agent-chat-avatar"></span><span class="agent-chat-body agent-contact-body"><b class="agent-chat-title">사무관</b><span class="agent-chat-preview">아직 메시지가 없습니다</span></span></button></li>
          </ul>
          <section class="starter-guide connectors-pill"><div class="starter-guide-pill"><button class="starter-guide-toggle" type="button"><span class="starter-guide-title">커넥터</span></button></div></section>
        </div>
      </div></div>
    </aside>`),
  schedules: rowShell(
    sectioned(`
    <aside class="sidebar session-sidebar open">
      ${header('스케줄')}
      <div class="session-sidebar-scroll session-sidebar-panels session-sidebar-surface" data-surface-active="true">
        <div class="schedules-pane" data-surface-active="true"><div class="schedules-page">
          <div class="schedules-search"><input placeholder="스케줄 검색…"></div>
          <div class="routine-sort-chips" role="tablist"><button type="button" role="tab" aria-selected="true">다음 실행</button><button type="button" role="tab">주기</button></div>
          <div class="routine-side-groups"><div class="routine-side-list"><div class="routines-row"><button class="routines-main" type="button">아침 점검</button></div></div></div>
        </div></div>
      </div>
    </aside>`)
  ),
  sessions: rowShell(
    sectioned(`
    <aside class="sidebar session-sidebar open">
      ${header('세션')}
      <div class="session-sidebar-sessions">
        <div class="session-sidebar-scroll">
          <section class="sidebar-recent sidebar-agents">
            <div class="sidebar-category-header"><button class="sidebar-recent-heading sidebar-heading-toggle" type="button"><span>봇</span></button></div>
            <nav class="session-list agent-session-list">
              <div class="session-row agent-session-row"><button class="session-row-main" type="button"><span class="session-agent-avatar"><span class="agent-contact-mascot"></span></span><span class="session-row-copy"><b>봇</b></span></button></div>
            </nav>
          </section>
          <section class="sidebar-recent">
            <div class="sidebar-category-header"><button class="sidebar-recent-heading sidebar-heading-toggle" type="button"><span>최근</span></button></div>
            <nav class="session-list recent-session-list">
              <div class="session-row" id="plain"><button class="session-row-main" type="button"><span class="session-row-copy"><b>세션 하나</b></span></button></div>
              <div class="session-row selected" id="selected"><button class="session-row-main" type="button"><span class="session-row-copy"><b>로컬 변경과 커밋 검증</b></span></button></div>
            </nav>
          </section>
        </div>
      </div>
    </aside>`)
  ),
  // StudioPanel inside the rail panels scroller, as SessionSidebar mounts it.
  studio: rowShell(
    sectioned(`
    <aside class="sidebar session-sidebar open">
      ${header('스튜디오')}
      <div class="session-sidebar-scroll session-sidebar-panels session-sidebar-surface" data-surface-active="true">
        <div class="studio-panel">
          <section class="sidebar-recent studio-panel-all">
            <nav class="session-list recent-session-list">
              <div class="session-row studio-all-row selected" id="selected" data-board-id=""><button class="session-row-main" type="button"><span class="session-row-slot"><svg width="16" height="16"></svg></span><span class="session-row-copy"><b>전체</b></span><span class="studio-board-count">12</span></button></div>
            </nav>
          </section>
          <section class="sidebar-recent">
            <div class="sidebar-category-header"><button class="sidebar-recent-heading sidebar-heading-toggle" type="button"><span>보드</span></button></div>
            <nav class="session-list recent-session-list">
              <div class="session-row editing studio-board-row" id="editing" data-board-id="new"><input class="session-title-input studio-board-name-input" placeholder="보드 이름"></div>
              <div class="session-row studio-board-row" id="plain" data-board-id="b"><button class="session-row-main" type="button"><span class="session-row-slot studio-board-icon"><svg width="16" height="16"></svg></span><span class="session-row-copy"><b>보드 하나</b></span><span class="studio-board-count">3</span></button></div>
            </nav>
          </section>
        </div>
      </div>
    </aside>`)
  ),
};

const round = (value) => Math.round(value * 10) / 10;

/** Left/right of every named element of the open drawer, plus the frame. */
const MEASURE = () => {
  const edge = (selector) => {
    const element = document.querySelector(selector);
    if (!element) return null;
    const box = element.getBoundingClientRect();
    return { left: box.left, right: box.right, height: box.height };
  };
  /** The visible horizontal span an element's ancestors leave it, and the
   *  ancestor that sets its left edge. */
  const clip = (selector) => {
    const element = document.querySelector(selector);
    if (!element) return null;
    let left = -Infinity;
    let right = Infinity;
    let by = null;
    for (let node = element.parentElement; node; node = node.parentElement) {
      if (getComputedStyle(node).overflowX === 'visible') continue;
      const box = node.getBoundingClientRect();
      const start = box.left + node.clientLeft;
      if (start > left) {
        left = start;
        by = node.className;
      }
      right = Math.min(right, start + node.clientWidth);
    }
    return { left, right, by };
  };
  const frame = edge('.sidebar-drawer-frame');
  const out = { frame };
  for (const [key, selector] of Object.entries({
    title: '.session-panel-title',
    actions: '.session-panel-header-actions',
    search: '.schedules-search',
    chip: '.routine-sort-chips > button',
    chips: '.routine-sort-chips',
    card: '.routine-side-list',
    heading: '.sidebar-recent-heading > span',
    list: '.session-list',
    leadRow: '#lead',
    plainRow: '#plain',
    selectedRow: '#selected',
    rowText: '#plain .session-row-main',
    leadAvatar: '#lead .agent-chat-avatar',
    plainAvatar: '#plain .agent-chat-avatar',
    pill: '.starter-guide-pill',
    pillSection: '.connectors-pill',
    selectedText: '#selected .session-row-main',
    nameInput: '#editing .session-title-input',
    allCount: '#selected .studio-board-count',
  })) {
    out[key] = edge(selector);
  }
  out.selectedClip = clip('#selected');
  out.plainClip = clip('#plain');
  out.nameInputClip = clip('#editing .session-title-input');
  const search = document.querySelector('.schedules-search');
  out.pinTone = search ? getComputedStyle(search).getPropertyValue('--mx-rail-pin-bg').trim() : null;
  out.sheetTone = getComputedStyle(document.documentElement).getPropertyValue('--mx-workspace-sheet').trim();
  return out;
};

let stylesBuild;
async function openDrawerPages(t) {
  const resolveDir = fileURLToPath(new URL('.', import.meta.url));
  stylesBuild ??= build({
    stdin: {
      resolveDir,
      loader: 'css',
      contents: '@import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
    },
    outfile: 'mobile-drawer-insets.css',
    bundle: true,
    write: false,
    loader: {
      '.woff': 'dataurl',
      '.woff2': 'dataurl',
      '.ttf': 'dataurl',
      '.svg': 'dataurl',
      '.jpg': 'dataurl',
      '.png': 'dataurl',
    },
  });
  const styles = await stylesBuild;
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.message));
  const measure = async (name, gutter, width = 412) => {
    await page.setViewport({ width, height: 915, isMobile: true, hasTouch: true });
    await page.setContent(
      `<!doctype html><html data-mixdog-mobile-tabs style="--mx-scrollbar-gutter: ${gutter}px"><head><meta name="viewport" content="width=device-width, initial-scale=1"></head><body>${PAGES[name]}</body></html>`
    );
    await page.addStyleTag({ content: styles.outputFiles[0].text });
    await page.evaluate(pageAtRest);
    return page.evaluate(MEASURE);
  };
  t.after(() => assert.deepEqual(errors, []));
  return measure;
}

const near = (actual, expected, message) =>
  assert.ok(Math.abs(actual - expected) <= 0.6, `${message}: ${round(actual)} vs ${round(expected)}`);

const BLEED = 4;
const GUTTERS = [0, 8];
const insetLine = (m) => ({ line: m.frame.left + 48 + 12, lineRight: m.frame.right - 12 });

test('every phone drawer page header opens and closes on the inset line', async (t) => {
  const measure = await openDrawerPages(t);
  for (const gutter of GUTTERS) {
    for (const name of Object.keys(PAGES)) {
      const m = await measure(name, gutter);
      const { line, lineRight } = insetLine(m);
      const label = `${name}, gutter ${gutter}`;
      near(m.title.left, line, `${label}: header title opens on the line`);
      near(m.actions.right, lineRight, `${label}: header actions close on the line`);
    }
  }
});

test('the bots page rows bleed equally past the inset line and nothing overflows', async (t) => {
  const measure = await openDrawerPages(t);
  for (const gutter of GUTTERS) {
    const frameLabel = `gutter ${gutter}`;
    const agents = await measure('agents', gutter);
    const { line, lineRight } = insetLine(agents);
    const bleed = BLEED;
    for (const row of ['leadRow', 'plainRow', 'selectedRow']) {
      near(agents[row].left, line - bleed, `agents, ${frameLabel}: ${row} highlight starts one bleed outside the line`);
      near(
        agents[row].right,
        lineRight + bleed,
        `agents, ${frameLabel}: ${row} highlight ends one bleed outside the line`
      );
    }
    near(agents.leadAvatar.left, line, `agents, ${frameLabel}: Mixy's avatar sits on the line`);
    near(agents.plainAvatar.left, line, `agents, ${frameLabel}: a plain row's avatar sits on the line`);
    near(agents.pill.left, line, `agents, ${frameLabel}: the connectors pill starts on the line`);
    near(agents.pill.right, lineRight, `agents, ${frameLabel}: the connectors pill ends on the line (no overflow)`);
    assert.ok(agents.pill.right <= agents.frame.right, 'the connectors pill stays inside the panel');
  }
});

test('the schedules page search, chips and card share the inset line', async (t) => {
  const measure = await openDrawerPages(t);
  for (const gutter of GUTTERS) {
    const frameLabel = `gutter ${gutter}`;
    const schedules = await measure('schedules', gutter);
    const { line, lineRight } = insetLine(schedules);
    near(schedules.search.left, line, `schedules, ${frameLabel}: search starts on the line`);
    near(schedules.search.right, lineRight, `schedules, ${frameLabel}: search ends on the line`);
    near(schedules.chip.left, line, `schedules, ${frameLabel}: the first chip starts on the line`);
    near(schedules.card.left, line, `schedules, ${frameLabel}: the card starts on the line`);
    near(schedules.card.right, lineRight, `schedules, ${frameLabel}: the card ends on the line`);
    assert.ok(schedules.chip.height <= 36, `schedules: compact chips (${schedules.chip.height}px)`);
    assert.equal(
      schedules.pinTone,
      schedules.sheetTone,
      'schedules: the pinned search bar paints the drawer sheet tone'
    );
  }
});

test('the sessions page headings and row text sit on the inset line and row highlights bleed equally', async (t) => {
  const measure = await openDrawerPages(t);
  for (const gutter of GUTTERS) {
    const frameLabel = `gutter ${gutter}`;
    const sessions = await measure('sessions', gutter);
    const { line, lineRight } = insetLine(sessions);
    const bleed = BLEED;
    near(sessions.heading.left, line, `sessions, ${frameLabel}: the section heading starts on the line`);
    near(sessions.rowText.left, line, `sessions, ${frameLabel}: row text starts on the line`);
    for (const key of ['plainRow', 'selectedRow']) {
      near(
        sessions[key].left,
        line - bleed,
        `sessions, ${frameLabel}: ${key} highlight starts one bleed outside the line`
      );
      near(
        sessions[key].right,
        lineRight + bleed,
        `sessions, ${frameLabel}: ${key} highlight ends one bleed outside the line`
      );
    }
  }
});

// The Studio page is the Sessions list inside the panels scroller, which clips
// sideways: its row pills must stay whole inside it, their text on the line.
test('the studio page rows stay whole inside the panels scroller, their text on the inset line', async (t) => {
  const measure = await openDrawerPages(t);
  for (const width of [360, 412]) {
    for (const gutter of GUTTERS) {
      const label = `studio, ${width}px, gutter ${gutter}`;
      const studio = await measure('studio', gutter, width);
      const { line, lineRight } = insetLine(studio);
      for (const [key, clipKey] of [
        ['selectedRow', 'selectedClip'],
        ['plainRow', 'plainClip'],
        ['nameInput', 'nameInputClip'],
      ]) {
        const clip = studio[clipKey];
        assert.ok(
          studio[key].left >= clip.left - 0.5,
          `${label}: ${key} starts at ${round(studio[key].left)}, left of its clip ${round(clip.left)} (${clip.by})`
        );
        assert.ok(studio[key].right <= clip.right + 0.5, `${label}: ${key} ends inside its clip`);
      }
      near(studio.heading.left, line, `${label}: the Boards heading starts on the line`);
      near(studio.selectedText.left, line, `${label}: the All row's content starts on the line`);
      near(studio.rowText.left, line, `${label}: a board row's content starts on the line`);
      for (const key of ['selectedRow', 'plainRow']) {
        near(studio[key].left, line - BLEED, `${label}: ${key} highlight starts one bleed outside the line`);
        near(studio[key].right, lineRight + BLEED, `${label}: ${key} highlight ends one bleed outside the line`);
      }
      near(studio.allCount.right, lineRight - 14, `${label}: the count keeps its trailing place`);
    }
  }
});
