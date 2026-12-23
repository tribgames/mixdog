import assert from 'node:assert/strict';
import test from 'node:test';
import React, { act } from 'react';
import { installTestDom } from './test-support/test-dom.mjs';
import { followContentDigests } from './test-support/content-digests.mjs';

const digestsSettled = followContentDigests();

const MODEL = {
  provider: 'openai',
  model: 'gpt-held-submit',
  display: 'Held submit model',
  effortOptions: [{ value: 'high', label: 'High' }],
  fastCapable: false,
  fastEfforts: [],
  fastPreferred: false,
  modelParameterOptions: [],
  parameterVariants: [],
  defaultModelParameters: {},
  savedModelParameters: {},
};
const ROUTE = { provider: MODEL.provider, model: MODEL.model, effort: 'high' };

// While a picked session's lane is still being read, the pane keeps presenting the outgoing session: every
// route-bound input of the composer (approval or question, route, room, recovery, restore) still names it, while the
// draft already belongs to the picked one.
async function mountHeldPane(t) {
  const { window, document, root } = installTestDom(t, {
    rootId: 'root',
    expose: ['navigator', 'Element', 'HTMLElement', 'Node', 'Event', 'CustomEvent', 'MutationObserver', 'localStorage'],
  });
  const noop = () => {};
  const capabilities = [];
  window.mixdogDesktop = {
    rendererDiagnostic: noop,
    listProviderModels: async () => [MODEL],
    sessionStreamPosition: async () => ({ epoch: 'unfed', seq: 1, order: 1 }),
    invokeCapability: async (request) => {
      capabilities.push(request);
      return request.capability === 'getProviderSetup'
        ? { value: { api: [{ id: MODEL.provider, authenticated: true }] } }
        : { value: null };
    },
  };
  window.matchMedia ??= () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.requestAnimationFrame ??= globalThis.requestAnimationFrame;
  window.cancelAnimationFrame ??= globalThis.cancelAnimationFrame;
  if (!globalThis.getComputedStyle) {
    globalThis.getComputedStyle = window.getComputedStyle.bind(window);
    t.after(() => delete globalThis.getComputedStyle);
  }
  window.HTMLElement.prototype.scrollIntoView ??= noop;
  window.HTMLElement.prototype.attachEvent ??= noop;
  window.HTMLElement.prototype.detachEvent ??= noop;
  const { ConversationComposerDock } = await import('./conversation-pane-composer-dock.tsx');
  const submits = [];
  const actionCache = new Map();
  const actionFor = (name) => {
    if (name === 'composerSubmit') {
      return async (content, options) => {
        submits.push({ content, options, sentVia: 'host' });
        return true;
      };
    }
    return name === 'composerInvokeResult' ? (action) => action() : noop;
  };
  const actions = new Proxy(
    {},
    {
      get: (_, name) => {
        if (!actionCache.has(name)) actionCache.set(name, actionFor(name));
        return actionCache.get(name);
      },
    }
  );
  const submission = {
    goalSubmissionId: '',
    reviewItems: [],
    steerItems: [],
    pendingPromptIds: [],
    holdSlashCommand: noop,
    actions,
  };
  /** `held` is the session the pane still presents; `selected` the one it was pointed at. */
  const pane = ({ held, selected, promptRestore = null }) => {
    const route = { sessionId: held, promptRestore, ...ROUTE };
    // Stands for the approval/question wrapper, which answers the session its render presents.
    const island = {
      wrapSubmit: (submit) => (content, options) => {
        submits.push({ content, answers: held });
        return submit(content, options);
      },
      approval: null,
      islandFlash: null,
      quotaCard: null,
      quotaResume: null,
    };
    return React.createElement(ConversationComposerDock, {
      snapshot: route,
      routeSnapshot: route,
      sessionAddress: held,
      selectedSessionId: selected,
      transitioning: false,
      composerFocusRequest: 0,
      projects: [],
      showProjectSelector: false,
      activeProjectPath: 'C:/work/app',
      activeProjectLabel: 'app',
      onClearProject: noop,
      onSelectProject: noop,
      draftWorkflow: null,
      draftOrchestrationMode: null,
      draftModelSelection: null,
      contextIndicator: null,
      usageReadout: null,
      goalIsland: null,
      onAddProject: noop,
      draftMode: false,
      draftId: '',
      agentMode: false,
      reviewActive: true,
      dropTargetRef: { current: null },
      routeProject: 'C:/work/app',
      island,
      submission,
      settledItems: [],
      openFile: noop,
      recoveryScope: `pane-recovery:${held}`,
      hasConversation: true,
    });
  };
  const show = (selection) => act(async () => root.render(pane(selection)));
  const input = () => document.querySelector('textarea');
  const type = (text) =>
    act(async () => {
      Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(input(), text);
      input().dispatchEvent(new window.Event('input', { bubbles: true }));
    });
  const press = () =>
    act(async () => {
      document
        .querySelector('form.composer')
        .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }));
    });
  const keyDown = (key) =>
    act(async () => {
      input().dispatchEvent(new window.KeyboardEvent('keydown', { key, bubbles: true, cancelable: true }));
    });
  /** Pastes `files` into the field, as the clipboard hands them over. */
  const pasteFiles = (files) =>
    act(async () => {
      const items = files.map((file) => ({ kind: 'file', type: file.type, getAsFile: () => file }));
      const event = new window.Event('paste', { bubbles: true, cancelable: true });
      Object.defineProperty(event, 'clipboardData', {
        value: { items, files, types: items.map((item) => item.type), getData: () => '' },
      });
      input().dispatchEvent(event);
    });
  /** Pastes plain `text` into the field (a long one folds into a chip). */
  const pasteText = (text) =>
    act(async () => {
      const event = new window.Event('paste', { bubbles: true, cancelable: true });
      Object.defineProperty(event, 'clipboardData', {
        value: { items: [], files: [], types: ['text/plain'], getData: (type) => (type === 'text/plain' ? text : '') },
      });
      input().dispatchEvent(event);
    });
  const chips = () => document.querySelectorAll('.composer-attachments > *').length;
  /** The pane goes away (closed, or rebuilt). */
  const close = () => act(async () => root.render(null));
  return { show, input, type, press, keyDown, pasteFiles, pasteText, chips, close, submits, capabilities };
}

