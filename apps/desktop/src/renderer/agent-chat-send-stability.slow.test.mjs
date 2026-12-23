import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import { build } from './test-support/cached-build.mjs';
import { launchSwitchBrowser, openSwitchPage, paneFrames } from './test-support/session-switch-rig.mjs';
import { freshPage } from './test-support/shared-chrome.mjs';

const resolveDir = fileURLToPath(new URL('.', import.meta.url));
const loader = { '.woff': 'dataurl', '.woff2': 'dataurl', '.ttf': 'dataurl', '.svg': 'dataurl' };

const HARNESS = `
  import { useLayoutEffect, useRef, useState } from 'react';
  import { createRoot } from 'react-dom/client';
  import { TranscriptList } from './TranscriptList';
  import { TranscriptRow } from './transcript-row';
  import { AgentChatRow, AgentTypingRow } from './agent-chat-row';
  import { agentChatPlace } from './agent-chat-place';
  import { useTranscriptFollow } from './use-transcript-follow';
  import { appendLiveTranscriptRows, projectSettledTranscriptRows } from './transcript-rows';
  import { transcriptTurnKeys } from './renderer-logic.mjs';
  import { useConversationSteering } from './use-conversation-steering';
  import { useConversationComposerActions } from './conversation-support';
  import { useConversationOptimisticPromptRelease } from './use-conversation-optimistic-prompts';
  import { defaultAgentAvatar } from '../shared/core-src/runtime/shared/agent-avatar.mjs';

  const SESSION = 'sess_home_fixture';
  const BOT = { id: 'fixture', name: 'Fixture', avatar: defaultAgentAvatar('fixture') };
  // The earlier exchange was yesterday: today's first message opens a day.
  const yesterday = Date.now() - 86_400_000;
  const body = (n) => 'Reply paragraph ' + n + ' with enough words to wrap across a few lines of the chat column, so rows have real, uneven heights.';
  const history = Array.from({ length: 12 }, (_, index) => index % 2
    ? { kind: 'assistant', id: 'h' + index, at: yesterday + index * 1000, text: body(index) + '\\n\\n' + body(index + 100) }
    : { kind: 'user', id: 'h' + index, at: yesterday + index * 1000, text: 'Earlier message ' + index });
  // 'queued': the bot is still answering a message sent seconds ago when the
  // next one is sent; it waits behind that turn.
  const queuedScenario = window.SCENARIO === 'queued';
  const running = { kind: 'user', id: 'running', at: Date.now() - 2000, text: 'The message the bot is answering' };
  const initial = queuedScenario ? [...history, running] : history;
  const root = createRoot(document.getElementById('root'));
  const promoted = { current: false };

  function renderRow(row, index, rows) {
    if (row._tag === 'TurnGap') return <div className="transcript-turn-gap" aria-hidden="true" />;
    if (row._tag === 'Thinking') return <AgentTypingRow member={BOT} lead />;
    const place = agentChatPlace(rows, index);
    return <AgentChatRow place={place} member={place?.side === 'agent' ? BOT : null}>
      <TranscriptRow item={row.item} disclosureScope={SESSION} attachedUser={row.attachedUser} />
    </AgentChatRow>;
  }
  function Harness() {
    const [settledItems, setSettledItems] = useState(initial);
    const [optimisticPrompts, setOptimisticPrompts] = useState([]);
    const [busy, setBusy] = useState(queuedScenario);
    const [queued, setQueued] = useState([]);
    const viewport = useRef(null), content = useRef(null);
    const scrollToEndRef = useRef(() => {}), setAnchorBottomRef = useRef(() => {});
    const follow = useTranscriptFollow({ viewport, content, sessionKey: SESSION, scrollToEndRef, setAnchorBottomRef });
    const armRef = useRef(follow.arm);
    armRef.current = follow.arm;
    const armFollowOnSubmitRef = useRef({ current: () => armRef.current() }).current;
    // The core. Idle: publishes the durable row, stamped with its own receipt
    // time, with the turn's start. Queued: publishes the queue entry, the
    // running turn's reply, then the drained row.
    const hostRef = useRef({
      invokeResult: (action) => action(),
      submit: async (content, options) => {
        await new Promise((resolve) => setTimeout(resolve, 120));
        const durable = () => ({ kind: 'user', id: options.id, at: Date.now(), text: String(content) });
        if (!queuedScenario) {
          // The row and the turn's start are one state.
          setTimeout(() => {
            setBusy(true);
            setSettledItems((items) => [...items, durable()]);
          }, 200);
          return true;
        }
        setQueued([{ id: options.id, text: String(content), submittedAt: Date.now() }]);
        setTimeout(() => {
          setSettledItems((items) => [...items, { kind: 'assistant', id: 'reply', at: Date.now(), text: body(1) }]);
          setTimeout(() => {
            setQueued([]);
            setSettledItems((items) => [...items, durable()]);
          }, 200);
        }, 300);
        return true;
      },
    });
    const refs = useRef({
      draftMode: { current: false }, goal: { current: null }, scope: { current: SESSION },
      queued: { current: queuedScenario }, route: { current: SESSION },
      suppress: { current: false },
    }).current;
    const { composerSubmit } = useConversationComposerActions({
      armFollowOnSubmitRef,
      composerActions: hostRef, draftModeRef: refs.draftMode, goalSubmission: refs.goal, goalSubmitScopeRef: refs.scope,
      queuedBehindTurnAtSubmit: refs.queued, routeSessionIdRef: refs.route, setOptimisticPrompts,
      suppressDraftSubmitPaintHandoff: refs.suppress,
    });
    useConversationOptimisticPromptRelease({
      transcriptSessionKey: SESSION, promotedOwnDraft: promoted, settledItems, optimisticPrompts, queued,
      setOptimisticPrompts,
    });
    useLayoutEffect(() => {
      window.sendPrompt = (text) => composerSubmit(text, { id: 'sent-1', submittedAt: Date.now() });
    });
    const { steerItems, transcriptPendingPromptItems: pendingItems } =
      useConversationSteering(optimisticPrompts, settledItems, queued);
    const settled = projectSettledTranscriptRows({
      sessionKey: SESSION, items: settledItems, turnKeys: transcriptTurnKeys(settledItems), failedTurns: new Set(),
    });
    const rows = appendLiveTranscriptRows({
      sessionKey: SESSION, settled, pendingItems, steerItems, liveItem: null,
      thinking: busy || pendingItems.length > 0, turnRunning: busy,
    });
    return <section className="conversation" data-chat-mode="agent">
      <div className="transcript-shell">
        <div className="transcript" ref={viewport} onScroll={follow.handleScroll} onWheel={follow.handleWheel}>
          <div className="thread">
            <TranscriptList sessionKey={SESSION} rows={rows} viewport={viewport} content={content}
              shouldAnchorBottom={follow.following}
              scrollToEndRef={scrollToEndRef} setAnchorBottomRef={setAnchorBottomRef}
              markProgrammaticScroll={follow.markProgrammaticScroll} hasScrollGesture={follow.hasScrollGesture}
              hasTouchScroll={follow.holdsScrollCorrections} touchHoldsCorrections={follow.touchHoldsCorrections}
              onSelectionAutoScroll={follow.handleSelectionAutoScroll} renderRow={renderRow} surface="agent" />
          </div>
        </div>
      </div>
    </section>;
  }
  window.mountFixture = () => root.render(<Harness />);

  const rect = (element) => {
    if (!element) return null;
    const box = element.getBoundingClientRect();
    return { top: box.top, height: box.height };
  };
  // Every painted frame: the sent row, the last history row and the
  // transcript's distance from its end.
  window.sampleFrames = (frames) => new Promise((resolve) => {
    const out = [];
    const step = () => {
      const view = document.querySelector('.transcript');
      const sent = document.querySelector('[data-timeline-key="' + SESSION + ':sent-1"]');
      out.push({
        row: rect(sent),
        rowTimed: Boolean(sent && sent.querySelector('.message-user-foot > .message-time')),
        last: rect(document.querySelector('[data-timeline-key="' + SESSION + ':h11"]')),
        earlierTimed: Boolean(document.querySelector('[data-timeline-key="' + SESSION + ':running"] .message-user-foot > .message-time')),
        gap: view.scrollHeight - view.clientHeight - view.scrollTop,
      });
      if (out.length >= frames) resolve(out);
      else requestAnimationFrame(step);
    };
    requestAnimationFrame(step);
  });
`;

