// What is still on its way into a conversation's message as the conversation moves between windows: files that load, a voice
// take, a question asked on the side.
import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import {
  answering,
  collected,
  modules,
  never,
  overBridge,
  reopened,
  until,
} from './test-support/conversation-handover.mjs';
import { mountConversation } from './test-support/conversation-mount.mjs';
import { installMicrophone } from './test-support/dictation-microphone.mjs';

/** Files of the desktop app; the reads go through Node (jsdom's Blob has no arrayBuffer). One in the returned set is no
 *  longer on the disk. */
function readableFiles(t, window) {
  Object.defineProperty(window.navigator, 'userAgent', { configurable: true, value: 'Electron' });
  t.after(() => delete window.navigator.userAgent);
  const previous = globalThis.FileReader;
  const gone = new Set();
  globalThis.FileReader = class {
    readAsDataURL(file) {
      void file.arrayBuffer().then((buffer) => {
        if (gone.has(file)) return this.onerror();
        this.result = `data:${file.type};base64,${Buffer.from(buffer).toString('base64')}`;
        return this.onload();
      });
    }
  };
  t.after(() => {
    globalThis.FileReader = previous;
  });
  return gone;
}
const pick = (pane, ...files) =>
  act(async () => {
    const input = pane.document.querySelector('form.composer input[type="file"]');
    Object.defineProperty(input, 'files', { configurable: true, value: files });
    input.dispatchEvent(new pane.window.Event('change', { bubbles: true }));
  });
const chips = (pane) => [...pane.document.querySelectorAll('.composer-attachments > *')];

test('a picture still loading finishes where the conversation arrives, however often it moves before', async (t) => {
  const pane = await mountConversation(t);
  readableFiles(t, pane.window);
  const resizing = [];
  const answers = {
    resizeImage: ({ args: [{ filename }] }) => {
      resizing.push(filename);
      return never();
    },
  };
  answering(pane, answers);
  const chat = { shown: 'sess_load', selected: 'sess_load' };
  await pane.show(chat);
  await pane.type('look at this');
  await pick(pane, new File(['picture bytes'], 'shot.png', { type: 'image/png' }));
  await until(() => resizing.length === 1);
  assert.equal(chips(pane).length, 0);
  await reopened(pane, chat, await collected('sess_load'));
  await until(() => resizing.length === 2);
  const second = await collected('sess_load');
  assert.equal(chips(pane).length, 0);

  answers.resizeImage = ({ args: [{ data }] }) => ({ data, mimeType: 'image/png' });
  await reopened(pane, chat, second);
  await until(() => chips(pane).length === 1);
  assert.equal(pane.input().value, 'look at this');
  let sent;
  pane.host.submit = async (content) => {
    sent = content;
    return true;
  };
  await pane.press();
  await until(() => sent);
  assert.equal(sent.find((part) => part.type === 'image').data, Buffer.from('picture bytes').toString('base64'));
});

test('a picture gone from the disk while it still loads leaves a chip that says so', async (t) => {
  const pane = await mountConversation(t);
  const gone = readableFiles(t, pane.window);
  let resizing = false;
  const answers = {
    resizeImage: () => {
      resizing = true;
      return never();
    },
  };
  answering(pane, answers);
  const chat = { shown: 'sess_gone_file', selected: 'sess_gone_file' };
  await pane.show(chat);
  const file = new File(['picture bytes'], 'gone.png', { type: 'image/png' });
  await pick(pane, file);
  await until(() => resizing);
  gone.add(file);
  await reopened(pane, chat, await collected('sess_gone_file'));
  assert.equal(chips(pane)[0].textContent.includes('Could not be read'), true);
});

test('a chip whose payload did not come along says so, and holds the message until it is removed', async (t) => {
  const pane = await mountConversation(t);
  const { carriedChip } = await import('./composer-handover.ts');
  const { setParkedPayloadStore } = await modules();
  const chat = { shown: 'sess_lost', selected: 'sess_lost' };
  await pane.show(chat);
  await pane.type('with a picture');
  const out = await collected('sess_lost');
  setParkedPayloadStore({ read: async () => Promise.reject(new Error('gone')) });
  t.after(() => setParkedPayloadStore(null));
  const parked = { id: 'x/1', length: 4, preview: { meta: '', chars: 0 } };
  const chip = { id: 1, name: 'gone.png', mimeType: 'image/png', kind: 'image', data: '', token: '', parked };
  out.message.attachments = [overBridge(await carriedChip(chip))];
  await reopened(pane, chat, out);
  assert.equal(chips(pane)[0].textContent.includes('Could not be read'), true);
  await until(() => pane.toasts.some(({ text }) => String(text).includes('gone.png')));
  await pane.press();
  assert.equal(pane.submits.length, 0);
  assert.equal(pane.input().value, 'with a picture');
});

const speaking = async (t, answers) => {
  const pane = await mountConversation(t);
  await installMicrophone(t, pane.window);
  answering(pane, { getVoiceStatus: () => ({ installed: true, enabled: true }), ...answers });
  const mic = (state) => pane.document.querySelector(`button.composer-mic${state ? `.is-${state}` : ''}`);
  const record = async () => {
    await until(() => mic());
    await pane.click(mic());
    await until(() => mic('recording'));
  };
  return { pane, mic, record };
};