test('a send made while the picked lane is held goes to the picked session once it lands, never to the outgoing one', async (t) => {
  const { show, input, type, press, submits } = await mountHeldPane(t);
  await show({ held: 'sess_a1', selected: 'sess_a1' });
  await show({ held: 'sess_a1', selected: 'sess_b1' });
  await type('for b');
  await press();
  assert.deepEqual(submits, [], 'nothing reaches the outgoing session (or its pending question)');
  assert.equal(input().value, 'for b', 'the message stays in the composer meanwhile');
  await show({ held: 'sess_b1', selected: 'sess_b1' });
  await act(async () => {});
  assert.equal(submits.length, 2, 'wrapped once, then handed to the host once');
  assert.ok(submits.every((entry) => entry.answers === undefined || entry.answers === 'sess_b1'));
  assert.equal(submits[0].answers, 'sess_b1', 'it ran through the picked session’s own question/approval state');
  assert.equal(input().value, '', 'and was sent');
});

test('a slash command typed while the picked lane is held runs against the picked session', async (t) => {
  const { show, type, press, capabilities } = await mountHeldPane(t);
  await show({ held: 'sess_a2', selected: 'sess_a2' });
  await show({ held: 'sess_a2', selected: 'sess_b2' });
  await type('/compact');
  await press();
  const commands = () => capabilities.filter((request) => request.capability === 'compact');
  assert.deepEqual(
    commands().filter((request) => JSON.stringify(request).includes('sess_a2')),
    [],
    'not the outgoing one'
  );
  assert.deepEqual(
    commands().filter((request) => JSON.stringify(request).includes('sess_b2')),
    [],
    'and not yet'
  );
  await show({ held: 'sess_b2', selected: 'sess_b2' });
  await act(async () => {});
  const ran = commands().filter((request) => JSON.stringify(request).includes('sess_b2'));
  assert.ok(ran.length > 0, 'it runs once the lane lands');
  assert.equal(commands().filter((request) => JSON.stringify(request).includes('sess_a2')).length, 0);
});

test('a send parked for a session the pane has left again is dropped, not sent to the next one', async (t) => {
  const { show, input, type, press, submits } = await mountHeldPane(t);
  await show({ held: 'sess_a3', selected: 'sess_a3' });
  await show({ held: 'sess_a3', selected: 'sess_b3' });
  await type('for b');
  await press();
  await show({ held: 'sess_a3', selected: 'sess_c3' });
  await show({ held: 'sess_c3', selected: 'sess_c3' });
  await act(async () => {});
  assert.deepEqual(submits, []);
  assert.equal(input().value, '');
});

