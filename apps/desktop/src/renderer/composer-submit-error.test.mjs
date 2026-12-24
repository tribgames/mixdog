import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import i18n from './i18n';
import { composerSubmitErrorText } from './composer-submit-error';
import { codedErrorParams, ipcErrorEnvelope, ipcErrorFromEnvelope } from '../shared/coded-error';
import { MEDIA_CODES, mediaErrorCode } from '../shared/media-error-codes';
import { roomMemberSwitchedOffError } from '../shared/room-error-codes';
import { SUPPORTED_UI_LANGUAGES } from '../shared/ui-language';

const KEY = '"{{name}}" is switched off.';
const GENERIC = 'This bot is switched off.';

// What the preload does with an IPC refusal. The relay half (Node's executeRemoteFrame in remote-methods.ts, and its redaction of
// error params) went with the Node relay; a phone now gets the core's error (uncovered-cases.md).
const overIpc = (error) => ipcErrorFromEnvelope(structuredClone(ipcErrorEnvelope(error)));

test('a send to a switched-off room member shows the refusal in the UI language', async () => {
  for (const { value } of SUPPORTED_UI_LANGUAGES) {
    if (value === 'en') continue;
    const catalog = JSON.parse(readFileSync(new URL(`./locales/${value}.json`, import.meta.url), 'utf8'));
    assert.ok(catalog[KEY], `${value} has the string`);
    assert.ok(catalog[GENERIC], `${value} has the generic string`);
    i18n.addResourceBundle(value, 'translation', catalog);
  }
  const original = roomMemberSwitchedOffError('Release');
  assert.equal(original.message, '"Release" is switched off.');
  await i18n.changeLanguage('ko');
  try {
    for (const error of [original, overIpc(original)]) {
      assert.equal(composerSubmitErrorText(error), '"Release" 봇이 꺼져 있습니다.');
    }
    // The name never comes from the prose: no param, generic localized text.
    const bare = Object.assign(new Error('"Release" is switched off.'), { code: 'ROOM_MEMBER_SWITCHED_OFF' });
    for (const error of [bare, overIpc(bare)]) {
      assert.equal(composerSubmitErrorText(error), '이 봇이 꺼져 있습니다.');
    }
    // Other messages, or the prose without the code, are shown as they came.
    assert.equal(composerSubmitErrorText(new Error('Write a message to send.')), 'Write a message to send.');
    assert.equal(composerSubmitErrorText(new Error('"Release" is switched off.')), '"Release" is switched off.');
  } finally {
    await i18n.changeLanguage('en');
  }
});

test('audio or video the core refused is told by its code and shown in the core’s own words', () => {
  const refusal = Object.assign(new Error('clip.mp4 was not sent to gpt-5: gpt-5 takes no video.'), {
    code: 'media-model',
  });
  // `contextBridge` hands the page the message alone.
  for (const error of [refusal, overIpc(refusal), new Error(overIpc(refusal).message)]) {
    assert.equal(mediaErrorCode(error), 'media-model');
    assert.equal(composerSubmitErrorText(error), 'clip.mp4 was not sent to gpt-5: gpt-5 takes no video.');
  }
  assert.equal(mediaErrorCode(new Error('clip.mp4 was not sent')), undefined);
  assert.equal(mediaErrorCode(roomMemberSwitchedOffError('Release')), undefined);
  const core = readFileSync(
    new URL('../../../../native/core/crates/mixdog-core-api/src/domain/media_input.rs', import.meta.url),
    'utf8'
  );
  const codes = [...core.matchAll(/MediaReason::[^\n]* => "(media-[a-z-]+)"/g)].map(([, code]) => code);
  assert.deepEqual([...MEDIA_CODES], codes);
});

test('error params are whitelisted strings, and the IPC envelope drops a param no code declares', () => {
  const code = 'ROOM_MEMBER_SWITCHED_OFF';
  assert.deepEqual(codedErrorParams(code, { name: 'Rel', other: 'x' }), { name: 'Rel' });
  for (const bad of [null, 'x', { name: 3 }, { name: '' }, { name: 'x'.repeat(201) }, {}]) {
    assert.equal(codedErrorParams(code, bad), undefined);
  }
  // Only codes that declare a public display param forward it.
  for (const other of ['ENOENT', 'PROJECT_UNAVAILABLE', 'WORKTREE_DIRTY', '', undefined, 'toString']) {
    assert.equal(codedErrorParams(other, { name: 'C:/secret/path.txt' }), undefined);
  }
  const file = Object.assign(new Error('x'), { code: 'ENOENT', details: { name: 'C:/secret/path.txt' } });
  assert.equal(overIpc(file).details, undefined);
});
