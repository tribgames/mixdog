import assert from 'node:assert/strict';
import test from 'node:test';
import i18n from './i18n';

const { approvalCardModel } = await import('./ApprovalCard.tsx');

const facts = (name, args, extra = {}) =>
  (approvalCardModel({ id: 'a', kind: 'approval', name, args, ...extra }).facts ?? []).map(({ label, value }) => [
    label,
    value,
  ]);

test('every value names its own key, however few stand beside it', async () => {
  await i18n.changeLanguage('en');
  assert.deepEqual(facts('mcp__repo__update', { settings: { private: false } }), [['Settings › Private', 'Off']]);
  assert.deepEqual(facts('mcp__repo__delete', { options: { force_delete: true } }), [['Options › Force delete', 'On']]);
  assert.deepEqual(
    facts('mcp__notion__update_page', {
      page_id: 'p1',
      properties: { Status: { status: { name: 'Done' } }, Due: { date: { start: '2026-12-28' } } },
    }),
    [
      ['Page', 'p1'],
      ['Properties › Status › Status › Name', 'Done'],
      ['Properties › Due › Date › Start', '2026-12-28'],
    ]
  );
  assert.deepEqual(facts('mcp__repo__rules', { rules: [{ allow: true }, { allow: false }], only: [{ path: 'a' }] }), [
    ['Rules 1 › Allow', 'On'],
    ['Rules 2 › Allow', 'Off'],
    ['Only › Path', 'a'],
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
    ['Desktop › A', '1'],
  ]);
});