let built = null;
const buildFixture = () =>
  (built ??= Promise.all([
    build({
      stdin: { resolveDir, loader: 'tsx', contents: HARNESS },
      outfile: 'agent-chat-send-stability.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      loader,
      plugins: [
        {
          name: 'worker-stub',
          setup(builder) {
            // The editor and markdown workers are not part of a sent bubble.
            builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
            builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
              contents: 'export default class {};',
              loader: 'js',
            }));
          },
        },
      ],
    }),
    build({
      stdin: {
        resolveDir,
        loader: 'css',
        contents:
          '@import "./font-faces.css"; @import "./ui/tokens.css"; @import "./styles.css"; @import "./desktop.css";',
      },
      outfile: 'agent-chat-send-stability.css',
      bundle: true,
      write: false,
      loader,
    }),
  ]));

/** Mounts the fixture for `scenario` in real Chrome and samples every
 *  painted frame across one send. */
async function sendFrames(t, scenario) {
  const [bundle, styles] = await buildFixture();
  const page = await freshPage(t);
  const errors = [];
  page.on('pageerror', (error) => errors.push(error.stack.split('\n').slice(0, 4).join(' <- ')));
  await page.setViewport({ width: 1100, height: 700 });
  await page.setContent(
    '<!doctype html><html><head></head><body><div class="app-shell"><div class="desktop-body"><main class="workspace"><div id="root" style="display:contents"></div></main></div></div></body></html>'
  );
  await page.addStyleTag({ content: styles.outputFiles[0].text });
  // The chat rows' own stylesheet (agent-chat.css) comes with their module.
  const chatCss = bundle.outputFiles.find((file) => file.path.endsWith('.css'));
  if (chatCss) await page.addStyleTag({ content: chatCss.text });
  await page.evaluate((name) => {
    window.SCENARIO = name;
  }, scenario);
  await page.addScriptTag({ content: bundle.outputFiles.find((file) => file.path.endsWith('.js')).text });
  await page.evaluate(() => window.mountFixture());
  await page.waitForSelector('[data-timeline-key="sess_home_fixture:h11"]', { timeout: 10_000 }).catch((error) => {
    throw new Error(errors.join('\n') || error.message);
  });
  await new Promise((resolve) => setTimeout(resolve, 600));

  const frames = await page.evaluate(async () => {
    const sampling = window.sampleFrames(90);
    window.sendPrompt('hello bot');
    return sampling;
  });
  assert.deepEqual(errors, []);
  return frames;
}