test('a prompt handed back for the outgoing session while the lane is held waits in that session’s draft', async (t) => {
  const { show, input } = await mountHeldPane(t);
  const { nextComposerSubmissionId, stashedComposerDraft } = await import('./composer-draft.ts');
  const id = nextComposerSubmissionId();
  await show({ held: 'sess_a4', selected: 'sess_a4' });
  await show({ held: 'sess_a4', selected: 'sess_b4' });
  await show({
    held: 'sess_a4',
    selected: 'sess_b4',
    promptRestore: { id: 'restore-1', ids: [id], text: 'back for a', device: 'desktop', at: 1 },
  });
  assert.equal(input().value, '', 'the picked session’s draft is not written');
  assert.equal(stashedComposerDraft('sess_a4'), 'back for a', 'it waits with the session it belongs to');
});

/** The app shell's connection line beside the pane: `link(state)` moves the relay link and lets the line follow, the ten
 *  seconds before it shows and the three that prove a connection passing at once. */
async function withConnectionLine(run) {
  const { createRoot } = await import('react-dom/client');
  const { RemoteConnectionBanner } = await import('./RemoteConnectionBanner.tsx');
  const { clearRemoteConnectionState, setRemoteConnectionState } = await import('./remote-connection-state.ts');
  const page = globalThis.window;
  const realSetTimeout = page.setTimeout;
  page.setTimeout = (callback, ms, ...args) =>
    realSetTimeout(callback, ms === 10_000 || ms === 3_000 ? 0 : ms, ...args);
  const shell = createRoot(page.document.createElement('div'));
  const link = async (state) => {
    await act(async () => setRemoteConnectionState(state));
    await act(() => new Promise((resolve) => realSetTimeout(resolve, 10)));
  };
  try {
    await act(async () => shell.render(React.createElement(RemoteConnectionBanner)));
    await run({ link, page });
  } finally {
    // Before the test DOM is torn down (its own after-hook).
    await act(async () => shell.unmount());
    page.setTimeout = realSetTimeout;
    clearRemoteConnectionState();
  }
}

test('while a relay surface’s connection line says the link is down the composer keeps the draft and sends nothing', async (t) => {
  const { show, input, type, press, submits } = await mountHeldPane(t);
  await withConnectionLine(async ({ link, page }) => {
    await show({ held: 'sess_r1', selected: 'sess_r1' });
    await type('when it is back');
    await link('reconnecting');
    assert.equal(page.document.querySelector('.composer-connection-line'), null, 'no connection card renders');
    assert.equal(input().placeholder, 'You can send once connected');
    assert.equal(page.document.querySelector('.send-button').disabled, true);
    await press();
    assert.deepEqual(submits, [], 'nothing is sent');
    assert.equal(input().value, 'when it is back', 'the draft stays');
    await link('connected');
    assert.notEqual(input().placeholder, 'You can send once connected');
    await press();
    assert.ok(submits.length > 0, 'sent once the link is back');
  });
});

test('a send waiting for the lane keeps its draft when the link drops before the lane lands', async (t) => {
  const { show, input, type, press, submits } = await mountHeldPane(t);
  await withConnectionLine(async ({ link }) => {
    await show({ held: 'sess_r2', selected: 'sess_r2' });
    await show({ held: 'sess_r2', selected: 'sess_r3' });
    await type('for r3');
    await press();
    await link('reconnecting');
    await show({ held: 'sess_r3', selected: 'sess_r3' });
    await act(async () => {});
    assert.deepEqual(submits, [], 'nothing goes out over the dropped link');
    assert.equal(input().value, 'for r3', 'the draft stays');
  });
});

