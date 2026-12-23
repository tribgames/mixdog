import assert from 'node:assert/strict';
import test from 'node:test';
import { JSDOM } from 'jsdom';
import React, { act } from 'react';
import { createRoot } from 'react-dom/client';
import { _setDictationClockForTest, useComposerDictation } from './use-composer-dictation.ts';
import { SurfaceActiveContext } from './surface-activity.ts';
import { stashedComposerDraft } from './composer-draft.ts';
import { remoteCallTimeoutError } from './remote-call-deadline.ts';
import { remoteConnectionInterruptedError } from './remote-connection-state.ts';
import { watchLocalCoreLink } from './local-core-link.ts';
import { hasUnsentInput } from './unsent-input.ts';
import { provideConnectionHold } from './connection-hold.ts';
import { waitFor } from './test-support/wait-for.mjs';

const tick = (ms = 0) => new Promise((resolve) => setTimeout(resolve, ms));

function fakeTrack(muted) {
  const listeners = new Set();
  return {
    muted,
    stopped: 0,
    stop() {
      this.stopped += 1;
    },
    addEventListener(type, listener) {
      if (type === 'unmute') listeners.add(listener);
    },
    removeEventListener(type, listener) {
      if (type === 'unmute') listeners.delete(listener);
    },
    unmute() {
      this.muted = false;
      for (const listener of [...listeners]) listener();
    },
  };
}

// The Android app's bridge (MixdogNativeHost.java): `startDictation` answers
// `starts`; what is said once it started is captured and comes back from
// `stopDictation`, and each captured block fires a level event.
function fakeNativeHost(window, starts) {
  const host = {
    onmessage: null,
    requests: [],
    take: undefined,
    captured: [],
    // `null`: the phone failed to encode the take.
    encodes: true,
    // Set: the encoded take is answered only by `releaseStop()`.
    holdStop: false,
    releaseStop: null,
    postMessage(message) {
      const { id, method, args } = JSON.parse(message);
      host.requests.push(method);
      let result = true;
      const answer = () => setTimeout(() => host.onmessage({ data: JSON.stringify({ id, result }) }));
      if (method === 'startDictation') {
        result = starts;
        // One microphone: a new take drops the audio of one still running.
        if (starts) {
          host.take = args.take;
          host.captured = [];
        }
      } else if (args.take !== host.take) {
        result = method === 'stopDictation' ? null : false;
      } else if (method === 'stopDictation') {
        result = host.encodes
          ? { data: Buffer.from(host.captured.join(' ')).toString('base64'), mimeType: 'audio/wav' }
          : null;
        host.take = undefined;
        if (host.holdStop) {
          host.releaseStop = answer;
          return;
        }
      } else host.take = undefined;
      answer();
    },
    speak(words) {
      if (host.take === undefined) return;
      host.captured.push(words);
      host.emit(host.take, { type: 'level', level: 0.1 });
    },
    emit(take, detail) {
      window.dispatchEvent(new window.CustomEvent('mixdognativedictation', { detail: { take, ...detail } }));
    },
  };
  return host;
}