test('bot chat: the sent bubble lands at its final height; the durable row moves nothing', async (t) => {
  const frames = await sendFrames(t, 'idle');
  const landed = frames.findIndex((frame) => frame.row);
  assert.ok(landed >= 0, 'the sent bubble reaches the screen');
  // From the landing frame on nothing moves: not the bubble's height, not the
  // history above it, through the acknowledgement and the durable row's arrival.
  const resting = frames[landed];
  for (const [index, frame] of frames.slice(landed).entries()) {
    assert.ok(
      Math.abs(frame.row.height - resting.row.height) <= 1,
      `the sent row changed height by ${frame.row.height - resting.row.height}px at frame ${landed + index}`
    );
    assert.ok(
      Math.abs(frame.last.top - resting.last.top) <= 1,
      `the history moved ${frame.last.top - resting.last.top}px at frame ${landed + index}`
    );
    assert.ok(Math.abs(frame.gap) <= 1, `the chat stays at its end (${frame.gap})`);
  }
});

test('bot chat: a message queued behind the running turn leaves the bubble before it as it is', async (t) => {
  const frames = await sendFrames(t, 'queued');
  const landed = frames.findIndex((frame) => frame.row);
  assert.ok(landed >= 0, 'the queued bubble reaches the screen');
  // The bubble the bot is answering keeps its time line through the send, the
  // reply landing under it and the queued message's durable row; the queued
  // bubble carries its own from its first frame, as its durable row will.
  for (const [index, frame] of frames.entries()) {
    assert.ok(frame.earlierTimed, `the earlier bubble lost its time line at frame ${index}`);
    if (index >= landed) assert.ok(frame.rowTimed, `the queued bubble has no time line at frame ${index}`);
    assert.ok(Math.abs(frame.gap) <= 1, `the chat stays at its end (${frame.gap})`);
  }
});