test('a take that records as the conversation leaves lands in the draft where it arrives, unsent', async (t) => {
  const heard = [];
  const answers = {
    transcribeAudio: ({ args: [{ data }] }) => {
      heard.push(Buffer.from(data, 'base64').toString());
      return 'the words spoken';
    },
  };
  const { pane, mic, record } = await speaking(t, answers);
  const chat = { shown: 'sess_voice', selected: 'sess_voice' };
  await pane.show(chat);
  await pane.type('Typed first.');
  await record();
  const out = await collected('sess_voice');
  assert.equal(mic('recording'), null);
  assert.deepEqual(heard, []);
  await reopened(pane, chat, out);
  await until(() => pane.input().value === 'Typed first. the words spoken');
  assert.deepEqual(heard, ['speech']);
  assert.equal(pane.submits.length, 0);
});

test('a take being transcribed moves on with its audio, and lands once; a drag let go of leaves it here', async (t) => {
  const answers = { transcribeAudio: never };
  const { pane, mic, record } = await speaking(t, answers);
  // The one the harness made reads the answers at each call.
  const chat = { shown: 'sess_trans', selected: 'sess_trans' };
  await pane.show(chat);
  await record();
  let first;
  const asked = pane.window.mixdogDesktop.invokeCapability;
  const answer = Promise.withResolvers();
  pane.window.mixdogDesktop.invokeCapability = (request, options) => {
    if (request.capability !== 'transcribeAudio') return asked(request, options);
    first ??= answer.promise;
    return first === answer.promise ? first : asked(request, options);
  };
  await pane.click(mic());
  await until(() => mic('transcribing'));
  const out = await collected('sess_trans');
  assert.equal(out.spoken.length, 1);
  first = 'left';
  pane.window.mixdogDesktop.invokeCapability = async (request, options) =>
    request.capability === 'transcribeAudio' ? { value: 'heard here' } : asked(request, options);
  const { restoreConversation } = await modules();
  await act(async () => restoreConversation('sess_trans', out));
  await until(() => pane.input().value === 'heard here');
  await act(async () => answer.resolve({ value: 'heard too late' }));
  assert.equal(pane.input().value, 'heard here');
});

test('the side question goes along: answered with the follow-up begun, or asked again', async (t) => {
  const pane = await mountConversation(t);
  const { requestSideChat } = await modules();
  const asked = [];
  const answers = {
    askSide: ({ args: [question] }) => {
      asked.push(question);
      return { text: 'because of the cache' };
    },
  };
  answering(pane, answers);
  const chat = { shown: 'sess_side', selected: 'sess_side' };
  await pane.show(chat);
  await act(async () => requestSideChat({ sessionId: 'sess_side', question: 'why slow?', quote: '' }));
  await until(() => pane.document.body.textContent.includes('because of the cache'));
  const field = () => pane.document.querySelector('.btw-reply input, .btw-reply textarea');
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field()), 'value').set.call(field(), 'and then');
    field().dispatchEvent(new pane.window.Event('input', { bubbles: true }));
  });
  await reopened(pane, chat, await collected('sess_side'));
  assert.equal(pane.document.body.textContent.includes('why slow?'), true);
  assert.equal(pane.document.body.textContent.includes('because of the cache'), true);
  assert.equal(field().value, 'and then');
  assert.equal(asked.length, 1);

  answers.askSide = never;
  await act(async () => requestSideChat({ sessionId: 'sess_side', question: 'still slow?', quote: '' }));
  const out = await collected('sess_side');
  assert.equal(pane.ran('cancelSide', 'sess_side').length, 1);
  answers.askSide = ({ args: [question] }) => ({ text: `answer to ${question}` });
  await reopened(pane, chat, out);
  await until(() => pane.document.body.textContent.includes('answer to still slow?'));
});

test('a chip goes as data alone, and what it waited for starts again', async (t) => {
  const pane = await mountConversation(t);
  readableFiles(t, pane.window);
  const { arrivedChip, carriedChip } = await import('./composer-handover.ts');
  const { pendingOriginalOf } = await import('./composer-attachments.ts');
  const { setParkedPayloadStore } = await modules();
  const chip = { id: 1, name: 'a.png', mimeType: 'image/png', kind: 'image', data: '', token: '' };
  setParkedPayloadStore({ read: async (id) => (id === 'kept' ? 'AAAA' : Promise.reject(new Error('gone'))) });
  t.after(() => setParkedPayloadStore(null));
  const parked = (id) => ({ ...chip, parked: { id, length: 4, preview: { meta: '', chars: 0 } } });
  assert.deepEqual(await carriedChip(parked('kept')), { ...chip, data: 'AAAA' });
  const lost = await carriedChip(parked('lost'));
  assert.deepEqual([lost.data, lost.parked.lost], ['', true]);

  const answers = { stageAttachmentOriginal: never };
  answering(pane, answers);
  const file = new File(['the original'], 'a.png', { type: 'image/png' });
  const carried = overBridge(await carriedChip({ ...chip, data: 'small', pendingOriginal: pendingOriginalOf(file) }));
  let staged;
  const originalRef = 'a'.repeat(64);
  answers.stageAttachmentOriginal = ({ args: [{ data }] }) => {
    staged = Buffer.from(data, 'base64').toString();
    return { originalRef };
  };
  await arrivedChip(carried).pendingOriginal;
  assert.equal(staged, 'the original');
});