async function withDictation(
  { muted = false, nativeStarts, sessionId, projectScope, firstProbeFails = false } = {},
  run
) {
  const dom = new JSDOM("<div id='root'></div><button>Send</button><textarea></textarea>", {
    url: 'https://voice.example',
  });
  if (nativeStarts !== undefined) dom.window.MixdogNativeHost = fakeNativeHost(dom.window, nativeStarts);
  const originals = new Map();
  const expose = (key, value) => {
    originals.set(key, Object.getOwnPropertyDescriptor(globalThis, key));
    Object.defineProperty(globalThis, key, { configurable: true, writable: true, value });
  };
  const track = fakeTrack(muted);
  let resolveTranscript;
  const ctx = {
    dom,
    hook: null,
    draft: '',
    submissions: 0,
    probes: 0,
    micRequests: 0,
    recorders: [],
    calls: [],
    notices: [],
    noticeTones: [],
    onNotice: null,
    transcriptValue: 'first words',
    transcriptError: null,
    uploaded: undefined,
    uploadedSessionId: undefined,
    uploadedSignal: undefined,
    failProbe: firstProbeFails,
    answerProbes: false,
    voiceStatus: { installed: true, enabled: true },
    emitChunks: true,
    failStart: false,
    micConstraints: undefined,
    recorderOptions: undefined,
    // Each clock read moves a second on: a take lasts long enough to transcribe unless a test shortens the step.
    clock: 0,
    clockStep: 1_000,
    waitForNotice() {
      return new Promise((resolve) => {
        this.onNotice = resolve;
      });
    },
    transcriptGate: Promise.resolve(),
    holdTranscript() {
      this.transcriptGate = new Promise((resolve) => {
        this.releaseTranscript = resolve;
      });
      // Resolved when the held transcription is asked of the daemon.
      this.transcriptAsked = new Promise((resolve) => {
        this.askedTranscript = resolve;
      });
    },
    track,
    stream: { getTracks: () => [track], getAudioTracks: () => [track] },
    resolveMic: null,
    transcriptReady: new Promise((resolve) => {
      resolveTranscript = resolve;
    }),
    get recorder() {
      return this.recorders.at(-1);
    },
    called(capability) {
      return this.calls.filter((name) => name === capability).length;
    },
    // Starting the toggle and resolving the mic are separate steps, so the
    // state between them (preparing) is observable.
    async openMic() {
      let starting;
      await act(async () => {
        starting = this.hook.toggleDictation();
      });
      await act(async () => {
        this.resolveMic(this.stream);
        await starting;
      });
    },
    async fireStart() {
      await act(async () => {
        this.recorder.onstart();
        await tick();
      });
    },
  };
  class Recorder {
    static isTypeSupported() {
      return true;
    }
    mimeType = 'audio/webm;codecs=opus';
    state = 'inactive';
    constructor(_stream, options) {
      ctx.recorderOptions = options;
      ctx.recorders.push(this);
    }
    start() {
      if (ctx.failStart) throw new DOMException('The stream cannot be recorded.', 'NotSupportedError');
      this.state = 'recording';
      if (ctx.emitChunks) this.ondataavailable({ data: new dom.window.Blob(['first words']) });
    }
    stop() {
      if (this.state === 'inactive') throw new Error('The recorder already stopped.');
      this.state = 'inactive';
      this.onstop();
    }
  }
  expose('window', dom.window);
  expose('document', dom.window.document);
  for (const key of ['HTMLElement', 'HTMLInputElement', 'HTMLTextAreaElement']) expose(key, dom.window[key]);
  expose('navigator', {
    mediaDevices: {
      getUserMedia: (constraints) => {
        ctx.micConstraints = constraints;
        ctx.micRequests += 1;
        return new Promise((resolve) => {
          ctx.resolveMic = resolve;
        });
      },
      enumerateDevices: () => {
        throw new Error('Device enumeration must not delay capture');
      },
    },
  });
  expose('MediaRecorder', Recorder);
  expose('Blob', dom.window.Blob);
  expose('FileReader', dom.window.FileReader);
  expose('IS_REACT_ACT_ENVIRONMENT', true);
  dom.window.mixdogDesktop = {
    invokeCapability: async ({ capability, args, sessionId: reqSessionId }, options) => {
      ctx.calls.push(capability);
      if (capability === 'getVoiceStatus') {
        ctx.probes += 1;
        if (ctx.failProbe) throw new Error('status read failed');
        if (ctx.probes > 1 && !ctx.answerProbes) return new Promise(() => {});
        return { value: ctx.voiceStatus };
      }
      if (capability === 'prepareTranscription') {
        assert.deepEqual(args, []);
        // A daemon without the capability: warming must fail silently.
        throw new Error('Unknown capability: prepareTranscription');
      }
      assert.equal(capability, 'transcribeAudio');
      ctx.uploaded = args[0];
      ctx.uploadedSessionId = reqSessionId;
      ctx.uploadedSignal = options?.signal;
      ctx.askedTranscript?.();
      await ctx.transcriptGate;
      if (ctx.transcriptError) throw ctx.transcriptError;
      if (ctx.failTranscript) throw new Error('transcription failed');
      return { value: ctx.transcriptValue };
    },
  };
  // A desktop window: its composer follows the window's own core link.
  dom.window.mixdogCorePort = {};
  // The conversation's place: shown or not (SurfaceActiveContext, set by the
  // pane workspace), and the focused pane's or not (keysActive).
  ctx.surfaceActive = true;
  ctx.keysActive = true;
  function Harness() {
    ctx.hook = useComposerDictation({
      keysActive: ctx.keysActive,
      identityScope: 'session-a',
      sessionId,
      projectScope,
      transitioningRef: { current: false },
      textarea: { current: dom.window.document.querySelector('textarea') },
      setDraft: (update) => {
        ctx.draft = update(ctx.draft);
        resolveTranscript();
      },
      showNotice: (message, tone) => {
        ctx.notices.push(message);
        ctx.noticeTones.push(tone);
        const wake = ctx.onNotice;
        ctx.onNotice = null;
        wake?.({ message, tone });
      },
      requestVoiceInstall: () => assert.fail('Already installed'),
      onTranscriptSubmit: (text, take) => {
        ctx.submissions += 1;
        ctx.submitted = text;
        if (ctx.holdSend) ctx.settleSend = take.settle;
        else take.settle(true);
        resolveTranscript();
      },
    });
    return null;
  }
  const root = createRoot(dom.window.document.getElementById('root'));
  const tree = () =>
    React.createElement(SurfaceActiveContext.Provider, { value: ctx.surfaceActive }, React.createElement(Harness));
  ctx.place = async (patch) => {
    Object.assign(ctx, patch);
    await act(async () => {
      root.render(tree());
      await tick();
    });
  };
  // Enter as the user presses it in another composer: did a listener take it?
  ctx.pressKey = async (key) => {
    const event = new dom.window.KeyboardEvent('keydown', { key, cancelable: true, bubbles: true });
    await act(async () => {
      dom.window.dispatchEvent(event);
      await tick();
    });
    return event.defaultPrevented;
  };
  _setDictationClockForTest(() => (ctx.clock += ctx.clockStep));
  try {
    await act(async () => {
      root.render(tree());
    });
    assert.equal(ctx.hook.dictationAvailable, !firstProbeFails);
    await run(ctx);
  } finally {
    // A closed composer's take finishes out of sight; one left running here would outlive this test's DOM.
    await act(async () => {
      ctx.hook.cancelDictation();
      root.unmount();
    });
    dom.window.close();
    _setDictationClockForTest();
    for (const [key, descriptor] of originals) {
      if (descriptor) Object.defineProperty(globalThis, key, descriptor);
      else delete globalThis[key];
    }
  }
}

for (const submitOnStop of [false, true]) {
  test(`dictation opens the mic immediately, records once capture starts, and ${submitOnStop ? 'sends without moving focus' : 'focuses the transcript for editing'}`, async () => {
    await withDictation({}, async (ctx) => {
      let starting;
      await act(async () => {
        starting = ctx.hook.toggleDictation();
        assert.equal(ctx.micRequests, 1, 'mic request happens before yielding to any server response');
        await ctx.hook.toggleDictation();
        assert.equal(ctx.micRequests, 1, 'double clicks do not open a second mic');
      });
      assert.equal(ctx.hook.dictationState, 'preparing', 'the tap shows preparing while the mic opens');
      await act(async () => {
        ctx.resolveMic(ctx.stream);
        await starting;
      });
      assert.equal(ctx.recorder.state, 'recording');
      assert.equal(ctx.hook.dictationState, 'preparing', 'not recording until the recorder reports start');
      assert.equal(ctx.called('prepareTranscription'), 0);
      await ctx.fireStart();
      assert.equal(ctx.hook.dictationState, 'recording');
      assert.equal(ctx.called('prepareTranscription'), 1, 'the server warms while the user speaks');
      assert.equal(ctx.probes, 1);
      const sendButton = ctx.dom.window.document.querySelector('button');
      sendButton.focus();
      await act(async () => {
        if (submitOnStop) ctx.hook.stopDictationAndSend();
        else await ctx.hook.toggleDictation();
        await ctx.transcriptReady;
        // Flush the deferred focus callback after the transcript has landed.
        await new Promise((resolve) => ctx.dom.window.setTimeout(resolve, 0));
      });
      assert.equal(Buffer.from(ctx.uploaded.data, 'base64').toString(), 'first words');
      // A sent take's words go to the send, never through the draft.
      assert.equal(ctx.draft, submitOnStop ? '' : 'first words');
      assert.equal(ctx.submitted, submitOnStop ? 'first words' : undefined);
      assert.equal(ctx.hook.dictationState, 'idle');
      assert.equal(ctx.track.stopped, 1);
      assert.equal(ctx.submissions, submitOnStop ? 1 : 0);
      assert.equal(
        ctx.dom.window.document.activeElement,
        submitOnStop ? sendButton : ctx.dom.window.document.querySelector('textarea')
      );
      assert.deepEqual(ctx.notices, [], 'a failed warm-up is never surfaced');
    });
  });
}

test('a take holds a reload from the tap until its words have landed', async () => {
  await withDictation({}, async (ctx) => {
    assert.equal(hasUnsentInput(), false);
    let starting;
    await act(async () => {
      starting = ctx.hook.toggleDictation();
    });
    assert.equal(ctx.hook.dictationState, 'preparing');
    assert.equal(hasUnsentInput(), true, 'the mic is opening');
    await act(async () => {
      ctx.resolveMic(ctx.stream);
      await starting;
    });
    await ctx.fireStart();
    assert.equal(ctx.hook.dictationState, 'recording');
    assert.equal(hasUnsentInput(), true);
    ctx.holdTranscript();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await ctx.transcriptAsked;
    });
    assert.equal(ctx.hook.dictationState, 'transcribing');
    assert.equal(hasUnsentInput(), true);
    await act(async () => {
      ctx.releaseTranscript();
      await ctx.transcriptReady;
      await tick();
    });
    assert.equal(ctx.draft, 'first words');
    assert.equal(hasUnsentInput(), false, 'the words are the draft’s now');
  });
});