// What comes after the send, over the real workspace: the bot's words, the turn's end, the next words.
let workspace;
test.after(() => workspace?.close());

/** A bot's chat, or a room, at the followed end of `session` with a turn just begun and its typing bubble shown.
 *  `window.chat` is what the core says next, each call one frame of its own. */
async function answering(t, session = 'sess_home_bench') {
  workspace ??= await launchSwitchBrowser({ virtualTime: true });
  const p = await openSwitchPage(workspace, { virtualTime: true });
  t.after(async () => {
    const { errors } = p;
    await p.close();
    assert.deepEqual(errors, []);
  });
  await p.act((id) => {
    const { core, ws } = window.rig;
    const at = Date.now();
    const reply = (key, text, ext) => ({ type: 'agentMessage', id: key, text, meta: { at, ext } });
    const call = (key, name, input, output) => ({
      type: 'toolCall',
      id: key,
      name,
      input,
      output,
      run: { callId: key },
      meta: { status: output ? 'completed' : 'inProgress' },
    });
    const speech = (key, text, time = at) => ({
      type: 'roomRow',
      id: key,
      room: { kind: 'speech', speaker: 'alpha', name: 'Alpha' },
      text,
      meta: { at: time },
    });
    const typing = (key) => {
      const room = { kind: 'typing', speaker: 'alpha', name: 'Alpha' };
      return [
        'thread/roomView/updated',
        { value: { busy: true, typing: { kind: 'notice', id: key, text: '…', room } } },
      ];
    };
    const waiting = { id: 'waiting', text: 'One more thing', at };
    window.chat = {
      streams: (text) => core.stream(id, text, undefined, 'r13'),
      says: (key, text) => core.record(id, key, [reply(key, text)]),
      /** A call and the message after it, in one frame. */
      worksAndSays: (key, text) => core.record(id, key, [call(`${key}-call`, 'read', {}, 'ok'), reply(key, text)]),
      answers: (text) => core.record(id, 'r13', [reply('r13', text, { turnFinal: true })]),
      ends() {
        core.record(
          id,
          'e13',
          [
            {
              type: 'turnEnd',
              id: 'e13',
              status: 'done',
              elapsedMs: 4000,
              finalAssistantId: 'r13',
              checkpointId: `${id}-u13`,
              meta: { at },
            },
          ],
          ['turn/completed', { turnId: 'turn13' }]
        );
        core.runtime(id, { busy: false });
      },
      handsOff(done) {
        const output = done ? JSON.stringify({ session_id: 'sess_task_9', title: 'Fence fix' }) : undefined;
        core.record(id, 'handed', [call('handed', 'session', { action: 'create', prompt: 'Fix the fence' }, output)]);
      },
      speaks: (key, text, next) => core.record(id, key, [speech(key, text)], typing(next)),
      /** The reader's next message waits behind the running turn; the turn takes it in, or the next one starts with it. */
      waits: () => core.queue(id, [waiting]),
      takesIn: () =>
        core.record(
          id,
          'taken',
          [
            {
              type: 'userMessage',
              id: 'taken',
              clientSubmissionId: waiting.id,
              content: [{ type: 'text', text: waiting.text }],
              meta: { at, source: 'steering' },
            },
          ],
          ['thread/queue/changed', { queued: [] }]
        ),
      startsNext() {
        core.queue(id, []);
        core.prompt(id, waiting);
      },
    };
    if (id.startsWith('sess_room_')) {
      for (let n = 1; n <= 12; n += 1)
        core.record(id, `s${n}`, [speech(`s${n}`, `Word ${n}.`, at - (13 - n) * 600_000)]);
      ws.open(ws.session(id));
      core.tell(id, typing('typing-1'));
    } else {
      core.seed(id, 12);
      ws.open(ws.session(id));
      core.prompt(id, { id: 'sent-13', text: 'Go on', at });
    }
  }, session);
  const [rest] = await p.act(() => {});
  assert.ok(await p.run(() => Boolean(document.querySelector('.mx-chat-typing'))), 'the typing bubble is shown');
  /** How far the rows that stood in view at `rest` went up over `count` frames (`frames`), none of them ever coming
   *  down. */
  const raised = async (act, at = {}, count = 60) => {
    const frames = paneFrames(await p.frames(act, { count, at }));
    let last = rest;
    for (const [index, view] of frames.entries()) {
      assert.ok(view.following && Math.abs(view.gap) <= 1, `frame ${index + 1} is at the end (${view.gap}px off)`);
      for (const [row, top] of Object.entries(view.offsets)) {
        if (row.includes(':thinking:')) continue;
        const by = top - (last.offsets[row] ?? top);
        assert.ok(by <= 0.5, `${row} came down ${by.toFixed(1)}px in frame ${index + 1}`);
      }
      last = view;
    }
    const stood = Object.keys(last.offsets).find((row) => !row.includes(':thinking:') && row in rest.offsets);
    assert.ok(stood, 'a row of the start is still in view');
    return { up: rest.offsets[stood] - last.offsets[stood], frames };
  };
  /** The bubbles whose time is shown, among those from `key` on. */
  const timed = (key) =>
    p.run((from) => {
      const rows = [...document.querySelectorAll('.transcript-virtual-row')];
      const start = rows.findIndex((row) => row.dataset.timelineKey.endsWith(`:${from}`));
      return rows.slice(start).filter((row) => row.querySelector('.mx-chat-time')).length;
    }, key);
  return { p, raised, timed };
}

