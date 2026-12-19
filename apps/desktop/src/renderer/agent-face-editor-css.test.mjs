import assert from 'node:assert/strict';
import { readdirSync, readFileSync } from 'node:fs';
import test from 'node:test';
import postcss from 'postcss';

const renderer = new URL('./', import.meta.url);
const sheet = new URL('agent-face-editor.css', renderer);

// The bot create dialog's "My image" list rendered with bullets: its rules lived in routines.css, which only the
// Routines and agent room panes load, so a dialog opened from the sidebar had none of them.
test('the avatar editor brings its own sheet, the one home of its rules', () => {
  const source = readFileSync(new URL('agent-face-editor.tsx', renderer), 'utf8');
  assert.match(source, /^import '\.\/agent-face-editor\.css';$/m);
  const selectors = [];
  postcss.parse(readFileSync(sheet, 'utf8')).walkRules((rule) => selectors.push(rule.selector));
  for (const selector of ['.agent-avatar-states > ul', '.agent-avatar-state', '.agent-avatar-state-actions > button'])
    assert.ok(selectors.includes(selector), `${selector} is in agent-face-editor.css`);

  const others = [renderer, new URL('./desktop/', renderer), new URL('./settings/', renderer)]
    .flatMap((dir) => readdirSync(dir).map((name) => new URL(name, dir)))
    .filter((url) => url.pathname.endsWith('.css') && url.href !== sheet.href);
  for (const url of others)
    postcss.parse(readFileSync(url, 'utf8')).walkRules((rule) => {
      assert.ok(!/\.agent-avatar-state/.test(rule.selector), `${url.pathname.split('/').pop()}: ${rule.selector}`);
    });
});