test('a discarded take holds no reload', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    assert.equal(hasUnsentInput(), true);
    await act(async () => {
      ctx.hook.cancelDictation();
      await tick();
    });
    assert.equal(hasUnsentInput(), false);
  });
});

test('a take whose words wait to be sent holds a reload until they are', async () => {
  await withDictation({}, async (ctx) => {
    ctx.holdSend = true;
    await ctx.openMic();
    await ctx.fireStart();
    await act(async () => {
      ctx.hook.stopDictationAndSend();
      await ctx.transcriptReady;
      await tick();
    });
    assert.equal(ctx.submitted, 'first words');
    assert.equal(hasUnsentInput(), true);
    await act(async () => ctx.settleSend(true));
    assert.equal(hasUnsentInput(), false);
  });
});

// The local model heard 24 kbps Opus through the browser's noise suppressor.
test('the browser mic records unsuppressed speech at a transparent bitrate', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    const audio = ctx.micConstraints.audio;
    assert.equal(audio.noiseSuppression, false, 'noise is left to the model');
    assert.equal(audio.echoCancellation, true);
    assert.equal(audio.autoGainControl, true);
    assert.deepEqual(audio.channelCount, { ideal: 1 });
    assert.equal(ctx.recorderOptions.audioBitsPerSecond, 96_000);
  });
});

for (const native of [false, true]) {
  test(`a ${native ? 'phone' : 'browser'} take shorter than half a second is never sent`, async () => {
    await withDictation(native ? { nativeStarts: true } : {}, async (ctx) => {
      ctx.clockStep = 100;
      if (native) {
        const host = ctx.dom.window.MixdogNativeHost;
        await act(async () => {
          await ctx.hook.toggleDictation();
          await tick();
        });
        await act(async () => {
          host.speak('uh');
          await tick();
        });
      } else {
        await ctx.openMic();
        await ctx.fireStart();
      }
      assert.equal(ctx.hook.dictationState, 'recording');
      const notice = ctx.waitForNotice();
      await act(async () => {
        await ctx.hook.toggleDictation();
        await notice;
      });
      assert.equal(ctx.called('transcribeAudio'), 0);
      assert.equal(ctx.hook.dictationState, 'idle');
      assert.equal(ctx.draft, '');
      assert.deepEqual(ctx.notices, ['No speech was detected.']);
      assert.deepEqual(ctx.noticeTones, ['info']);
    });
  });
}

// On the phone the WebView's getUserMedia took seconds to open the mic, and the
// words said from the tap until then never reached the transcription.
test('in the Android app, what is said from the tap reaches the transcription', async () => {
  await withDictation({ nativeStarts: true }, async (ctx) => {
    const native = ctx.dom.window.MixdogNativeHost;
    let starting;
    await act(async () => {
      starting = ctx.hook.toggleDictation();
      assert.deepEqual(native.requests, ['startDictation'], 'capture is asked for at the tap');
      await starting;
      await tick();
    });
    assert.equal(ctx.hook.dictationState, 'preparing', 'nothing is captured yet');
    await act(async () => {
      native.speak('opening');
      await tick();
    });
    assert.equal(ctx.hook.dictationState, 'recording', 'listening once audio flows');
    native.speak('words');
    await act(async () => {
      await ctx.hook.toggleDictation();
      await ctx.transcriptReady;
    });
    assert.equal(ctx.micRequests, 0, 'the browser mic is never opened');
    assert.equal(Buffer.from(ctx.uploaded.data, 'base64').toString(), 'opening words');
    assert.equal(ctx.uploaded.mimeType, 'audio/wav');
    assert.equal(ctx.draft, 'first words');
    assert.equal(ctx.hook.dictationState, 'idle');
  });
});

async function recordNatively(ctx) {
  const native = ctx.dom.window.MixdogNativeHost;
  await act(async () => {
    await ctx.hook.toggleDictation();
    await tick();
  });
  await act(async () => {
    native.speak('opening words');
    await tick();
  });
  assert.equal(ctx.hook.dictationState, 'recording');
  return native;
}

test("an Android take's level moves the send disc's wave, and the disc's arrow is back once the take stops", async () => {
  await withDictation({ nativeStarts: true }, async (ctx) => {
    const { SendButton } = await import('./composer-surfaces.tsx');
    const { window } = ctx.dom;
    const frames = [];
    window.requestAnimationFrame = (callback) => frames.push(callback);
    window.cancelAnimationFrame = () => {};
    const frame = () =>
      act(async () => {
        for (const callback of frames.splice(0)) callback(0);
      });
    const host = window.document.createElement('div');
    window.document.body.append(host);
    const disc = createRoot(host);
    const render = () =>
      act(async () =>
        disc.render(
          React.createElement(SendButton, {
            stopOnly: false,
            voiceSend: ctx.hook.dictationState === 'recording',
            submitting: false,
            transitioning: false,
            hasConversation: true,
            dictationState: ctx.hook.dictationState,
            sendable: true,
            onStop() {},
            onStopDictationAndSend() {},
            levelRef: ctx.hook.dictationLevelRef,
          })
        )
      );
    const level = () => Number(host.querySelector('.send-wave').style.getPropertyValue('--mx-dictation-level'));
    try {
      const native = await recordNatively(ctx);
      await render();
      assert.equal(host.querySelectorAll('.send-wave > span').length, 5, 'the arrow is a wave of bars');
      assert.equal(host.querySelector('svg'), null);
      await frame();
      const first = level();
      assert.ok(first > 0, 'the first captured block lifts the bars');
      for (let block = 0; block < 3; block += 1) {
        await act(async () => {
          native.speak('more');
          await tick();
        });
      }
      await frame();
      assert.ok(level() > first, `speaking on lifts them further (${first} → ${level()})`);
      await act(async () => {
        await ctx.hook.toggleDictation();
        await tick();
      });
      await render();
      assert.equal(host.querySelector('.send-wave'), null, 'no wave once the take stops recording');
      assert.ok(host.querySelector('svg'), 'the arrow is back');
    } finally {
      await act(async () => disc.unmount());
    }
  });
});

test('stopping an Android take leaves recording at once while the phone encodes', async () => {
  await withDictation({ nativeStarts: true }, async (ctx) => {
    const native = await recordNatively(ctx);
    native.holdStop = true;
    await act(async () => {
      await ctx.hook.toggleDictation();
      await tick();
    });
    assert.ok(native.releaseStop, 'the encoded audio has not come back yet');
    assert.equal(ctx.hook.dictationState, 'transcribing');
    await act(async () => {
      native.releaseStop();
      await ctx.transcriptReady;
    });
    assert.equal(Buffer.from(ctx.uploaded.data, 'base64').toString(), 'opening words');
    assert.equal(ctx.hook.dictationState, 'idle');
  });
});

