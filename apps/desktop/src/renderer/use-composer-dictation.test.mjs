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