for (const [when, end] of [
  ['in the frame of the reply', 0],
  ['a frame after it', 1],
  ['three frames after it', 3],
  ['once it has settled', 20],
]) {
  test(`bot chat: the reply takes the typing bubble's place and no row comes down, its turn ending ${when}`, async (t) => {
    const { p, raised } = await answering(t);
    await p.frames(() => window.chat.streams('Do'), { count: 5 });
    const { up } = end
      ? await raised(() => window.chat.answers('Done.'), { [end + 1]: () => window.chat.ends() })
      : await raised(() => {
          window.chat.answers('Done.');
          window.chat.ends();
        });
    assert.ok(up > 0 && up < 40, `the rows went up by what the reply is taller than the typing bubble (${up}px)`);
    assert.equal(await p.run(() => document.querySelectorAll('.mx-chat-typing').length), 0);
  });
}

test('bot chat: several messages in one turn: each takes the time off the one before and no row comes down', async (t) => {
  const { raised, timed } = await answering(t);
  const { up } = await raised(
    () => window.chat.says('m1', 'I read the files.'),
    {
      40: () => window.chat.says('m2', 'Now the checks.'),
      80: () => window.chat.answers('All of them pass.'),
      81: () => window.chat.ends(),
    },
    130
  );
  assert.ok(up > 80, `each message raised the rows (${up}px)`);
  assert.equal(await timed('m1'), 1, 'the last bubble alone shows the time');
});

for (const frames of [2, 4, 8])
  test(`bot chat: a message ${frames} frames after another, which still grows: no row comes down`, async (t) => {
    const { raised, timed } = await answering(t);
    const { up } = await raised(() => window.chat.says('m1', 'I read the files.'), {
      [1 + frames]: () => window.chat.says('m2', 'Now the checks.'),
    });
    assert.ok(up > 80, `both messages raised the rows (${up}px)`);
    assert.equal(await timed('m1'), 1, 'the last bubble alone shows the time');
  });