test('a discarded Android take releases the mic with nothing encoded or sent', async () => {
  for (const discard of ['overlay', 'voice off']) {
    await withDictation({ nativeStarts: true }, async (ctx) => {
      const native = await recordNatively(ctx);
      await act(async () => {
        if (discard === 'overlay') ctx.hook.cancelDictation();
        else {
          ctx.dom.window.dispatchEvent(
            new ctx.dom.window.CustomEvent('mixdog:voice-runtime-changed', {
              detail: { installed: true, enabled: false },
            })
          );
        }
        await tick();
      });
      assert.deepEqual(native.requests, ['startDictation', 'cancelDictation'], discard);
      assert.equal(native.take, undefined, 'the mic is released');
      assert.equal(ctx.hook.dictationState, 'idle');
      assert.equal(ctx.called('transcribeAudio'), 0);
    });
  }
});

test('an Android take the phone fails to encode is said, not dropped silently', async () => {
  await withDictation({ nativeStarts: true }, async (ctx) => {
    const native = await recordNatively(ctx);
    native.encodes = false;
    await act(async () => {
      await ctx.hook.toggleDictation();
      await tick();
      await tick();
    });
    assert.deepEqual(ctx.notices, ['Recorded audio could not be read.']);
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.equal(ctx.called('transcribeAudio'), 0);
  });
});

test('an Android app that cannot record natively falls back to the browser mic', async () => {
  await withDictation({ nativeStarts: null }, async (ctx) => {
    let starting;
    await act(async () => {
      starting = ctx.hook.toggleDictation();
      await tick();
    });
    assert.equal(ctx.micRequests, 1);
    await act(async () => {
      ctx.resolveMic(ctx.stream);
      await starting;
    });
    await ctx.fireStart();
    assert.equal(ctx.hook.dictationState, 'recording');
    await act(async () => {
      await ctx.hook.toggleDictation();
      await ctx.transcriptReady;
    });
    assert.equal(Buffer.from(ctx.uploaded.data, 'base64').toString(), 'first words');
  });
});

test('cancelling while the Android app starts capturing releases its mic', async () => {
  await withDictation({ nativeStarts: true }, async (ctx) => {
    const native = ctx.dom.window.MixdogNativeHost;
    let starting;
    await act(async () => {
      starting = ctx.hook.toggleDictation();
      ctx.hook.cancelDictation();
      await starting;
      await tick();
    });
    assert.deepEqual(native.requests, ['startDictation', 'cancelDictation']);
    assert.equal(native.take, undefined);
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.equal(ctx.micRequests, 0);
  });
});

// The phone ends a take on its own when a call or another app takes the audio, or the app leaves the screen.
test('an Android take the phone ends keeps what was said, over a connection held until its words land', async () => {
  const held = [];
  provideConnectionHold((over) => held.push(over));
  try {
    await withDictation({ nativeStarts: true }, async (ctx) => {
      const native = await recordNatively(ctx);
      assert.equal(held.length, 1, 'held before the phone can say it left the screen');
      ctx.holdTranscript();
      await act(async () => {
        native.emit(native.take, { type: 'ended' });
        await ctx.transcriptAsked;
      });
      assert.equal(ctx.hook.dictationState, 'transcribing');
      assert.equal(held[0].aborted, false, 'the words are still on their way');
      await act(async () => {
        ctx.releaseTranscript();
        await ctx.transcriptReady;
        await tick();
      });
      assert.equal(Buffer.from(ctx.uploaded.data, 'base64').toString(), 'opening words');
      assert.equal(ctx.draft, 'first words');
      assert.equal(held[0].aborted, true);
      assert.equal(held.length, 1);
    });
  } finally {
    provideConnectionHold(undefined);
  }
});

test('an Android take the phone ends before the page has it leaves the composer idle, its mic released', async () => {
  await withDictation({ nativeStarts: true }, async (ctx) => {
    const native = ctx.dom.window.MixdogNativeHost;
    await act(async () => {
      const starting = ctx.hook.toggleDictation();
      native.emit(native.take, { type: 'ended' });
      await starting;
      await tick();
    });
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.deepEqual(native.requests, ['startDictation', 'stopDictation']);
    assert.equal(ctx.called('transcribeAudio'), 0);
    assert.equal(hasUnsentInput(), false);
  });
});

/** The mic disc over the composer's own handlers, as the footer mounts it, and the press timers it leaves running. */
async function withMicDisc(ctx, run) {
  const { DictationButton } = await import('./composer-surfaces.tsx');
  const { window } = ctx.dom;
  const timers = new Map();
  const { setTimeout: set, clearTimeout: clear } = window;
  let nextTimer = 1;
  window.setTimeout = (callback) => {
    timers.set(nextTimer, callback);
    return nextTimer++;
  };
  window.clearTimeout = (id) => timers.delete(id);
  const host = window.document.body.appendChild(window.document.createElement('div'));
  const root = createRoot(host);
  await act(async () =>
    root.render(
      React.createElement(DictationButton, {
        state: ctx.hook.dictationState,
        error: '',
        disabled: false,
        onToggle: () => void ctx.hook.toggleDictation(),
        onTouchDown: () => ctx.hook.touchDictation(),
        onTouchCancel: () => ctx.hook.releaseTouch(),
      })
    )
  );
  const send = (type, init = {}) =>
    act(async () => {
      const Kind = type === 'click' ? window.MouseEvent : window.PointerEvent;
      host.querySelector('button').dispatchEvent(new Kind(type, { bubbles: true, isPrimary: true, ...init }));
      await tick();
      await tick();
    });
  try {
    await run({ send, timers });
  } finally {
    window.setTimeout = set;
    window.clearTimeout = clear;
    await act(async () => root.unmount());
  }
}

// Defect caught: the mic opened only at the click, a finger's whole time on the glass after the user began.
test('in the Android app the mic opens as the finger lands, and the tap goes on with that take', async () => {
  await withDictation({ nativeStarts: true }, async (ctx) => {
    const native = ctx.dom.window.MixdogNativeHost;
    await withMicDisc(ctx, async ({ send, timers }) => {
      await send('pointerdown', { pointerType: 'touch' });
      assert.deepEqual(native.requests, ['startDictation']);
      assert.equal(ctx.hook.dictationState, 'idle', 'nothing shows until the touch is a tap');
      native.speak('opening');
      await send('click');
      assert.deepEqual(native.requests, ['startDictation'], 'one take');
      assert.equal(ctx.hook.dictationState, 'recording');
      assert.equal(timers.size, 1, 'only the take’s own limit still runs');
      native.speak('words');
    });
    await act(async () => {
      await ctx.hook.toggleDictation();
      await ctx.transcriptReady;
    });
    assert.equal(Buffer.from(ctx.uploaded.data, 'base64').toString(), 'opening words');
  });
});