test('a goal starts only while the link is up, even one that waited for the lane', async (t) => {
  const { show, capabilities } = await mountHeldPane(t);
  await withConnectionLine(async ({ link, page }) => {
    const { document } = page;
    const click = (element) =>
      act(async () => element.dispatchEvent(new page.MouseEvent('click', { bubbles: true, cancelable: true })));
    const dialog = () => document.querySelector('.composer-goal-dialog');
    const submitGoal = () =>
      act(async () =>
        dialog()
          .querySelector('form')
          .dispatchEvent(new page.Event('submit', { bubbles: true, cancelable: true }))
      );
    const goals = () => capabilities.filter((request) => request.capability === 'goalControl');
    await show({ held: 'sess_g1', selected: 'sess_g1' });
    await show({ held: 'sess_g1', selected: 'sess_g2' });
    await click(document.querySelector('button[aria-label="Add to message"]'));
    await click([...document.querySelectorAll('button')].find((entry) => entry.textContent.includes('Set a goal')));
    const objective = dialog().querySelector('textarea');
    await act(async () => {
      Object.getOwnPropertyDescriptor(page.HTMLTextAreaElement.prototype, 'value').set.call(objective, 'ship it');
      objective.dispatchEvent(new page.Event('input', { bubbles: true }));
    });
    await submitGoal();
    await link('reconnecting');
    await show({ held: 'sess_g2', selected: 'sess_g2' });
    await act(async () => {});
    assert.deepEqual(goals(), [], 'the start that waited for the lane does not go out over the dropped link');
    assert.ok(dialog().textContent.includes('could not be started'), 'the dialog says so and closes on Cancel');
    assert.equal(dialog().querySelector('textarea').value, 'ship it', 'keeping the objective');
    await submitGoal();
    assert.deepEqual(goals(), [], 'nor does one started while the line says the link is down');
    await link('connected');
    await submitGoal();
    assert.deepEqual(
      goals().map((request) => [request.sessionId, request.args]),
      [['sess_g2', [{ command: 'ship it --time 60m' }]]]
    );
  });
});

test('a send pressed while the held lane’s parked chips are read back goes once the lane lands, with their bytes', async (t) => {
  const { show, press, submits } = await mountHeldPane(t);
  const { createParkedPayloadStore } = await import('./composer-parked-payloads.ts');
  const { setParkedPayloadStore, stashComposerAttachments } = await import('./composer-draft.ts');
  const rows = new Map();
  const reads = Promise.withResolvers();
  const writes = [];
  const backend = {
    put: async (id, _owner, data) => void rows.set(id, data),
    get: async (id) => {
      await reads.promise;
      return rows.get(id);
    },
    has: async (id) => rows.has(id),
    remove: async (id) => void rows.delete(id),
    owners: async () => [],
    removeOwner: async () => {},
  };
  setParkedPayloadStore(
    createParkedPayloadStore({
      backend,
      owner: 'window-held',
      preview: (attachment) => {
        const work = Promise.resolve({ imageUrl: `data:image/png;base64,card-${attachment.id}`, meta: '', chars: 1 });
        writes.push(work);
        return work;
      },
    })
  );
  t.after(() => setParkedPayloadStore(null));
  const picture = Buffer.alloc(30_000, 'held').toString('base64');
  stashComposerAttachments('sess_b6', [
    { id: 1, name: 'shot.png', kind: 'image', mimeType: 'image/png', data: picture, token: '', chipOnly: true },
  ]);
  await act(async () => {
    await Promise.all(writes);
    await new Promise((resolve) => setImmediate(resolve));
  });
  assert.equal(rows.size, 1, 'the parked chip waits on disk');
  await show({ held: 'sess_a6', selected: 'sess_a6' });
  await show({ held: 'sess_a6', selected: 'sess_b6' });
  await press();
  // The chip's bytes land while the send waits for the lane: no edit, the send stays.
  await act(async () => {
    reads.resolve();
    await new Promise((resolve) => setImmediate(resolve));
  });
  assert.deepEqual(submits, []);
  await show({ held: 'sess_b6', selected: 'sess_b6' });
  await digestsSettled();
  const sent = submits.find((entry) => entry.sentVia === 'host');
  assert.ok(sent, 'the waiting send went');
  assert.deepEqual(
    sent.content.filter((part) => part.type === 'image').map((part) => part.data),
    [picture]
  );
});

/** A parked-payload store over a map: `settled()` waits for every write, check and read started (none may be held), and
 *  for the digests a send waits on. */
