import assert from 'node:assert/strict';
import test from 'node:test';
import { act } from 'react';
import { composerLayouts, composerSnapshot } from './test-support/composer-layout.mjs';
import { mountConversation } from './test-support/conversation-mount.mjs';
import { installMicrophone } from './test-support/dictation-microphone.mjs';

const DRAFT = 'Check the release notes and';

/** The real pane's dock (composer region) and transcript's last row, idle, recording, transcribing and after a failed
 *  transcription, with `DRAFT` typed; each state is checked to be said once (a failure by its error notice), and the
 *  discard beside the mic to show only while a take runs and to end one, recording or transcribing, by pointer, Enter
 *  or Space, with nothing inserted. */
async function composerStates(t, mobile) {
  const pane = await mountConversation(t, {
    rows: true,
    mobile,
    capability: (request) => (request.capability === 'getVoiceStatus' ? { installed: true, enabled: true } : undefined),
  });
  let failTranscription = null;
  let transcriptions = 0;
  const invoke = pane.window.mixdogDesktop.invokeCapability;
  pane.window.mixdogDesktop.invokeCapability = (request, options) => {
    if (request.capability !== 'transcribeAudio') return invoke(request, options);
    transcriptions += 1;
    return new Promise((_, reject) => {
      failTranscription = () => reject(new Error('engine down'));
    });
  };
  await installMicrophone(t, pane.window);
  const { window, document, show, frame, type, click, toasts } = pane;
  const settle = async (done, what) => {
    for (let round = 0; round < 50 && !done(); round += 1) {
      await act(async () => {
        await new Promise((resolve) => setImmediate(resolve));
      });
      await frame();
    }
    assert.ok(done(), what);
  };
  const mic = () => document.querySelector('button.composer-mic');
  const discard = () =>
    [...document.querySelectorAll('form.composer button')].find(
      (button) => button.getAttribute('aria-label') === 'Discard recording'
    );
  /** What the send disc shows: the recording wave, or its own svg glyph. */
  const sendGlyph = () => {
    const disc = document.querySelector('form.composer .send-button');
    return disc.querySelector('.send-wave') ? 'wave' : disc.querySelector('svg') ? 'svg' : 'none';
  };
  const glyphs = {};
  const markup = (state) => {
    glyphs[state] = sendGlyph();
    return composerSnapshot(document);
  };
  const said = () => document.querySelector('.sr-only[role="status"]')?.textContent ?? '';
  await show({ shown: 'sess_mic', selected: 'sess_mic' });
  for (let frames = 0; frames < 5; frames += 1) await frame();
  await type(DRAFT);
  await settle(() => mic(), 'the mic is offered');
  const states = { idle: markup('idle') };
  assert.equal(discard(), undefined, 'no discard while idle');
  await click(mic());
  await settle(() => mic().classList.contains('is-recording'), 'the take records');
  assert.ok(discard(), 'the discard shows while recording');
  states.recording = markup('recording');
  assert.equal(said(), 'Recording…', 'recording is said');
  await click(mic());
  await settle(() => failTranscription && mic().disabled, 'the take transcribes');
  assert.ok(discard(), 'and while transcribing');
  states.transcribing = markup('transcribing');
  assert.equal(said(), 'Transcribing…', 'transcribing is said');
  await act(async () => {
    failTranscription();
    await new Promise((resolve) => setImmediate(resolve));
  });
  await settle(() => !mic().disabled, 'the take ends');
  assert.equal(mic().getAttribute('aria-description'), 'Transcription failed. Try again.', 'the mic says why');
  assert.equal(
    mic().getAttribute('aria-label'),
    'Voice transcription failed · Dictate with voice',
    'and that it failed'
  );
  // Said once, with its reason: by the error notice, not again from the status region.
  assert.equal(said(), 'Transcribing…', 'the status region adds nothing');
  assert.deepEqual(
    toasts.filter((toast) => toast.text.includes('Transcription failed. Try again.')).map((toast) => toast.tone),
    ['error']
  );
  assert.equal(discard(), undefined, 'and goes once the take ends');
  states.error = markup('error');
  // The send disc's arrow is a voice wave while the take records, and only then.
  assert.deepEqual(glyphs, { idle: 'svg', recording: 'wave', transcribing: 'svg', error: 'svg' });
  /** A key on the focused discard: the browser's own activation (a click) follows unless something cancelled it. */
  const keyOnDiscard = async (key) => {
    let activates = true;
    await act(async () => {
      discard().focus();
      for (const type of ['keydown', 'keyup']) {
        const event = new window.KeyboardEvent(type, { key, bubbles: true, cancelable: true });
        activates = discard().dispatchEvent(event) && activates;
      }
    });
    assert.equal(activates, true, `${key} on the focused discard is the discard's`);
    await click(discard());
  };
  await click(mic());
  await settle(() => mic().classList.contains('is-recording'), 'a second take records');
  await keyOnDiscard('Enter');
  await settle(() => !discard(), 'the discard ends the recording');
  assert.equal(transcriptions, 1, 'nothing of the discarded recording is transcribed');
  await click(mic());
  await settle(() => mic().classList.contains('is-recording'), 'a third take records');
  await click(mic());
  await settle(() => transcriptions === 2 && mic().disabled, 'it transcribes, and the answer never comes');
  await keyOnDiscard(' ');
  await settle(() => !discard() && !mic().disabled, 'the discard leaves the transcription');
  assert.equal(document.querySelector('form.composer textarea').value, DRAFT, 'nothing was inserted');
  return states;
}

for (const mobile of [false, true]) {
  test(`dictating shows on the mic alone: the ${mobile ? '390px phone' : 'desktop'} composer and its draft never move or hide`, async (t) => {
    const measured = await composerLayouts(t, await composerStates(t, mobile), { mobile, draft: DRAFT });
    // The app's sheets laid it out: a 28px desktop tool disc, a 44px phone touch target.
    assert.deepEqual(measured.idle.mic.slice(2), mobile ? [44, 44] : [28, 28]);
    const place = ({ lastRow, form, field, mic, send }) => ({ lastRow, form, field, mic, send });
    for (const [state, layout] of Object.entries(measured)) {
      assert.equal(layout.covered, 0, `${state}: nothing paints over the draft`);
      assert.deepEqual(layout.overlapping, [], `${state}: no element overlaps the draft`);
      assert.deepEqual(
        place(layout),
        place(measured.idle),
        `${state}: the transcript's last row, the composer, its draft, the mic and the send disc keep their idle place and size`
      );
    }
  });
}