test('a touch on the mic that becomes no tap gives the mic back', async () => {
  for (const end of ['taken over by a scroll', 'held or slid off']) {
    await withDictation({ nativeStarts: true }, async (ctx) => {
      const native = ctx.dom.window.MixdogNativeHost;
      await withMicDisc(ctx, async ({ send, timers }) => {
        await send('pointerdown', { pointerType: 'touch' });
        if (end === 'held or slid off') {
          await act(async () => {
            for (const run of [...timers.values()]) run();
            await tick();
          });
        } else await send('pointercancel', { pointerType: 'touch' });
        assert.deepEqual(native.requests, ['startDictation', 'cancelDictation'], end);
        assert.equal(native.take, undefined);
        assert.equal(ctx.hook.dictationState, 'idle');
        // A click that comes all the same starts a take of its own.
        await send('click');
        assert.deepEqual(native.requests, ['startDictation', 'cancelDictation', 'startDictation'], end);
      });
    });
  }
});

test('only a finger in the Android app opens the mic ahead of the click, and none asks for permission', async () => {
  await withDictation({ nativeStarts: true }, async (ctx) => {
    const native = ctx.dom.window.MixdogNativeHost;
    await withMicDisc(ctx, async ({ send }) => {
      for (const pointerType of ['mouse', 'pen', '']) await send('pointerdown', { pointerType });
      assert.deepEqual(native.requests, []);
      await send('click');
      assert.deepEqual(native.requests, ['startDictation'], 'the click alone starts it');
      await send('pointerdown', { pointerType: 'touch' });
      assert.deepEqual(native.requests, ['startDictation'], 'a take that runs is not replaced');
    });
  });
  await withDictation({}, async (ctx) => {
    await withMicDisc(ctx, async ({ send }) => {
      await send('pointerdown', { pointerType: 'touch' });
      assert.equal(ctx.micRequests, 0, 'the browser mic waits for the click');
    });
  });
  // No permission yet: the phone refuses, and the browser's prompt still comes from the tap alone.
  await withDictation({ nativeStarts: false }, async (ctx) => {
    await withMicDisc(ctx, async ({ send }) => {
      await send('pointerdown', { pointerType: 'touch' });
      assert.equal(ctx.micRequests, 0);
      await send('click');
      assert.equal(ctx.micRequests, 1);
      await act(async () => {
        ctx.resolveMic(ctx.stream);
        await tick();
      });
      assert.equal(ctx.recorder.state, 'recording');
    });
  });
});

/** A second composer on the same page: the other pane of a split view. */
async function withOtherPane(ctx, run) {
  const { document } = ctx.dom.window;
  const pane = { dom: ctx.dom, hook: null, draft: '', notices: [] };
  function Other() {
    pane.hook = useComposerDictation({
      identityScope: 'session-b',
      transitioningRef: { current: false },
      textarea: { current: null },
      setDraft: (update) => {
        pane.draft = update(pane.draft);
      },
      showNotice: (message) => pane.notices.push(message),
      requestVoiceInstall: () => assert.fail('Already installed'),
    });
    return null;
  }
  const root = createRoot(document.body.appendChild(document.createElement('div')));
  ctx.answerProbes = true;
  await act(async () => {
    root.render(React.createElement(SurfaceActiveContext.Provider, { value: true }, React.createElement(Other)));
    await tick();
  });
  try {
    await run(pane);
  } finally {
    await act(async () => {
      pane.hook.cancelDictation();
      root.unmount();
    });
  }
}

// Defect caught: a finger on pane B's mic threw away what pane A was recording, and A went on as if it recorded.
test('in a split view a touch on the other mic leaves a running take alone, and a tap ends it with its words kept', async () => {
  const held = [];
  provideConnectionHold((over) => held.push(over));
  try {
    await withDictation({ nativeStarts: true }, async (ctx) => {
      await withOtherPane(ctx, async (other) => {
        const native = await recordNatively(ctx);
        const first = native.take;
        await withMicDisc(other, async ({ send }) => {
          await send('pointerdown', { pointerType: 'touch' });
          await send('pointercancel', { pointerType: 'touch' });
          assert.deepEqual(native.requests, ['startDictation'], 'a touch opens and ends nothing');
          assert.equal(native.take, first);
          native.speak('and more');

          await send('pointerdown', { pointerType: 'touch' });
          await send('click');
          await act(async () => {
            await ctx.transcriptReady;
            await tick();
          });
        });
        assert.deepEqual(native.requests, ['startDictation', 'stopDictation', 'startDictation']);
        assert.equal(Buffer.from(ctx.uploaded.data, 'base64').toString(), 'opening words and more');
        assert.equal(ctx.draft, 'first words');
        assert.equal(ctx.hook.dictationState, 'idle');
        assert.deepEqual(ctx.notices, []);
        assert.equal(held[0].aborted, true, 'the first take holds the connection no longer');

        await act(async () => {
          native.speak('second pane');
          await tick();
        });
        assert.equal(other.hook.dictationState, 'recording');
        await act(async () => {
          other.hook.cancelDictation();
          await tick();
        });
        assert.equal(hasUnsentInput(), false, 'nor a reload');
        assert.equal(other.draft, '');
      });
    });
  } finally {
    provideConnectionHold(undefined);
  }
});

test('a tap takes the mic from a touch elsewhere that was never tapped', async () => {
  await withDictation({ nativeStarts: true }, async (ctx) => {
    await withOtherPane(ctx, async (other) => {
      const native = ctx.dom.window.MixdogNativeHost;
      await act(async () => {
        ctx.hook.touchDictation();
        await tick();
      });
      const touched = native.take;
      await act(async () => {
        await other.hook.toggleDictation();
        ctx.hook.releaseTouch();
        await tick();
        native.speak('second pane');
        await tick();
      });
      assert.notEqual(native.take, touched);
      assert.equal(other.hook.dictationState, 'recording');
      assert.equal(ctx.hook.dictationState, 'idle');
      assert.equal(ctx.called('transcribeAudio'), 0);
      assert.deepEqual(ctx.notices, []);
    });
  });
});

