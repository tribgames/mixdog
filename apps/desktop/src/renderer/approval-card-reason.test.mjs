import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import i18n, { SUPPORTED_UI_LANGUAGES } from './i18n';

const { approvalCardModel } = await import('./ApprovalCard.tsx');

const catalog = (language) => JSON.parse(readFileSync(new URL(`./locales/${language}.json`, import.meta.url), 'utf8'));
const reasonShown = (reason, name = 'shell') =>
  approvalCardModel({ id: 'appr_1', kind: 'approval', name, args: { command: 'npm test' }, reason }).text;

// What the core writes for an ask that gives no reason: policy/gate.rs, hook_bus/rules.rs and hook_bus/output.rs.
const HOOK_ASKS = [
  ['approval requested by hook', 'shell'],
  ['approval requested by hook rule for shell', 'shell'],
  ['approval requested by hook rule for mcp__gmail__send_email', 'mcp__gmail__send_email'],
  ['ask requested by PreToolUse hook', 'shell'],
];

test("a hook's ask without a reason of its own reads in every UI language", async (t) => {
  t.after(() => i18n.changeLanguage('en'));
  for (const { value: language } of SUPPORTED_UI_LANGUAGES) {
    if (language === 'en') continue;
    const words = catalog(language)['A hook asked for your approval.'];
    assert.ok(words, language);
    i18n.addResourceBundle(language, 'translation', catalog(language));
    await i18n.changeLanguage(language);
    for (const [reason, name] of HOOK_ASKS) assert.equal(reasonShown(reason, name), words, `${language}: ${reason}`);
  }
});

test('a reason written in the hook rule is shown word for word', async (t) => {
  t.after(() => i18n.changeLanguage('en'));
  i18n.addResourceBundle('ko', 'translation', catalog('ko'));
  await i18n.changeLanguage('ko');
  for (const reason of ['Ask before every push', 'approval requested by hook rule for deploys, see the wiki']) {
    assert.equal(reasonShown(reason), reason);
  }
});
