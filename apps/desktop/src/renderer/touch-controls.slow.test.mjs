// The controls a mouse finds by pointing at a row, a tab or a card, under a finger on a tablet and on a PC with a touch
// screen: real touch, so the browser itself decides what each tap presses.
import assert from 'node:assert/strict';
import test from 'node:test';
import { openPhone, wait } from './test-support/phone-sheet-browser.mjs';

const HARNESS = `
  document.documentElement.removeAttribute('data-mixdog-mobile-tabs');
  import { useState } from 'react';
  import { createRoot } from 'react-dom/client';
  import { AttachmentCard } from './attachment-card';
  import { BrowserTabStrip } from './BrowserTabStrip';
  import { ComposerElementActionsProvider } from './composer-element-actions';
  import StudioRuns from './composer-panels/studio';
  import './session-rail.css';
  import { OutputsSection } from './session-rail-outputs';
  import { SourceControlDock } from './SourceControlDock';
  import { installTouchGestures } from './touch-gestures';
  import { applyVisualizeEvent, setVisualizePanelOnScreen } from './visualize-store';
  import { WorkspaceTabStrip } from './WorkspaceTabStrip';
  installTouchGestures();
  window.did = [];
  const did = (...what) => window.did.push(what.join(' '));
  const none = async () => {};
  const file = (path) => ({ path, index: ' ', worktree: 'M', untracked: false, conflicted: path.includes('both'),
    stagedAdditions: 0, stagedDeletions: 0, unstagedAdditions: 1, unstagedDeletions: 0, additions: 1, deletions: 0 });
  const status = { repository: true, branch: 'main', detached: false, unborn: false, upstream: false, upstreamName: '',
    remote: false, ahead: 0, behind: 0, operation: '', files: [file('src/both.ts'), file('src/one.ts')] };
  const branch = (name, current) => ({ name, current, remote: false, upstream: '', lastCommitRelative: '2 days ago' });
  const run = { id: 'run-1', status: 'running', kind: 'image', lane: 'gpt', model: 'gpt-image-2', prompt: 'Blue boats',
    options: {}, progress: 40, assetId: null, error: null, startedAt: Date.now() };
  window.mixdogDesktop = {
    rendererDiagnostic() {}, gitStatus: async () => status,
    gitBranches: async () => [branch('main', true), branch('fix/login', false)],
    gitCheckout: async (_, name) => did('checkout', name), gitRenameBranch: none, gitDeleteBranch: none,
    gitRevert: none, gitRestore: none, gitStage: async () => did('resolved'),
    visualizeCommand: async ({ action, tabId }) => did(action, tabId),
    mediaUrl: () => '', invokeCapability: async ({ capability }) => { did(capability); return { value: null }; },
    sections: {
      core: async () => false, snapshot: async () => ({ status: 'ready', entries: [] }),
      subscribe(listener) {
        const entry = { section: 'mediaJobs', key: run.id, revision: 1, value: run };
        setTimeout(() => listener({ kind: 'sections', changes: [{ section: 'mediaJobs', key: run.id, entry }] }));
        return () => {};
      },
    },
  };
  const output = (id) => ({ id, label: id, panes: [{ kind: 'html', label: id, target: id + '.html', url: '' }] });
  applyVisualizeEvent({ sessionId: 's', state: { sessionId: 's', active: 'shown', tabs: [output('shown'), output('other')] } });
  setVisualizePanelOnScreen('s', true);
  function Tabs() {
    const [open, setOpen] = useState('a');
    const [page, setPage] = useState('a');
    const tabs = ['a', 'b', 'c'].map((key) => ({ key, title: 'Session ' + key, selection: { kind: 'session', id: key, title: key } }));
    const pages = ['a', 'b'].map((id) => ({ id, title: 'Page ' + id, url: 'https://a.test/', active: id === page, loading: false, kind: 'page' }));
    return <>
      <div className="pane-cell is-focused" style={{ height: 44, width: 600 }}>
        <WorkspaceTabStrip tabs={tabs} activeKey={open} focused onReorderTab={none} onNewTask={none}
          onSelectTab={({ key }) => { did('tab', key); setOpen(key); }} onCloseTab={({ key }) => did('close tab', key)} />
      </div>
      <div style={{ width: 600 }}>
        <BrowserTabStrip tabs={pages} onSelect={async (id) => { did('page', id); setPage(id); }}
          onClose={async (id) => did('close page', id)} />
      </div>
    </>;
  }
  createRoot(document.getElementById('viewer')).render(
    <div style={{ position: 'fixed', inset: 0, zIndex: 9, overflow: 'hidden' }}>
      <Tabs />
      <div className="composer-attachments" style={{ width: 240 }}>
        <AttachmentCard kind="pasted" name="note.txt" content="text" meta="1 line"
          onEdit={() => did('edit')} onRemove={() => did('remove')} />
        <AttachmentCard kind="text" name="b.txt" content="text" onRemove={() => did('remove')} removeDisabled />
        <AttachmentCard kind="text" name="c.txt" content="text" onRemove={() => did('remove')} />
      </div>
      <div className="composer-attachments schedules-attachments" style={{ position: 'absolute', left: 340, top: 520, width: 240 }}>
        {['d', 'e', 'f'].map((name) => <AttachmentCard key={name} kind="text" name={name} content="text" onRemove={() => {}} />)}
      </div>
      <aside className="utility-dock" data-state="open" style={{ width: 320, height: 400 }}>
        <SourceControlDock projectPath="/p" status={status} statusReady statusError="" active readinessKey="k"
          onReadyChange={() => {}} onRefreshStatus={none} onOpenFile={(_, path) => did('open', path)}
          onOpenDiff={() => did('diff')} />
      </aside>
      <div style={{ position: 'absolute', left: 340, top: 120, width: 300, display: 'grid', gap: 20 }}>
        <div className="session-rail"><OutputsSection sessionId="s" open onToggle={() => {}} /></div>
        <section className="composer-island-panel" data-panel="studio">
          <ComposerElementActionsProvider value={{ descriptors: new Map([['studio', { id: 'studio', onActivate() {} }]]), views: [] }}>
            <StudioRuns readOnly={false} close={() => did('to the Studio')} />
          </ComposerElementActionsProvider>
        </section>
      </div>
    </div>
  );
`;