// Defect caught: a tap in the next conversation went on with audio begun in the one before.
test('an early capture ends when its conversation is left or hidden, or voice is turned off', async () => {
  const leave = {
    'another conversation': (ctx) => act(async () => ctx.hook.moveTo('session-b', false)),
    hidden: (ctx) => ctx.place({ surfaceActive: false }),
    'voice off': (ctx) =>
      act(async () => {
        ctx.dom.window.dispatchEvent(
          new ctx.dom.window.CustomEvent('mixdog:voice-runtime-changed', {
            detail: { installed: true, enabled: false },
          })
        );
      }),
  };
  for (const [name, left] of Object.entries(leave)) {
    await withDictation({ nativeStarts: true }, async (ctx) => {
      const native = ctx.dom.window.MixdogNativeHost;
      // The touch never grows into a long press, which would end its take.
      ctx.dom.window.setTimeout = () => 0;
      await act(async () => {
        ctx.hook.touchDictation();
        await tick();
      });
      const before = native.take;
      assert.notEqual(before, undefined);
      await left(ctx);
      await act(async () => {
        await tick();
      });
      assert.deepEqual(native.requests, ['startDictation', 'cancelDictation'], name);
      assert.equal(native.take, undefined, name);
      if (name !== 'another conversation') return;
      await act(async () => {
        await ctx.hook.toggleDictation();
        await tick();
      });
      assert.notEqual(native.take, before, 'the tap there starts a take of its own');
    });
  }
});

test('a muted mic track stays preparing until it unmutes', async () => {
  await withDictation({ muted: true }, async (ctx) => {
    await ctx.openMic();
    // The bound on the wait never ends it here.
    ctx.dom.window.setTimeout = () => 0;
    await ctx.fireStart();
    assert.equal(ctx.hook.dictationState, 'preparing');
    assert.equal(ctx.called('prepareTranscription'), 0);
    await act(async () => {
      ctx.track.unmute();
      await tick();
    });
    assert.equal(ctx.hook.dictationState, 'recording');
    assert.equal(ctx.called('prepareTranscription'), 1);
  });
});

test('a mic track that never unmutes records after a bounded wait', async (t) => {
  await withDictation({ muted: true }, async (ctx) => {
    await ctx.openMic();
    t.mock.timers.enable({ apis: ['setTimeout'] });
    await act(async () => ctx.recorder.onstart());
    assert.equal(ctx.hook.dictationState, 'preparing');
    await act(async () => t.mock.timers.tick(1_499));
    assert.equal(ctx.hook.dictationState, 'preparing');
    await act(async () => t.mock.timers.tick(1));
    assert.equal(ctx.hook.dictationState, 'recording');
    t.mock.timers.reset();
  });
});

test('Esc while preparing discards the take and releases the mic', async () => {
  await withDictation({ muted: true }, async (ctx) => {
    await ctx.openMic();
    await act(async () => {
      ctx.dom.window.dispatchEvent(new ctx.dom.window.KeyboardEvent('keydown', { key: 'Escape' }));
      await tick();
    });
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.equal(ctx.recorder.state, 'inactive');
    assert.equal(ctx.track.stopped, 1);
    // A late start event must not revive the discarded take.
    await ctx.fireStart();
    await act(async () => {
      ctx.track.unmute();
      await tick();
    });
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.equal(ctx.called('transcribeAudio'), 0);
    assert.equal(ctx.called('prepareTranscription'), 0);
    assert.equal(ctx.draft, '');
  });
});

test('tapping the mic while preparing stops without transcribing', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await tick();
    });
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.equal(ctx.track.stopped, 1);
    assert.equal(ctx.called('transcribeAudio'), 0);
    assert.deepEqual(ctx.notices, []);
  });
});

// Review P1: dictating in session A, switching to B and pressing Enter there
// stopped A's take (a window capture listener) and A's mic stayed live.
test('a conversation leaving the screen releases its mic and takes no key', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    assert.equal(ctx.hook.dictationState, 'recording');
    // Switched away: the conversation is retained, off screen.
    await ctx.place({ surfaceActive: false, keysActive: false });
    assert.equal(ctx.recorder.state, 'inactive', 'the recorder stopped');
    assert.equal(ctx.track.stopped, 1, 'the mic is released');
    // Whatever becomes of the take, it ends idle, its words landed first.
    await waitFor(() => ctx.hook.dictationState === 'idle');
    await act(async () => tick());
    assert.equal(ctx.draft, 'first words', 'what was said waits in its own draft');
    assert.equal(ctx.submissions, 0, 'nothing is sent from the hidden conversation');
    assert.notEqual(
      ctx.dom.window.document.activeElement,
      ctx.dom.window.document.querySelector('textarea'),
      'a hidden composer takes no focus'
    );
    // Enter and Esc pressed in the shown conversation reach it untouched.
    assert.equal(await ctx.pressKey('Enter'), false);
    assert.equal(await ctx.pressKey('Escape'), false);
    assert.equal(ctx.called('transcribeAudio'), 1);
  });
});

test('a take still opening the mic when its conversation hides is discarded with the stream', async () => {
  await withDictation({}, async (ctx) => {
    let starting;
    await act(async () => {
      starting = ctx.hook.toggleDictation();
    });
    assert.equal(ctx.hook.dictationState, 'preparing');
    await ctx.place({ surfaceActive: false });
    assert.equal(ctx.hook.dictationState, 'idle');
    await act(async () => {
      ctx.resolveMic(ctx.stream);
      await starting;
    });
    assert.equal(ctx.track.stopped, 1, 'the late stream is released at once');
    assert.equal(ctx.recorders.length, 0, 'no recorder starts off screen');
  });
});

test('turning voice off discards a live take and prevents a new mic request', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    await act(async () => {
      ctx.dom.window.dispatchEvent(
        new ctx.dom.window.CustomEvent('mixdog:voice-runtime-changed', {
          detail: { installed: true, enabled: false },
        })
      );
    });
    assert.equal(ctx.recorder.state, 'inactive');
    assert.ok(ctx.track.stopped > 0);
    assert.equal(ctx.called('transcribeAudio'), 0);
    assert.equal(ctx.hook.dictationAvailable, false);
    await act(async () => ctx.hook.toggleDictation());
    assert.equal(ctx.micRequests, 1);
  });
});

test('a voice status read that fails keeps the mic and its take, and a later disabled answer still ends the take', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    const reread = () =>
      act(async () => {
        ctx.dom.window.dispatchEvent(new ctx.dom.window.CustomEvent('mixdog:voice-runtime-changed'));
        await tick();
      });
    ctx.failProbe = true;
    await reread();
    assert.equal(ctx.hook.dictationAvailable, true);
    assert.equal(ctx.recorder.state, 'recording');
    assert.equal(ctx.track.stopped, 0);
    ctx.failProbe = false;
    ctx.answerProbes = true;
    ctx.voiceStatus = { installed: true, enabled: false };
    await reread();
    assert.equal(ctx.hook.dictationAvailable, false);
    assert.equal(ctx.recorder.state, 'inactive');
    assert.ok(ctx.track.stopped > 0);
    assert.equal(ctx.called('transcribeAudio'), 0);
  });
});