async function installParkedStore(t, owner) {
  const { createParkedPayloadStore } = await import('./composer-parked-payloads.ts');
  const { setParkedPayloadStore, stashComposerAttachments } = await import('./composer-draft.ts');
  const rows = new Map();
  const work = [];
  let gate = null;
  const track = (promise) => {
    work.push(promise);
    return promise;
  };
  const backend = {
    put: (id, _owner, data) => track(Promise.resolve().then(() => void rows.set(id, data))),
    get: (id) =>
      track(
        (async () => {
          if (gate) await gate;
          return rows.get(id);
        })()
      ),
    has: (id) => track(Promise.resolve(rows.has(id))),
    remove: async (id) => void rows.delete(id),
    owners: async () => [],
    removeOwner: async () => {},
  };
  setParkedPayloadStore(
    createParkedPayloadStore({
      backend,
      owner,
      preview: (attachment) =>
        track(Promise.resolve({ imageUrl: `data:image/png;base64,card-${attachment.id}`, meta: '', chars: 1 })),
    })
  );
  t.after(() => setParkedPayloadStore(null));
  const settled = async () => {
    await act(async () => {
      for (let seen = -1; seen !== work.length; ) {
        seen = work.length;
        await Promise.allSettled(work);
        await new Promise((resolve) => setImmediate(resolve));
      }
    });
    await digestsSettled();
  };
  return {
    rows,
    settled,
    async park(scope, chips) {
      stashComposerAttachments(scope, chips);
      await settled();
    },
    /** Holds every read until the returned function is called (which waits for them). */
    holdReads() {
      const held = Promise.withResolvers();
      gate = held.promise;
      return async () => {
        gate = null;
        held.resolve();
        await settled();
      };
    },
  };
}

const pictureChip = (seed) => ({
  id: 1,
  name: 'shot.png',
  kind: 'image',
  mimeType: 'image/png',
  data: Buffer.alloc(30_000, seed).toString('base64'),
  token: '',
  chipOnly: true,
});
const sentPictures = (submits) =>
  submits
    .filter((entry) => entry.sentVia === 'host')
    .flatMap((entry) => [entry.content].flat().filter((part) => part?.type === 'image'))
    .map((part) => part.data);

test('a chip read back whose stored copy was lost is written again before its bytes leave memory', async (t) => {
  const { show, press, submits } = await mountHeldPane(t);
  const store = await installParkedStore(t, 'window-lost');
  const chip = pictureChip('lost');
  await show({ held: 'sess_p1', selected: 'sess_p1' });
  await store.park('sess_p2', [chip]);
  await show({ held: 'sess_p2', selected: 'sess_p2' });
  await store.settled();
  // The store is cleared outside this window (or evicted) while the chip shows its bytes.
  store.rows.clear();
  await show({ held: 'sess_p1', selected: 'sess_p1' });
  await store.settled();
  assert.deepEqual([...store.rows.values()], [chip.data], 'switching away wrote it again');
  await show({ held: 'sess_p2', selected: 'sess_p2' });
  await store.settled();
  await press();
  await store.settled();
  assert.deepEqual(sentPictures(submits), [chip.data], 'and it comes back, bytes and all');
});

test('a send waiting on read-back is dropped when history replaces the draft it was pressed on', async (t) => {
  const { show, input, type, press, keyDown, submits } = await mountHeldPane(t);
  const store = await installParkedStore(t, 'window-deferred');
  await show({ held: 'sess_d1', selected: 'sess_d1' });
  await type('first prompt');
  await press();
  await store.settled();
  const sentBefore = submits.length;
  assert.ok(sentBefore > 0, 'the first prompt went (and is in history)');
  await show({ held: 'sess_d0', selected: 'sess_d0' });
  await store.park('sess_d1', [pictureChip('deferred')]);
  const release = store.holdReads();
  await show({ held: 'sess_d1', selected: 'sess_d1' });
  // Enter on the picture alone while it is read back, then Up before the read lands.
  await press();
  await keyDown('ArrowUp');
  assert.equal(input().value, 'first prompt', 'history replaced the draft');
  await release();
  assert.equal(submits.length, sentBefore, 'the recalled prompt was never pressed: nothing is sent');
  assert.equal(input().value, 'first prompt');
});

async function recallOverParkedChip(t, session) {
  const pane = await mountHeldPane(t);
  const store = await installParkedStore(t, `window-${session}`);
  await pane.show({ held: session, selected: session });
  await pane.type('old prompt');
  await pane.press();
  await store.settled();
  await pane.show({ held: `${session}-away`, selected: `${session}-away` });
  await store.park(session, [pictureChip(session)]);
  await pane.show({ held: session, selected: session });
  await store.settled();
  assert.equal(store.rows.size, 1, 'the draft holds its picture, stored');
  await pane.keyDown('ArrowUp');
  assert.equal(pane.input().value, 'old prompt');
  return { ...pane, store };
}