const DEVICES = {
  'a tablet': { width: 820, height: 1180, deviceScaleFactor: 1, isMobile: true, hasTouch: true },
  'a PC with a mouse and a touch screen': { width: 1280, height: 800, deviceScaleFactor: 1 },
};

for (const [device, viewport] of Object.entries(DEVICES)) {
  test(`under a finger on ${device} a tap presses only what it shows, and what a phone shows is there`, async (t) => {
    const { page, touch, tap, messages } = await openPhone(t, HARNESS, 'touch-controls', { viewport });
    assert.equal(await page.evaluate(() => matchMedia('(hover: hover)').matches), !viewport.hasTouch);
    await page.waitForSelector('.studio-run-cancel');
    await page.waitForSelector('.session-outputs-row[data-kind]');
    await page.evaluate(() => document.fonts.ready.then(() => undefined));
    /** The places of all that `selector` names, and whether each can be seen there. */
    const places = (selector) =>
      page.$$eval(selector, (nodes) =>
        nodes.map((node) => {
          const { x, y, width, height, right } = node.getBoundingClientRect();
          const middle = [x + width / 2, y + height / 2];
          const seen = node.checkVisibility({ opacityProperty: true, visibilityProperty: true });
          return {
            middle,
            end: [right - 20, middle[1]],
            width,
            height,
            seen,
            hit: node.contains(document.elementFromPoint(...middle)),
          };
        })
      );
    const seen = async (selector) => (await places(selector)).map((place) => place.seen && place.hit);
    const press = async (spot, done = 'window.did.length > 0') => {
      await page.evaluate(() => (window.did.length = 0));
      await tap(...spot);
      await page.waitForFunction(done);
      // Apart from the next tap, as two at once are a double tap.
      await wait(350);
      return page.evaluate(() => window.did);
    };

    for (const [tab, close, name] of [
      ['.workspace-tab', '.workspace-tab-close', 'tab'],
      ['.browser-tab', '.browser-tab-close', 'page'],
    ]) {
      const [, second] = await places(tab);
      assert.deepEqual(await press(second.end), [`${name} b`], 'a tap at the end of a tab not selected selects it');
      assert.deepEqual((await seen(close)).slice(0, 2), [false, true], 'the X is on the selected tab');
      assert.deepEqual(await press((await places(close))[1].middle), [`close ${name} b`]);
    }

    assert.deepEqual(await press((await places('.attachment-card-edit'))[0].middle), ['edit']);
    assert.deepEqual(await press((await places('.attachment-card-remove'))[0].middle), ['remove']);
    const cardButtons = await page.$$eval('.attachment-card > :is([class*="-edit"], [class*="-remove"])', (buttons) =>
      buttons.map((button) => {
        button.scrollIntoView({ block: 'nearest', inline: 'center' });
        const card = button.parentElement;
        const row = card.parentElement;
        const box = button.getBoundingClientRect();
        const clip = row.getBoundingClientRect();
        return {
          shown: button.checkVisibility({ opacityProperty: true }),
          whole: box.left >= clip.left && box.right <= clip.right && box.top >= clip.top && box.bottom <= clip.bottom,
          apart: Array.from(row.children, (other) => [other, other.getBoundingClientRect()]).every(
            ([other, { left, right, top, bottom }]) =>
              other === card || box.right <= left || box.left >= right || box.bottom <= top || box.top >= bottom
          ),
        };
      })
    );
    assert.deepEqual(
      cardButtons,
      [true, true, false, true, true, true, true].map((shown) => ({ shown, whole: true, apart: true })),
      'all but the disabled one, whole in a narrow row and over no other card'
    );

    const files = '.dock-scm-file-actions > button';
    assert.deepEqual(await seen(files), [true, true, true, true], 'two on each changed file');
    const [open, resolve] = await places(files);
    assert.deepEqual(await press(open.middle), ['open src/both.ts']);
    assert.deepEqual(await press(resolve.middle), ['resolved']);

    assert.deepEqual(await seen('.session-outputs-row[data-kind] > .session-outputs-close'), [false, true]);
    assert.deepEqual(await press((await places('[data-selected] > .session-outputs-close'))[0].middle), [
      'close shown',
    ]);
    assert.deepEqual(await press((await places('.session-outputs-row[data-kind]'))[0].end), ['activate other']);

    const [work] = await places('.agent-pool-row');
    assert.deepEqual(await press(work.middle), ['to the Studio'], 'a run opens by its row');
    assert.deepEqual(await press((await places('.studio-run-cancel'))[0].middle), ['cancelMediaJob']);

    await tap(...(await places('.dock-scm-branch-button'))[0].middle);
    await page.waitForSelector('.dock-scm-branch-row');
    const more = await places('.dock-scm-branch-more');
    assert.deepEqual(
      more.map(({ width, height, seen, hit }) => [width, height, seen && hit]),
      [
        [44, 40, true],
        [44, 40, true],
      ]
    );
    const menu = () =>
      page.$$eval('.dock-scm-context-menu [role="menuitem"]', (items) => items.map((item) => item.textContent));
    assert.deepEqual(
      await press(more[1].middle, "document.querySelector('.dock-scm-context-menu')"),
      [],
      'nothing is renamed, deleted or checked out'
    );
    const byButton = await menu();
    assert.ok(byButton.includes('Rename…') && byButton.includes('Delete…'), byButton.join());
    const menuPlace = async () => {
      const [{ x, y }] = await page.$$eval('.dock-scm-context-menu', (menus) =>
        menus.map((node) => node.getBoundingClientRect().toJSON())
      );
      return [x, y].map(Math.round);
    };
    const underButton = await menuPlace();
    assert.ok(Math.abs(underButton[1] - more[1].middle[1]) < 40, `the menu is at its button: ${underButton}`);
    // A tap on the picker beside the menu closes the menu alone.
    const closeMenu = async () => {
      await tap(...(await places('.dock-scm-branch-list h3'))[0].middle);
      await page.waitForFunction(() => !document.querySelector('.dock-scm-context-menu'));
    };
    await closeMenu();
    await page.evaluate(() => document.querySelectorAll('.dock-scm-branch-more')[1].focus());
    await page.keyboard.press('Enter');
    await page.waitForSelector('.dock-scm-context-menu');
    assert.deepEqual([await menu(), await menuPlace()], [byButton, underButton], 'Enter opens it in the same place');
    await closeMenu();
    const [, row] = await places('.dock-scm-branch-main');
    await touch('touchStart', [row.middle]);
    await page.waitForSelector('.dock-scm-context-menu');
    await touch('touchEnd', []);
    assert.deepEqual(await menu(), byButton, 'the same menu as by a long press');
    await closeMenu();
    await wait(350);
    await page.mouse.move(...row.middle);
    // The rows take their place for a mouse once one moves.
    await page.mouse.move(...(await places('.dock-scm-branch-main'))[1].middle);
    await wait(350);
    assert.deepEqual(
      await seen('.dock-scm-branch-row:not([data-current]) small'),
      [viewport.hasTouch === true],
      'the age gives way only where Rename and Delete take its place'
    );
    assert.deepEqual(messages, []);
  });
}
