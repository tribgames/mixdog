// Every menu marks a choice at the row's right end: label, right-hand text,
// check, submenu arrow. An icon column stands only where a row has an icon.
import assert from 'node:assert/strict';
import test from 'node:test';
import { ListTree, Save } from 'lucide-react';
import React, { act } from 'react';

import { PetMenu } from './desktop-pet-menu.tsx';
import { DiffHeaderControls } from './diff-header-controls.tsx';
import { DockOverflowMenu } from './pane-dock-chrome.tsx';
import { AccountPolicyMenu } from './provider-account-policy-menu.tsx';
import { RowOverflowMenu } from './RowOverflowMenu.tsx';
import { ScmContextMenu } from './ScmContextMenu.tsx';
import { SidebarUsageMenu } from './SidebarUsageMenu.tsx';
import { drawnMenuRow } from './test-support/menu-rows.mjs';
import { installTestDom } from './test-support/test-dom.mjs';
import { ZoomPill } from './ZoomPill.tsx';

const h = React.createElement;
const none = () => {};

async function mount(t, element) {
  const dom = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'Node', 'KeyboardEvent', 'MouseEvent'] });
  await act(async () => dom.root.render(element));
  return dom.document;
}
const click = (element) => act(async () => element.click());
const rows = (menu) =>
  [...menu.children].filter((row) => row.getAttribute('role')?.startsWith('menuitem')).map(drawnMenuRow);

test('a row menu draws the check after the label and the value, before the submenu arrow', async (t) => {
  const document = await mount(
    t,
    h(RowOverflowMenu, {
      label: 'Sessions',
      items: [
        { id: 'pin', label: 'Pin', onSelect: none },
        { id: 'day', label: '1 day', checked: true, radio: true, onSelect: none },
        { id: 'week', label: '1 week', checked: false, radio: true, onSelect: none },
        {
          id: 'group',
          label: 'Group',
          value: 'Folder',
          children: [
            { id: 'folder', label: 'Folder', checked: true, onSelect: none },
            { id: 'none', label: 'None', checked: false, onSelect: none },
          ],
        },
      ],
    })
  );
  await click(document.querySelector('.row-overflow-trigger'));
  const [menu] = document.querySelectorAll('[role="menu"]');
  assert.deepEqual(rows(menu), [['Pin'], ['1 day', 'check'], ['1 week', 'slot'], ['Group', 'Folder', 'arrow']]);
  await click(menu.querySelector('[data-action-id="group"]'));
  assert.deepEqual(rows([...document.querySelectorAll('[role="menu"]')].at(-1)), [
    ['Folder', 'check'],
    ['None', 'slot'],
  ]);
});

test('a context menu draws the check at the end and keeps an icon column only where a row has an icon', async (t) => {
  const show = (items) => h(ScmContextMenu, { state: { label: 'Panels', x: 10, y: 10, items }, onClose: none });
  const plain = await mount(
    t,
    show([
      { id: 'files', label: 'Files', checked: true, onSelect: none },
      { id: 'git', label: 'Git', checked: false, onSelect: none },
      { id: 'more', label: 'More', children: [{ id: 'info', label: 'Info', checked: true, onSelect: none }] },
    ])
  );
  assert.deepEqual(rows(plain.querySelector('[role="menu"]')), [
    ['Files', 'check'],
    ['Git', 'slot'],
    ['More', 'arrow'],
  ]);
});

test('a context menu row keeps its icon, its trailing mark and its check', async (t) => {
  const document = await mount(
    t,
    h(ScmContextMenu, {
      state: {
        label: 'Panels',
        x: 10,
        y: 10,
        items: [
          {
            id: 'terminal',
            label: 'Terminal',
            icon: h(Save, { size: 16 }),
            trailing: h('span', null, 'running'),
            checked: true,
            onSelect: none,
          },
          { id: 'other', label: 'Other', onSelect: none },
        ],
      },
      onClose: none,
    })
  );
  assert.deepEqual(rows(document.querySelector('[role="menu"]')), [
    ['icon', 'Terminal', 'running', 'check'],
    ['gap', 'Other'],
  ]);
});