test('editing a recalled prompt abandons the draft it replaced: its stored copies go', async (t) => {
  const { type, keyDown, input, store } = await recallOverParkedChip(t, 'sess_e1');
  await type('old prompt, edited');
  await store.settled();
  assert.equal(store.rows.size, 0, 'Down can no longer return to it');
  await keyDown('ArrowDown');
  assert.equal(input().value, 'old prompt, edited');
});

test('sending a recalled prompt abandons the draft it replaced: its stored copies go', async (t) => {
  const { press, store, submits } = await recallOverParkedChip(t, 'sess_e2');
  await press();
  await store.settled();
  assert.deepEqual(sentPictures(submits), [], 'the recalled prompt went alone');
  assert.equal(store.rows.size, 0);
});

test('Down after Up returns to the draft: its stored copy stays and it sends with its bytes', async (t) => {
  const { keyDown, press, store, submits } = await recallOverParkedChip(t, 'sess_e3');
  const [stored] = store.rows.values();
  await keyDown('ArrowDown');
  await store.settled();
  assert.equal(store.rows.size, 1);
  await press();
  await store.settled();
  assert.deepEqual(sentPictures(submits), [stored]);
  assert.equal(store.rows.size, 0, 'acknowledged: the copy is gone');
});

/** A text file whose read waits for `land()`, which returns once the composer has taken what the read gave. */
function heldTextFile(name) {
  const gate = Promise.withResolvers();
  const file = new File(['notes for later'], name, { type: 'text/plain' });
  const text = file.text.bind(file);
  let read = null;
  file.text = () => {
    read = gate.promise.then(text);
    return read;
  };
  return {
    file,
    land: () =>
      act(async () => {
        gate.resolve();
        await read;
        await new Promise((resolve) => setImmediate(resolve));
        await new Promise((resolve) => setImmediate(resolve));
      }),
  };
}

test('a file attached after Enter, while the lane loads, drops the waiting send instead of riding on it', async (t) => {
  const { show, input, type, press, pasteFiles, chips, submits } = await mountHeldPane(t);
  await show({ held: 'sess_f1', selected: 'sess_f1' });
  await show({ held: 'sess_f1', selected: 'sess_f2' });
  await type('for f2');
  await press();
  const notes = heldTextFile('notes.txt');
  await pasteFiles([notes.file]);
  // The lane lands first, then the file.
  await show({ held: 'sess_f2', selected: 'sess_f2' });
  await notes.land();
  assert.deepEqual(
    submits.filter((entry) => entry.sentVia === 'host'),
    [],
    'the file was not part of the message pressed'
  );
  assert.equal(input().value, 'for f2', 'the draft stays');
  assert.equal(chips(), 1, 'with the file attached');
});

test('a passage quoted after Enter, while chips are read back, drops the waiting send', async (t) => {
  const { show, press, submits } = await mountHeldPane(t);
  const store = await installParkedStore(t, 'window-quote');
  const { addReplyQuote, replyQuotesFor, resetReplyQuotes } = await import('./reply-quotes.ts');
  t.after(resetReplyQuotes);
  await show({ held: 'sess_q0', selected: 'sess_q0' });
  await store.park('sess_q1', [pictureChip('quote')]);
  const release = store.holdReads();
  await show({ held: 'sess_q1', selected: 'sess_q1' });
  await press();
  await act(async () => addReplyQuote('sess_q1', 'a passage picked after Enter'));
  await release();
  assert.deepEqual(
    submits.filter((entry) => entry.sentVia === 'host'),
    [],
    'the quote was not part of the message pressed'
  );
  assert.deepEqual(replyQuotesFor('sess_q1'), ['a passage picked after Enter'], 'the quote still waits');
});

test('a pane closed during a history walk parks the draft the walk started from, stored copy and all', async (t) => {
  const { close, show, input, press, store, submits } = await recallOverParkedChip(t, 'sess_u1');
  const [stored] = store.rows.values();
  await close();
  await store.settled();
  assert.equal(store.rows.size, 1, 'the copy is kept: the draft is parked');
  await show({ held: 'sess_u1', selected: 'sess_u1' });
  await store.settled();
  assert.equal(input().value, '', 'the draft, not the recalled prompt');
  await press();
  await store.settled();
  assert.deepEqual(sentPictures(submits), [stored], 'it comes back and sends with its bytes');
  assert.equal(store.rows.size, 0);
});