test('bot chat: a message and a call of its own in one frame: the bubbles never stand apart', async (t) => {
  const { raised } = await answering(t);
  const { frames } = await raised(
    () => window.chat.says('m1', 'I read the files.'),
    { 40: () => window.chat.worksAndSays('m2', 'Now the checks.') },
    90
  );
  const apart = frames
    .filter((view) => 'sess_home_bench:m2' in view.offsets)
    .map((view) => view.offsets['sess_home_bench:m2'] - view.offsets['sess_home_bench:m1']);
  assert.ok(apart.length > 20, 'both bubbles are in view');
  for (const by of apart) assert.ok(Math.abs(by - apart.at(-1)) <= 0.5, `apart by ${apart.join(' ')}`);
});

test('bot chat: a settled reply gains its hand-off line: the line stands right under the bubble from its first frame', async (t) => {
  const { p } = await answering(t);
  await p.act(() => window.chat.handsOff(false));
  await p.act(() => {
    window.chat.answers('I handed it over.');
    window.chat.ends();
  });
  const gaps = await p.run(async () => {
    const out = [];
    window.chat.handsOff(true);
    for (let frame = 0; frame < 30; frame += 1) {
      await new Promise(requestAnimationFrame);
      const block = document.querySelector('.mx-handoff-block');
      const line = block?.closest('.mx-chat-column').querySelector('.mx-chat-line');
      if (block) out.push(block.getBoundingClientRect().top - line.getBoundingClientRect().bottom);
    }
    return out;
  });
  assert.ok(gaps.length > 20, 'the line is shown');
  for (const gap of gaps) assert.ok(Math.abs(gap - gaps.at(-1)) <= 0.5, `under the bubble by ${gaps.join(' ')}`);
});

test('bot chat: the reply of a turn that handed work off lands over its line and no row comes down', async (t) => {
  const { p, raised } = await answering(t);
  await p.frames(() => window.chat.handsOff(false), { count: 10, at: { 5: () => window.chat.handsOff(true) } });
  const { up } = await raised(() => window.chat.answers('I handed it over.'), { 4: () => window.chat.ends() });
  assert.ok(up > 0, `the rows went up (${up}px)`);
  assert.equal(await p.run(() => document.querySelectorAll('.mx-handoff-line').length), 1);
});

for (const [when, before, read] of [
  ['the running turn takes it in', () => {}, () => window.chat.takesIn()],
  [
    'the next turn starts with it',
    () => {
      window.chat.answers('Done.');
      window.chat.ends();
    },
    () => window.chat.startsNext(),
  ],
])
  test(`bot chat: a waiting message turns read as ${when}: its row keeps its height, its bubble above its time, and no row comes down`, async (t) => {
    const { p, raised } = await answering(t);
    await p.act(() => window.chat.waits());
    const sent = () =>
      p.run(() =>
        ['sent-13', 'waiting'].map((key) => {
          const row = document.querySelector(`[data-timeline-key="sess_home_bench:${key}"]`);
          return [
            row.getBoundingClientRect().height,
            row.querySelectorAll('.message-user-foot > .message-time').length,
          ];
        })
      );
    const waited = await sent();
    assert.deepEqual(
      waited.map(([, times]) => times),
      [1, 1],
      'both messages show their time'
    );
    await raised(before, { 40: read }, 100);
    assert.deepEqual(await sent(), waited, 'as tall read as waiting');
  });

test('room: a member speaking twice in a row takes the time off its first bubble and no row comes down', async (t) => {
  const { raised, timed } = await answering(t, 'sess_room_release01');
  const { up } = await raised(
    () => window.chat.speaks('ra', 'I look at it now.', 'typing-2'),
    { 50: () => window.chat.speaks('rb', 'All of it is fine.', 'typing-3') },
    100
  );
  assert.ok(up > 40, `the words raised the rows (${up}px)`);
  assert.equal(await timed('s12'), 1, 'the last bubble alone shows the time');
});