test('a dock ⋯ menu lines its right-hand texts up before the check and has no empty glyph column', async (t) => {
  const document = await mount(
    t,
    h(DockOverflowMenu, {
      items: [
        { id: 'v3', label: 'v3', detail: '15:12', checked: true, onSelect: none },
        { id: 'v2', label: 'v2', detail: '15:02', checked: false, onSelect: none },
        { id: 'count', label: 'Findings', badge: 4, onSelect: none },
        { id: 'all', label: 'All versions', submenu: [{ id: 'v1', label: 'v1', onSelect: none }], onSelect: none },
      ],
    })
  );
  await click(document.querySelector('.dock-header-more'));
  assert.deepEqual(rows(document.querySelector('[role="menu"]')), [
    ['v3', '15:12', 'check'],
    ['v2', '15:02', 'slot'],
    ['Findings', '4', 'slot'],
    ['All versions', 'arrow'],
  ]);
});

test('a dock ⋯ item keeps its icon while it is checked', async (t) => {
  const document = await mount(
    t,
    h(DockOverflowMenu, {
      items: [
        { id: 'toc', label: 'Contents', icon: ListTree, checked: true, checkbox: true, onSelect: none },
        { id: 'save', label: 'Save', icon: Save, detail: 'Ctrl+S', onSelect: none },
        { id: 'format', label: 'Format', onSelect: none },
      ],
    })
  );
  await click(document.querySelector('.dock-header-more'));
  assert.deepEqual(rows(document.querySelector('[role="menu"]')), [
    ['icon', 'Contents', 'check'],
    ['icon', 'Save', 'Ctrl+S', 'slot'],
    ['gap', 'Format'],
  ]);
});

test('the usage menu marks its switches, rings and slots at the end', async (t) => {
  const document = await mount(
    t,
    h(SidebarUsageMenu, {
      pinned: true,
      onTogglePin: none,
      railBars: 'long',
      rowGroups: [{ key: 'codex', label: 'Codex', rows: [{ key: 'week', label: 'Weekly' }] }],
    })
  );
  await click(document.querySelector('.sidebar-usage-menu'));
  assert.deepEqual(rows(document.querySelector('[role="menu"]')), [
    ['Pin to rail', 'check'],
    ['Expand all accounts', 'slot'],
    ['Show percentage on rail', 'slot'],
    ['Longest period only', 'check'],
    ['5-hour + longest period', 'slot'],
    ['3 slots', 'slot'],
    ['5 slots', 'check'],
    ['All slots', 'slot'],
    ['Visible limits', 'arrow'],
  ]);
});

test('the zoom menu marks the current scale at the end', async (t) => {
  const document = await mount(t, h(ZoomPill, { level: 0.5, presets: [0.5, 2], onChange: none }));
  await click(document.querySelector('.browser-zoom-percent'));
  assert.deepEqual(rows(document.querySelector('[role="menu"]')), [
    ['Zoom to 100%', 'slot'],
    ['50%', 'check'],
    ['200%', 'slot'],
  ]);
});

test('the account switching menu marks the policy after its title and description', async (t) => {
  const document = await mount(t, h(AccountPolicyMenu, { policy: 'manual', disabled: false, onPolicy: none }));
  await click(document.querySelector('.provider-accounts-policy'));
  const drawn = rows(document.querySelector('[role="menu"]'));
  assert.equal(drawn[0][0], 'ManualUses only the selected account.');
  assert.deepEqual(
    drawn.map((row) => row.slice(1)),
    [['check'], ['slot'], ['slot']]
  );
});

test('the pet menu marks its options at the end and leaves commands unmarked', async (t) => {
  const document = await mount(
    t,
    h(PetMenu, {
      state: { pinned: true, keepAbove: false, collapsed: false },
      screenRight: 1000,
      onCommand: none,
      onClose: none,
    })
  );
  assert.deepEqual(rows(document.querySelector('[role="menu"]')), [
    ['Open chat'],
    ['Settings'],
    ['Pin above the message box', 'check'],
    ['Pin here', 'slot'],
    ['Free on screen', 'slot'],
    ['Keep above other windows', 'slot'],
    ['Collapse bubble', 'slot'],
    ['Reset position'],
    ['Turn off overlay'],
  ]);
  assert.equal(drawnMenuRow(document.querySelector('.desktop-pet-menu-size'))[0], 'Size');
});

test('the diff view menu marks the chosen view at the end', async (t) => {
  const document = await mount(t, h(DiffHeaderControls, { viewMode: 'unified', onViewModeChange: none }));
  await click(document.querySelector('.diff-more-button'));
  assert.deepEqual(rows(document.querySelector('[role="menu"]')), [
    ['Unified', 'check'],
    ['Split', 'slot'],
  ]);
});
