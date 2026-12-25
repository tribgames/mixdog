import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { installTestDom } from './test-support/test-dom.mjs';

// What the core says of audio, video and documents the model was not given: transcript notices, a failed turn and room rows.
const { restore } = installTestDom(null, {
  html: '<!doctype html><html><body><main id="root"></main></body></html>',
  expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'CustomEvent', 'MutationObserver'],
});
test.after(() => restore());
window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });

const { default: i18n } = await import('./i18n.ts');
const { SUPPORTED_UI_LANGUAGES } = await import('../shared/ui-language.ts');
const { mediaRefusalText } = await import('./localized-error.ts');
const { sessionNoticeText } = await import('./session-notice.ts');
const { TranscriptRow } = await import('./transcript-row.tsx');
const { transcriptRowNode } = await import('./conversation-support.tsx');

const LANGUAGES = SUPPORTED_UI_LANGUAGES.map(({ value }) => value);
for (const language of LANGUAGES.filter((value) => value !== 'en')) {
  const catalog = JSON.parse(readFileSync(new URL(`./locales/${language}.json`, import.meta.url), 'utf8'));
  i18n.addResourceBundle(language, 'translation', catalog);
}

const CORE = readFileSync(
  new URL('../../../../native/core/crates/mixdog-core-api/src/domain/media_input.rs', import.meta.url),
  'utf8'
);
const CORE_CODES = [...CORE.matchAll(/MediaReason::[^\n]* => "(media-[a-z-]+)"/g)].map(([, code]) => code);
const INTAKE = ['mixdog-core/src/run_host/prompt_intake.rs', 'mixdog-core-host-media/src/media.rs'].map((path) =>
  readFileSync(new URL(`../../../../native/core/crates/${path}`, import.meta.url), 'utf8')
);
const FILE_CODES = [
  'media-file-access',
  'media-file-missing',
  'media-pdf-pages',
  'media-pdf-size',
  'media-pdf-unreadable',
];

async function inEvery(languages, check) {
  try {
    for (const language of languages) {
      await i18n.changeLanguage(language);
      await check(language);
    }
  } finally {
    await i18n.changeLanguage('en');
  }
}

const notSent = (params) => ({ code: 'provider-images-not-sent', params: { model: 'gpt-5', ...params } });
const MIXED = { count: '4', scope: 'history', kinds: 'image,audio,video', image: '2', audio: '1', video: '1' };

test('files left out of an earlier message are named by kind and count, with the reason', () => {
  assert.equal(
    sessionNoticeText(notSent({ ...MIXED, reason: 'unsupported' })),
    'Files from earlier in this conversation are not sent to gpt-5 because it does not support them: images (2), audio (1), video (1).'
  );
  assert.equal(
    sessionNoticeText(notSent({ count: '3', scope: 'history', kinds: 'video', reason: 'limit', video: '3' })),
    'Files from earlier in this conversation are not sent to gpt-5 because the request would be too large: video (3).'
  );
});

test("images of the message itself keep today's sentence, from an older core and a new one alike", () => {
  const today = '2 images in this message were not sent to gpt-5 because it does not support images.';
  assert.equal(sessionNoticeText(notSent({ count: '2' })), today);
  const images = { count: '2', scope: 'message', kinds: 'image', reason: 'unsupported', image: '2' };
  assert.equal(sessionNoticeText(notSent(images)), today);
});

test('a left-out notice that says something else keeps the text of the core', () => {
  for (const params of [
    { ...MIXED, reason: 'policy' },
    { ...MIXED, scope: 'project', reason: 'limit' },
    { ...MIXED, kinds: 'image,model3d', reason: 'limit' },
    { ...MIXED, reason: 'limit', until: 'tomorrow' },
    { count: '1', scope: 'message', kinds: 'audio', reason: 'limit', audio: '1' },
  ]) {
    assert.equal(sessionNoticeText(notSent(params)), null, JSON.stringify(params));
  }
});

test('a document that could not be read is named with the reason', () => {
  const unread = (reason) => sessionNoticeText({ code: 'attachment-not-read', params: { file: 'plan.docx', reason } });
  assert.deepEqual(['missing', 'unreadable', 'timeout', 'conversion', 'other'].map(unread), [
    'The model was not given the content of plan.docx: its stored copy is gone.',
    'The model was not given the content of plan.docx: no text could be read from it.',
    'The model was not given the content of plan.docx: reading it took too long.',
    'The model was not given the content of plan.docx: it could not be converted.',
    null,
  ]);
});

