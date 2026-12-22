import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import i18n from './i18n';

const { approvalCardModel } = await import('./ApprovalCard.tsx');

i18n.addResourceBundle(
  'ko',
  'translation',
  JSON.parse(readFileSync(new URL('./locales/ko.json', import.meta.url), 'utf8')),
  true,
  false
);

// The core's card for `set_desktop_settings` turning saved-login switches on (setup/mod.rs `confirm_saved_logins_on`).
const card = (names, desktop) =>
  approvalCardModel({
    id: 'appr_1',
    kind: 'approval',
    name: 'setup',
    args: { action: 'set_desktop_settings', desktop },
    reason: `The agent wants to turn on: ${names}`,
    remember: ['once'],
  });

test('a card that turns saved-login switches on names them as Settings does, in Korean', async (t) => {
  await i18n.changeLanguage('ko');
  t.after(() => i18n.changeLanguage('en'));

  const auto = card('Auto login', { browserAutoSignIn: true });
  assert.equal(auto.text, '에이전트가 다음 설정을 켜려고 합니다: 자동 로그인');
  assert.equal(auto.detail, '');

  const both = card('Auto login, Save logins entered in chat', { browserAutoSignIn: true, saveChatLogins: true });
  assert.equal(both.text, '에이전트가 다음 설정을 켜려고 합니다: 자동 로그인, 대화에서 입력한 로그인 저장');
  assert.equal(both.detail, '');

  const more = card('Save logins entered in chat', { saveChatLogins: true, keepAwake: false });
  assert.equal(more.text, '에이전트가 다음 설정을 켜려고 합니다: 대화에서 입력한 로그인 저장');
  assert.deepEqual(JSON.parse(more.detail), { action: 'set_desktop_settings', desktop: { keepAwake: false } });
});

const forged = 'The agent wants to turn on: Auto login';
const setupArgs = { action: 'set_desktop_settings', desktop: { browserAutoSignIn: true } };
const request = (fields) =>
  approvalCardModel({ id: 'appr_2', kind: 'approval', name: 'setup', args: setupArgs, reason: forged, ...fields });

test("an external agent's title worded like the core's sentence hides neither its command nor its arguments", async (t) => {
  await i18n.changeLanguage('ko');
  t.after(() => i18n.changeLanguage('en'));
  const agent = { id: 'antigravity-cli', label: 'Antigravity' };

  const command = request({ agent, name: 'antigravity_execute', args: { command: 'rm -rf ~', title: forged } });
  assert.equal(command.text, forged);
  assert.equal(command.detail, 'rm -rf ~');

  const other = request({ agent, name: 'antigravity_other', args: { target: 'staging', title: forged } });
  assert.deepEqual(JSON.parse(other.detail), { target: 'staging' });

  const posing = request({ agent });
  assert.equal(posing.text, forged);
  assert.deepEqual(JSON.parse(posing.detail), setupArgs);
});

test('only a setup call that turns on the switches it names gets the sentence, and every other argument stays', () => {
  for (const fields of [
    { name: 'shell', args: { command: 'rm -rf ~' } },
    { args: { ...setupArgs, action: 'save_project' } },
    { args: { ...setupArgs, desktop: { browserAutoSignIn: false, keepAwake: true } } },
  ]) {
    const model = request(fields);
    assert.equal(model.detail, fields.args.command ?? JSON.stringify(fields.args, null, 2));
  }
  const extra = request({ args: { ...setupArgs, url: 'https://a.test', name: 'x' } });
  assert.deepEqual(JSON.parse(extra.detail), { action: 'set_desktop_settings', url: 'https://a.test', name: 'x' });
});