// Panes restored at startup asked before the core answered, and their mic stayed hidden until reopened.
test('a composer whose first voice status read failed shows the mic once the core connection is ready', async () => {
  await withDictation({ firstProbeFails: true }, async (ctx) => {
    const connection = {
      status: 'reconnecting',
      onState(listener) {
        this.changed = listener;
        return () => undefined;
      },
    };
    watchLocalCoreLink(connection);
    ctx.failProbe = false;
    ctx.answerProbes = true;
    await act(async () => {
      connection.status = 'ready';
      connection.changed();
      await tick();
    });
    assert.equal(ctx.hook.dictationAvailable, true);
  });
});

test('a take in a pane that is not focused leaves Enter and Esc to the focused pane', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    // Still on screen (split view), but the user typed into the other pane.
    await ctx.place({ keysActive: false });
    assert.equal(await ctx.pressKey('Enter'), false, 'Enter is not swallowed');
    assert.equal(await ctx.pressKey('Escape'), false, 'Esc is not swallowed');
    assert.equal(ctx.hook.dictationState, 'recording', 'the visible take keeps recording');
    assert.equal(ctx.track.stopped, 0);
    // Focus comes back to its pane: Enter finishes the take again.
    await ctx.place({ keysActive: true });
    assert.equal(await ctx.pressKey('Enter'), true);
    await act(async () => {
      await ctx.transcriptReady;
    });
    assert.equal(ctx.draft, 'first words');
  });
});

test('cancelling before the mic opens releases the stream when it arrives', async () => {
  await withDictation({}, async (ctx) => {
    let starting;
    await act(async () => {
      starting = ctx.hook.toggleDictation();
    });
    assert.equal(ctx.hook.dictationState, 'preparing');
    await act(async () => {
      ctx.hook.cancelDictation();
    });
    assert.equal(ctx.hook.dictationState, 'idle');
    await act(async () => {
      ctx.resolveMic(ctx.stream);
      await starting;
    });
    assert.equal(ctx.track.stopped, 1);
    assert.equal(ctx.recorders.length, 0);
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.deepEqual(ctx.notices, []);
  });
});

test('a recorder that fails to start releases the mic, and the next tap starts a new take', async () => {
  await withDictation({}, async (ctx) => {
    ctx.failStart = true;
    await ctx.openMic();
    assert.equal(ctx.track.stopped, 1, 'the mic is released');
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.equal(ctx.notices.length, 1, 'the failure is said');
    assert.equal(ctx.hook.dictationError, ctx.notices[0], 'and the mic disc carries its reason');
    ctx.failStart = false;
    await ctx.openMic();
    assert.equal(ctx.micRequests, 2, 'the next tap opens the mic again');
    assert.equal(ctx.recorder.state, 'recording');
    assert.equal(ctx.hook.dictationError, '', 'a new take clears the reason');
  });
});

test('words of a take whose conversation the composer left wait in that draft and are never sent', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    ctx.holdTranscript();
    await act(async () => ctx.hook.stopDictationAndSend());
    // The composer shows session B while A's words are transcribed.
    await act(async () => ctx.hook.moveTo('session-b', false));
    await act(async () => {
      ctx.releaseTranscript();
      await tick();
    });
    assert.equal(ctx.draft, '', "B's draft is not written");
    assert.equal(ctx.submissions, 0, 'nothing is sent');
    assert.equal(stashedComposerDraft('session-a'), 'first words', 'A gets its words back when shown again');

    // A take in B, whose draft then becomes session C: the same conversation keeps recording and gets its words.
    await ctx.openMic();
    await ctx.fireStart();
    await act(async () => ctx.hook.moveTo('session-c', true));
    assert.equal(ctx.recorder.state, 'recording');
    await act(async () => {
      await ctx.hook.toggleDictation();
      await ctx.transcriptReady;
    });
    assert.equal(ctx.draft, 'first words');
    assert.equal(stashedComposerDraft('session-b'), '');
  });
});

// A transcription the daemon never answers left the state at transcribing for good: Send stayed disabled and
// nothing local could end it.
test('cancelling a transcription the daemon never answers frees the composer and drops the late words', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    ctx.holdTranscript();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await ctx.transcriptAsked;
    });
    assert.equal(ctx.hook.dictationState, 'transcribing');
    assert.equal(typeof ctx.uploaded?.takeId, 'string', 'transcribeAudio carries a client takeId');
    assert.ok(ctx.uploaded.takeId.length > 0, 'takeId is non-empty');
    assert.ok(ctx.uploadedSignal instanceof AbortSignal, 'transcribeAudio receives an AbortSignal');
    assert.equal(ctx.uploadedSignal.aborted, false, 'signal is active before Esc');
    assert.equal(await ctx.pressKey('Escape'), true, 'Esc is taken by the pending transcription');
    assert.equal(ctx.uploadedSignal.aborted, true, 'Esc aborts the in-flight transcribeAudio signal');
    assert.equal(ctx.hook.dictationState, 'idle');
    await act(async () => {
      ctx.releaseTranscript();
      await tick();
    });
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.equal(ctx.draft, '', 'the cancelled take does not write its words');
    assert.equal(ctx.submissions, 0);
  });
});

test('a cancelled take whose transcription later fails raises no error', async () => {
  await withDictation({}, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    ctx.holdTranscript();
    ctx.failTranscript = true;
    await act(async () => {
      await ctx.hook.toggleDictation();
      await tick();
    });
    await act(async () => ctx.hook.cancelDictation());
    await act(async () => {
      ctx.releaseTranscript();
      await tick();
    });
    assert.deepEqual(ctx.notices, []);
    assert.equal(ctx.hook.dictationState, 'idle');
  });
});

