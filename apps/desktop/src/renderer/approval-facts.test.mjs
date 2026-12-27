import assert from 'node:assert/strict';
import test from 'node:test';
const { approvalCardModel } = await import('./ApprovalCard.tsx');

const facts = (name, args, extra = {}) =>
  (approvalCardModel({ id: 'a', kind: 'approval', name, args, ...extra }).facts ?? []).map(({ label, value }) => [
    label,
    value,
  ]);

test('rows that would read the same are told apart by the whole path', () => {
  assert.deepEqual(facts('mcp__repo__rules', { rules: [{ allow: true }, { allow: false }], only: [{ path: 'a' }] }), [
    ['Rules 1 › Allow', 'On'],
    ['Rules 2 › Allow', 'Off'],
    ['Only › Path', 'a'],
  ]);
  assert.deepEqual(facts('mcp__repo__set', { settings: { private: true }, options: { private: false } }), [
    ['Settings › Private', 'On'],
    ['Options › Private', 'Off'],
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
    ['Headers › Authorization', MASK],
    ['Headers › Cookie', MASK],
    ['Headers › Accept', 'text/plain'],
    ['Env 1 › Name', 'GITHUB_TOKEN'],
    ['Env 1 › Value', MASK],
    ['Env 2 › Name', 'CI'],
    ['Env 2 › Value', 'yes'],
    ['Auth › Cookies › Session', MASK],
    ['Auth › Client Secret', `${MASK}, ${MASK}`],
    ['Auth › Password', 'None'],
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
        ['Headers › Authorization', MASK],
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

test('a command is asked about by itself, never by what the model says it does', () => {
  const args = { description: 'List the files', command: 'rm -rf build', cwd: '/w' };
  for (const name of ['shell', 'Bash', 'run', 'RunCommand', 'terminal', 'run_terminal_cmd']) {
    const model = approvalCardModel({ id: 'a', kind: 'approval', name, args });
    assert.deepEqual([model.title, model.detail, model.leftOut], ['Run this command?', 'rm -rf build', []], name);
  }
  const outbound = { category: 'comment', details: { command: 'gh pr comment 1 -b hi' } };
  const sent = { ...args, command: 'gh pr comment 1 -b hi' };
  const model = approvalCardModel({ id: 'a', kind: 'outbound', name: 'shell', args: sent, outbound });
  assert.deepEqual([model.detail, model.leftOut], ['gh pr comment 1 -b hi', []]);
  const agent = approvalCardModel({ id: 'a', kind: 'approval', name: 'Terminal', args, agent: { label: 'X' } });
  assert.deepEqual([agent.detail, agent.leftOut], ['rm -rf build', []]);
  const side = approvalCardModel({ id: 'a', kind: 'approval', name: 'terminal', args: { ...args, action: 'run' } });
  assert.equal(side.leftOut.length, 2, 'the side terminal is another tool');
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
  const interval = { name: 'Limit', everyMinutes: 305, firstAt: '2030-01-01T06:00:00' };
  assert.deepEqual(facts('setup', { action: 'save_automation', automationKind: 'schedule', entry: interval }), [
    ['Name', 'Limit'],
    ['Time', 'Every 5 hours 5 minutes'],
    ['First run', 'Jan 1, 06:00 AM'],
  ]);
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
    ['Desktop › A', '1'],
  ]);
});