test('every media notice and refusal is worded in every language', () =>
  inEvery(
    LANGUAGES.filter((value) => value !== 'en'),
    (language) => {
      const texts = [
        ...CORE_CODES.map((code) => mediaRefusalText(code, 'core words')),
        ...['unsupported', 'limit'].map((reason) => sessionNoticeText(notSent({ ...MIXED, reason }))),
        ...['missing', 'unreadable', 'timeout', 'conversion'].map((reason) =>
          sessionNoticeText({ code: 'attachment-not-read', params: { file: 'plan.docx', reason } })
        ),
      ];
      assert.equal(CORE_CODES.length, 8);
      assert.equal(new Set(texts).size, texts.length, `${language}: each says its own reason`);
      for (const text of texts) {
        assert.ok(text && text !== 'core words', `${language}: ${text}`);
        assert.doesNotMatch(text, /\{\{|\bwas not given\b|\bnot sent to\b|\bThis model\b/, `${language}: ${text}`);
      }
    }
  ));

test('a file the core refused is worded in every language, by its reason', () => {
  const named = new Set(INTAKE.flatMap((source) => source.match(/media-(?:file|pdf)-[a-z]+/g)));
  assert.deepEqual([...named].sort(), FILE_CODES, 'the reasons the core gives');
  const english = FILE_CODES.map((code) => mediaRefusalText(code, 'core words'));
  assert.ok(!english.includes('core words'), english.join('\n'));
  return inEvery(
    LANGUAGES.filter((value) => value !== 'en'),
    (language) => {
      const texts = FILE_CODES.map((code) => mediaRefusalText(code, 'core words'));
      assert.equal(new Set([...texts, ...english]).size, 2 * FILE_CODES.length, `${language}: ${texts.join('\n')}`);
    }
  );
});

test('a refusal is worded by its code; a code this build does not know shows the words of the core', () => {
  assert.equal(mediaRefusalText('media-model', 'x'), "This model can't take the attached audio or video.");
  assert.equal(mediaRefusalText('media-codec', 'gpt-5 takes no HEVC.'), 'gpt-5 takes no HEVC.');
  assert.equal(mediaRefusalText('', 'x'), '');
  assert.equal(mediaRefusalText('rate_limited', 'x'), '');
  assert.equal(mediaRefusalText(undefined, 'x'), '');
});

function mountPoint(t) {
  const host = document.getElementById('root');
  const root = createRoot(host);
  t.after(() => act(async () => root.unmount()));
  return { host, render: (node) => act(async () => root.render(node)) };
}

test('a turn the core refused for its media is headed by the sentence, the words of the core behind details', async (t) => {
  const words = 'clip.mp4 was not sent to gpt-5: it is 30.0 MB, and gpt-5 takes at most 7.5 MB per video file.';
  const item = {
    kind: 'turndone',
    status: 'failed',
    detail: words,
    errorDetails: words,
    errorKind: { kind: 'invalid_request', code: 'media-too-large', status: 0, retryAfterMs: null, resetAt: null },
  };
  const row = { _tag: 'Error', item: { kind: 'turndone', status: 'failed' }, failures: [{ turnKey: 'turn-1', item }] };
  const { host, render } = mountPoint(t);
  await render(
    transcriptRowNode(row, {
      disclosureScope: 'sess-1',
      optimisticActivityStartedAt: 0,
      readOnly: false,
      retryDisabled: false,
      settledItems: [],
      latestCompletion: undefined,
      settledTurnKeys: [],
      snapshot: { sessionId: 'sess-1', items: [] },
      onRetryTurn() {},
      onOpenSettings() {},
    })
  );
  assert.equal(
    host.querySelector('.error-notice-copy').textContent,
    'An attached audio or video file is too large for this model.'
  );
  await act(async () => host.querySelector('[aria-expanded]').click());
  assert.ok(host.querySelector('.error-notice-details').textContent.includes(words));
});

test('a room shows what a member was not given, and why it could not reply, in the language of the app', async (t) => {
  const { host, render } = mountPoint(t);
  const line = async (room, text) => {
    const item = { kind: 'notice', id: room.kind, tone: 'info', text, room: { speaker: 'ann', name: 'Ann', ...room } };
    await render(React.createElement(TranscriptRow, { item, sessionId: 'sess-1' }));
    return host.querySelector('.agent-room-pass').textContent;
  };
  const params = { count: '1', model: 'gpt-5', scope: 'history', kinds: 'audio', reason: 'limit', audio: '1' };
  const notice = { kind: 'notice', code: 'provider-images-not-sent', params };
  assert.equal(
    await line(notice, 'Ann · 1 audio file(s) are not sent.'),
    'Ann · Files from earlier in this conversation are not sent to gpt-5 because the request would be too large: audio (1).'
  );
  assert.equal(await line({ ...notice, code: 'later-code' }, 'Ann · Told later.'), 'Ann · Told later.');
  const failed = { kind: 'pass', failed: true, reason: 'clip.mp4 was not sent to gpt-5: gpt-5 takes no video.' };
  assert.equal(
    await line({ ...failed, code: 'media-model' }, ''),
    "Ann · could not reply · This model can't take the attached audio or video."
  );
  assert.equal(await line({ ...failed, code: 'media-codec' }, ''), `Ann · could not reply · ${failed.reason}`);
  assert.equal(await line({ ...failed, reason: 'timed out' }, ''), 'Ann · could not reply · timed out');
});
