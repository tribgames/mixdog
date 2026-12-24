import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from '../test-support/test-dom.mjs';

const people = (count, prefix) => Array.from({ length: count }, (_, index) => `${prefix}${index + 1}`);

async function render(t, props, bridge = {}) {
  const { root, document, window } = installTestDom(t, { rootId: 'root', expose: ['HTMLElement', 'Event'] });
  window.mixdogDesktop = bridge;
  const { CreditsPanel } = await import('./credits-panel.tsx');
  await act(async () => root.render(React.createElement(CreditsPanel, props)));
  const [sponsors, contributors] = document.querySelectorAll('.settings-group');
  return { window, sponsors, contributors };
}

const names = (group) => [...group.querySelectorAll('.credits-login')].map((node) => node.textContent);
const cells = (group) => group.querySelectorAll('.credits-wall > li').length;
const pager = (group) => group.querySelector('.credits-pager');
const turn = (group, label) => act(async () => pager(group).querySelector(`[aria-label="${label}"]`).click());
const button = (group, text) => [...group.querySelectorAll('button')].find((node) => node.textContent === text);

test('both groups show the names of credits.json in order, with nothing but picture and login', async (t) => {
  const data = JSON.parse(readFileSync(new URL('./credits.json', import.meta.url), 'utf8'));
  assert.deepEqual(Object.keys(data), ['sponsors', 'contributors']);
  const { sponsors, contributors } = await render(t);
  assert.equal(sponsors.querySelector(':scope > header h3').textContent, 'Sponsors');
  assert.equal(contributors.querySelector(':scope > header h3').textContent, 'Contributors');
  for (const [group, logins] of [
    [sponsors, data.sponsors],
    [contributors, data.contributors],
  ]) {
    assert.deepEqual(names(group), logins.slice(0, 15));
    for (const person of group.querySelectorAll('.credits-person')) {
      const login = person.textContent;
      assert.equal(person.querySelector('img').getAttribute('src'), `https://github.com/${login}.png?size=128`);
    }
  }
});

test('15 people have no pager; from 16 each group turns its own pages, the last one as tall as a full one', async (t) => {
  await t.test('15', async (t) => {
    const { sponsors, contributors } = await render(t, {
      people: { sponsors: people(15, 's'), contributors: people(1, 'c') },
    });
    assert.equal(pager(sponsors), null);
    assert.equal(pager(contributors), null);
    assert.equal(cells(sponsors), 15);
    assert.equal(cells(contributors), 1);
  });
  await t.test('16', async (t) => {
    const { sponsors, contributors } = await render(t, {
      people: { sponsors: people(16, 's'), contributors: people(31, 'c') },
    });
    for (const [group, action] of [
      [sponsors, 'Become a sponsor ↗'],
      [contributors, 'Contribute ↗'],
    ]) {
      assert.ok(pager(group).nextElementSibling.contains(button(group, action)), 'the pager sits left of the button');
      assert.equal(pager(group).querySelector('[aria-label="Previous page"]').disabled, true);
    }
    assert.equal(pager(sponsors).textContent, '1 / 2');
    assert.equal(pager(contributors).textContent, '1 / 3');

    await turn(sponsors, 'Next page');
    assert.equal(pager(sponsors).textContent, '2 / 2');
    assert.deepEqual(names(sponsors), ['s16']);
    assert.equal(cells(sponsors), 15, 'empty cells hold the height');
    assert.equal(pager(sponsors).querySelector('[aria-label="Next page"]').disabled, true);
    assert.equal(pager(contributors).textContent, '1 / 3', 'the other group stays on its page');
    assert.deepEqual(names(contributors), people(15, 'c'));

    await turn(sponsors, 'Previous page');
    assert.deepEqual(names(sponsors), people(15, 's'));
  });
});

test('a picture that cannot load gives way to a placeholder, for that person only', async (t) => {
  const { window, sponsors } = await render(t, { people: { sponsors: ['one', 'two'], contributors: [] } });
  const [first, second] = sponsors.querySelectorAll('.credits-person');
  await act(async () => first.querySelector('img').dispatchEvent(new window.Event('error')));
  assert.equal(first.querySelector('img'), null);
  assert.ok(first.querySelector('.credits-avatar svg'));
  assert.equal(first.textContent, 'one');
  assert.ok(second.querySelector('img'));
});

test('people and the two heading buttons open their GitHub pages; a refusal says so in its own group', async (t) => {
  const opened = [];
  let refuse = false;
  const { sponsors, contributors } = await render(
    t,
    { people: { sponsors: ['one'], contributors: ['Two-2'] } },
    {
      async openExternal(url) {
        if (refuse) throw new Error('refused');
        opened.push(url);
      },
    }
  );
  await act(async () => sponsors.querySelector('.credits-person').click());
  await act(async () => contributors.querySelector('.credits-person').click());
  await act(async () => button(sponsors, 'Become a sponsor ↗').click());
  await act(async () => button(contributors, 'Contribute ↗').click());
  assert.deepEqual(opened, [
    'https://github.com/one',
    'https://github.com/Two-2',
    'https://github.com/sponsors/JYP8877',
    'https://github.com/tribgames/mixdog/blob/main/CONTRIBUTING.md',
  ]);
  assert.equal(sponsors.ownerDocument.querySelector('[role="alert"]'), null);

  refuse = true;
  await act(async () => contributors.querySelector('.credits-person').click());
  assert.equal(contributors.querySelector('[role="alert"]').textContent, 'Could not open the link.');
  assert.equal(sponsors.querySelector('[role="alert"]'), null);
});

test('a host without the link call shows the same failure text', async (t) => {
  const { sponsors } = await render(t, { people: { sponsors: ['one'], contributors: [] } });
  await act(async () => sponsors.querySelector('.credits-person').click());
  assert.equal(sponsors.querySelector('[role="alert"]').textContent, 'Could not open the link.');
});