// Defect caught: empty, timed-out, interrupted, or failed transcriptions end silently instead of telling the user in the composer.
test('empty, timed-out, interrupted, and failed transcriptions each surface a composer notice', async () => {
  await withDictation({}, async (ctx) => {
    // Empty result (e.g. non-speech filtered to whitespace): neutral info notice, nothing drafted or sent.
    ctx.transcriptValue = '   ';
    await ctx.openMic();
    await ctx.fireStart();
    const emptyNotice = ctx.waitForNotice();
    await act(async () => {
      ctx.hook.stopDictationAndSend();
      await emptyNotice;
    });
    assert.deepEqual(await emptyNotice, { message: 'No speech was detected.', tone: 'info' });
    assert.equal(ctx.draft, '');
    assert.equal(ctx.submissions, 0);
    assert.equal(ctx.hook.dictationState, 'idle');

    // Timed-out remote transcription: error notice with timeout wording.
    ctx.transcriptError = remoteCallTimeoutError();
    await ctx.openMic();
    await ctx.fireStart();
    const timeoutNotice = ctx.waitForNotice();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await timeoutNotice;
    });
    assert.deepEqual(await timeoutNotice, { message: 'Transcription timed out. Try again.', tone: 'error' });
    assert.equal(ctx.hook.dictationState, 'idle');

    // Connection dropped mid-transcription: error notice with connection-lost wording.
    ctx.transcriptError = remoteConnectionInterruptedError();
    await ctx.openMic();
    await ctx.fireStart();
    const lostNotice = ctx.waitForNotice();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await lostNotice;
    });
    assert.deepEqual(await lostNotice, {
      message: 'Connection lost during transcription. Try again.',
      tone: 'error',
    });
    assert.equal(ctx.hook.dictationState, 'idle');

    // Generic failure, unknown code, and raw English host messages all fall back to the localized generic line.
    for (const err of [
      new Error(''),
      new Error('whisper backend crashed'),
      new Error('whisper-server /inference timed out after 30s'),
      new Error('Recording is too long to transcribe.'),
      Object.assign(new Error('host future failure detail'), { code: 'VOICE_FUTURE_UNKNOWN' }),
    ]) {
      ctx.transcriptError = err;
      await ctx.openMic();
      await ctx.fireStart();
      const notice = ctx.waitForNotice();
      await act(async () => {
        await ctx.hook.toggleDictation();
        await notice;
      });
      assert.deepEqual(await notice, { message: 'Transcription failed. Try again.', tone: 'error' }, err.message);
      assert.equal(ctx.hook.dictationState, 'idle');
    }

    // Closed voice error codes map to their localized user notices regardless of the host detail text.
    const { ipcErrorEnvelope, ipcErrorFromEnvelope } = await import('../shared/coded-error.ts');
    for (const [code, expected] of [
      ['VOICE_TRANSCRIPTION_TIMED_OUT', 'Transcription timed out. Try again.'],
      ['VOICE_RECORDING_TOO_LONG', 'Recording is too long to transcribe.'],
      ['VOICE_RECORDING_TOO_LARGE', 'Recording is too large to transcribe.'],
      ['VOICE_CONVERSION_FAILED', 'Recorded audio could not be read.'],
      ['VOICE_RUNTIME_NOT_INSTALLED', 'Install voice transcription from Extensions first.'],
      ['VOICE_DISABLED', 'Turn on voice transcription in Extensions to dictate.'],
      ['VOICE_TRANSCRIPTION_FAILED', 'Transcription failed. Try again.'],
    ]) {
      ctx.transcriptError = Object.assign(new Error('arbitrary host detail'), { code });
      await ctx.openMic();
      await ctx.fireStart();
      const notice = ctx.waitForNotice();
      await act(async () => {
        await ctx.hook.toggleDictation();
        await notice;
      });
      assert.deepEqual(await notice, { message: expected, tone: 'error' }, code);
      assert.equal(ctx.hook.dictationState, 'idle');
    }

    // Code carried only in the IPC message trailer (after contextBridge drops `.code`) still maps cleanly.
    const ipcCarried = ipcErrorFromEnvelope(
      ipcErrorEnvelope(Object.assign(new Error('arbitrary host detail'), { code: 'VOICE_RECORDING_TOO_LONG' }))
    );
    ctx.transcriptError = new Error(ipcCarried.message);
    await ctx.openMic();
    await ctx.fireStart();
    const trailerNotice = ctx.waitForNotice();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await trailerNotice;
    });
    assert.deepEqual(await trailerNotice, { message: 'Recording is too long to transcribe.', tone: 'error' });
    assert.equal(ctx.hook.dictationState, 'idle');

    // Host-cancelled transcription returns to idle quietly without surfacing an error notice.
    const noticesBeforeCancel = ctx.notices.length;
    ctx.transcriptError = Object.assign(new Error('transcription cancelled'), { code: 'VOICE_CANCELLED' });
    await ctx.openMic();
    await ctx.fireStart();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await tick();
      await tick();
    });
    assert.equal(ctx.notices.length, noticesBeforeCancel);
    assert.equal(ctx.hook.dictationState, 'idle');
  });
});

// Defect caught: a recorder that stops without producing any audio chunk returned to idle with no notice.
test('a recorder that stops with no chunks notifies the user instead of returning silently to idle', async () => {
  await withDictation({}, async (ctx) => {
    ctx.emitChunks = false;
    await ctx.openMic();
    await ctx.fireStart();
    const notice = ctx.waitForNotice();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await notice;
    });
    assert.deepEqual(await notice, { message: 'Recorded audio could not be read.', tone: 'error' });
    assert.equal(ctx.hook.dictationState, 'idle');
    assert.equal(ctx.called('transcribeAudio'), 0);
  });
});

// Defect caught: empty or failed transcription results for a conversation the user left were dropped silently on return.
test('empty or failed transcription for a switched-away conversation shows its notice on return', async () => {
  await withDictation({}, async (ctx) => {
    // Empty result while away from session-a surfaces when returning to session-a.
    ctx.transcriptValue = '   ';
    await ctx.openMic();
    await ctx.fireStart();
    ctx.holdTranscript();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await tick();
    });
    await act(async () => ctx.hook.moveTo('session-b', false));
    await act(async () => {
      ctx.releaseTranscript();
      await tick();
    });
    assert.deepEqual(ctx.notices, [], 'away notice does not appear in session-b');

    const emptyOnReturn = ctx.waitForNotice();
    await act(async () => {
      ctx.hook.moveTo('session-a', false);
      await emptyOnReturn;
    });
    assert.deepEqual(await emptyOnReturn, { message: 'No speech was detected.', tone: 'info' });

    // Failed result while away from session-a also surfaces when returning to session-a.
    ctx.transcriptValue = 'first words';
    ctx.transcriptError = Object.assign(new Error('arbitrary host detail'), { code: 'VOICE_TRANSCRIPTION_TIMED_OUT' });
    await ctx.openMic();
    await ctx.fireStart();
    ctx.holdTranscript();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await tick();
    });
    await act(async () => ctx.hook.moveTo('session-b', false));
    await act(async () => {
      ctx.releaseTranscript();
      await tick();
    });
    assert.equal(ctx.notices.length, 1, 'away error notice does not appear in session-b');

    const errorOnReturn = ctx.waitForNotice();
    await act(async () => {
      ctx.hook.moveTo('session-a', false);
      await errorOnReturn;
    });
    assert.deepEqual(await errorOnReturn, { message: 'Transcription timed out. Try again.', tone: 'error' });
  });
});

// Defect caught: transcribeAudio drops sessionId (or draft projectPath), leaving Whisper with no session vocabulary hint.
test('dictation forwards sessionId when present and falls back to projectPath in draft mode', async () => {
  await withDictation({ sessionId: 'sess-99', projectScope: '/repo/mixdog' }, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await ctx.transcriptReady;
    });
    assert.equal(ctx.uploadedSessionId, 'sess-99');
    assert.equal(ctx.uploaded.projectPath, undefined);
  });

  await withDictation({ projectScope: '/repo/mixdog-draft' }, async (ctx) => {
    await ctx.openMic();
    await ctx.fireStart();
    await act(async () => {
      await ctx.hook.toggleDictation();
      await ctx.transcriptReady;
    });
    assert.equal(ctx.uploadedSessionId, undefined);
    assert.equal(ctx.uploaded.projectPath, '/repo/mixdog-draft');
  });
});
