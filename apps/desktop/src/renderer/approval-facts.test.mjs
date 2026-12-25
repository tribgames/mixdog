import assert from 'node:assert/strict';
import test from 'node:test';
import i18n from './i18n';

const { approvalCardModel } = await import('./ApprovalCard.tsx');

const facts = (name, args, extra = {}) =>
  (approvalCardModel({ id: 'a', kind: 'approval', name, args, ...extra }).facts ?? []).map(({ label, value }) => [
    label,
    value,
  ]);

test('a value reads under the shortest end of its path that names it and is its own in the card', async () => {
  await i18n.changeLanguage('en');
  assert.deepEqual(facts('mcp__repo__update', { settings: { private: false } }), [['Private', 'Off']]);
  assert.deepEqual(facts('mcp__repo__delete', { options: { force_delete: true } }), [['Force delete', 'On']]);
  // A name, a value, an id, a type, a date's start or a switch says nothing alone; no part is said twice.
  assert.deepEqual(
    facts('mcp__notion__update_page', {
      page_id: 'p1',
      parent: { id: 'd1' },
      properties: { Status: { status: { name: 'Done' } }, Due: { date: { start: '2026-12-28' } } },
      sync: { enabled: true },
    }),
    [
      ['Page', 'p1'],
      ['Parent › Id', 'd1'],
      ['Status › Name', 'Done'],
      ['Due › Date › Start', '2026-12-28'],
      ['Sync › Enabled', 'On'],
    ]
  );
});

test('rows that would read the same say as much of their path as tells them apart', () => {
  assert.deepEqual(facts('mcp__repo__rules', { rules: [{ allow: true }, { allow: false }], only: [{ path: 'a' }] }), [
    ['Rules 1 › Allow', 'On'],
    ['Rules 2 › Allow', 'Off'],
    ['Path', 'a'],
  ]);
  assert.deepEqual(facts('mcp__repo__copy', { from: { repo: { branch: 'a' } }, to: { repo: { branch: 'b' } } }), [
    ['From › Repo › Branch', 'a'],
    ['To › Repo › Branch', 'b'],
  ]);
  assert.deepEqual(facts('mcp__repo__set', { private: true, fork: { private: false } }), [
    ['Private', 'On'],
    ['Fork › Private', 'Off'],
  ]);
  // The card's own account row counts too.
  assert.deepEqual(facts('mcp__repo__set', { target: { account: 'other' } }, { account: 'mine' }), [
    ['Target › Account', 'other'],
  ]);
});

const MASK = '••••••';

test('a secret keeps its name and loses its value, at any depth, in the list and in the raw request', () => {
  const args = {
    api_key: 'sk-1',
    headers: { Authorization: 'Bearer sk-2', Cookie: 'sid=sk-3', Accept: 'text/plain' },
    env: [
      { name: 'GITHUB_TOKEN', value: 'sk-4' },
      { name: 'CI', value: 'yes' },
    ],
    auth: { cookies: { session: 'sk-5' }, clientSecret: ['sk-6', 'sk-7'], password: '' },
  };
  assert.deepEqual(facts('mcp__http__send', args), [
    ['API key', MASK],
    ['Authorization', MASK],
    ['Cookie', MASK],
    ['Accept', 'text/plain'],
    ['Env 1 › Name', 'GITHUB_TOKEN'],
    ['Env 1 › Value', MASK],
    ['Env 2 › Name', 'CI'],
    ['Env 2 › Value', 'yes'],
    ['Session', MASK],
    ['Client Secret', `${MASK}, ${MASK}`],
    ['Password', 'None'],
  ]);
  const model = approvalCardModel({ id: 'a', kind: 'approval', name: 'mcp__http__send', args });
  assert.doesNotMatch(JSON.stringify(model), /sk-\d/);
  assert.deepEqual(JSON.parse(model.detail).headers, { Authorization: MASK, Cookie: MASK, Accept: 'text/plain' });
  assert.equal(args.api_key, 'sk-1', 'the request itself is untouched');
});

test('a secret beside the words a card shows is masked, and in an address as the tool cards mask it', () => {
  const beside = (name, args) => {
    const model = approvalCardModel({ id: 'a', kind: 'approval', name, args });
    return [model.detail, model.leftOut.map(({ label, value }) => [label, value])];
  };
  assert.deepEqual(
    beside('web_fetch', {
      url: 'https://a.test/?q=1&api_key=sk-1',
      api_key: 'sk-1',
      headers: { Authorization: 'sk-2' },
    }),
    [
      `https://a.test/?q=1&api_key=${MASK}`,
      [
        ['API key', MASK],
        ['Authorization', MASK],
      ],
    ]
  );
  assert.deepEqual(beside('office', { path: 'a.pdf', action: 'export', password: 'pw-1', ownerPassword: 'pw-2' }), [
    'a.pdf',
    [
      ['Action', 'Export'],
      ['Password', MASK],
      ['Owner Password', MASK],
    ],
  ]);
});

test('an empty group, list or text is said to be empty', () => {
  assert.deepEqual(facts('mcp__repo__update', { settings: {}, labels: [], note: '', owner: null }), [
    ['Settings', 'None'],
    ['Labels', 'None'],
    ['Note', 'None'],
    ['Owner', 'None'],
  ]);
  assert.deepEqual(facts('setup', { action: 'set_desktop_settings', desktop: {} }), [['Desktop', 'None']]);
});

test('two keys one name would cover are told apart by the keys themselves', () => {
  assert.deepEqual(facts('mcp__repo__move', { project: 'a', project_id: 'b', ' ': 1 }), [
    ['project', 'a'],
    ['project_id', 'b'],
    ['" "', '1'],
  ]);
});

test('a setup call says what its title does not: another action, its groups, an unknown kind', () => {
  assert.deepEqual(facts('setup', { action: 'set_desktop_settings', desktop: { keepAwake: true } }), [
    ['Keep Awake', 'On'],
  ]);
  assert.deepEqual(
    facts('setup', {
      action: 'save_automation',
      automationKind: 'schedule',
      entry: { name: 'Digest', enabled: false },
    }),
    [
      ['Name', 'Digest'],
      ['Enabled', 'Off'],
    ]
  );
  assert.deepEqual(facts('setup', { action: 'save_automation', automationKind: 'trigger', entry: { name: 'x' } }), [
    ['Automation Kind', 'trigger'],
    ['Name', 'x'],
  ]);
  assert.deepEqual(facts('setup', { action: 'set_desktop_settings', desktop: { a: 1 }, webhook: { enabled: true } }), [
    ['A', '1'],
    ['Webhook › Enabled', 'On'],
  ]);
  assert.deepEqual(facts('setup', { action: 'set_desktop_settings', desktop: { a: 1 } }, { agent: { label: 'X' } }), [
    ['Action', 'Set desktop settings'],
    ['A', '1'],
  ]);
});