const longPaste = (word) => Array.from({ length: 120 }, (_, line) => `${word} line ${line}`).join('\n');

/** A prompt sent with a pasted-text chip, then a draft of a parked picture, then Up: the pasted prompt is recalled over
 *  the draft. */
async function recallPasteOverParkedChip(t, session) {
  const pane = await mountHeldPane(t);
  const store = await installParkedStore(t, `window-${session}`);
  await pane.show({ held: session, selected: session });
  await pane.pasteText(longPaste('sent'));
  await pane.press();
  await store.settled();
  await pane.show({ held: `${session}-away`, selected: `${session}-away` });
  await store.park(session, [pictureChip(session)]);
  await pane.show({ held: session, selected: session });
  await store.settled();
  await pane.keyDown('ArrowUp');
  assert.ok(document.querySelector('.attachment-card-edit'), 'the recalled prompt shows its pasted chip');
  assert.equal(pane.chips(), 1, 'and only that one');
  assert.equal(store.rows.size, 1, 'the draft it replaced holds its picture, stored');
  return { ...pane, store };
}

const click = (element) =>
  act(async () => element.dispatchEvent(new window.MouseEvent('click', { bubbles: true, cancelable: true })));

test('editing a recalled prompt’s pasted chip is an edit of that prompt: it is what a closed pane parks', async (t) => {
  const { close, show, press, store, submits } = await recallPasteOverParkedChip(t, 'sess_c1');
  await click(document.querySelector('.attachment-card-edit'));
  const editor = document.querySelector('.composer-paste-dialog textarea');
  await act(async () => {
    Object.getOwnPropertyDescriptor(window.HTMLTextAreaElement.prototype, 'value').set.call(
      editor,
      longPaste('edited')
    );
    editor.dispatchEvent(new window.Event('input', { bubbles: true }));
  });
  await act(async () =>
    document
      .querySelector('.composer-paste-dialog form')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await store.settled();
  assert.equal(store.rows.size, 0, 'the walk ended: the draft it replaced is gone with its stored copy');
  await close();
  await show({ held: 'sess_c1', selected: 'sess_c1' });
  await store.settled();
  const before = submits.length;
  await press();
  await store.settled();
  const sent = submits.slice(before).find((entry) => entry.sentVia === 'host');
  assert.ok(sent, 'the edited prompt came back and went');
  assert.deepEqual(
    Object.values(sent.options?.pastedTexts ?? {}).map((paste) => paste.text),
    [longPaste('edited')]
  );
  assert.deepEqual(sentPictures([sent]), []);
});

test('removing a recalled prompt’s chip is an edit of that prompt: it is what a closed pane parks', async (t) => {
  const { close, show, chips, store } = await recallPasteOverParkedChip(t, 'sess_c2');
  await click(document.querySelector('.attachment-card-remove'));
  await store.settled();
  assert.equal(store.rows.size, 0, 'the walk ended: the draft it replaced is gone with its stored copy');
  await close();
  await show({ held: 'sess_c2', selected: 'sess_c2' });
  await store.settled();
  assert.equal(chips(), 0, 'the edited prompt, without the removed chip, not the draft it replaced');
});

test('saving a recalled prompt’s pasted chip unchanged edits nothing: Down still returns to the draft, stored copy and all', async (t) => {
  const { keyDown, press, chips, store, submits } = await recallPasteOverParkedChip(t, 'sess_c3');
  const [stored] = store.rows.values();
  await click(document.querySelector('.attachment-card-edit'));
  await act(async () =>
    document
      .querySelector('.composer-paste-dialog form')
      .dispatchEvent(new window.Event('submit', { bubbles: true, cancelable: true }))
  );
  await store.settled();
  assert.equal(store.rows.size, 1, 'the walk goes on: the draft it replaced keeps its stored copy');
  await keyDown('ArrowDown');
  await store.settled();
  assert.equal(document.querySelector('.attachment-card-edit'), null, 'the pasted prompt is gone');
  assert.equal(chips(), 1, 'the picture draft is back');
  const before = submits.length;
  await press();
  await store.settled();
  assert.deepEqual(sentPictures(submits.slice(before)), [stored], 'and it sends with its bytes');
});
