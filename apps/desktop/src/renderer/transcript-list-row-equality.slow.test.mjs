// A row that is not drawn again shows what drawing it again would show. Two panes hold one conversation in one page of
// Chrome: one leaves a row whose inputs stand (transcript-list-flow-row.tsx), the other draws every mounted row with every
// list of rows. Conversations that change at random, the ways theirs do, are the same markup in both after every change
// and in every frame.
import assert from 'node:assert/strict';
import test from 'node:test';
import { fileURLToPath } from 'node:url';
import puppeteer from 'puppeteer-core';
import { appStyles } from './test-support/app-styles.mjs';
import { build } from './test-support/cached-build.mjs';
import { pageAssets } from './test-support/page-assets.mjs';
import { warmPage } from './test-support/shared-chrome.mjs';
import { installVirtualClock, VIRTUAL_CLOCK_ARGS } from './test-support/virtual-clock.mjs';

const HARNESS = `
  import { memo, useCallback, useLayoutEffect, useMemo, useRef, useSyncExternalStore } from 'react';
  import { flushSync } from 'react-dom';
  import { createRoot } from 'react-dom/client';
  import { setHistoryPositions } from '../../../../packages/protocol-client/src/rows';
  import { setChatTextSize } from './chat-text-size-preference';
  import { ConversationTranscript } from './conversation-pane-transcript';
  import { noteCarried, sharedPrefix } from './list-carry';
  import { MessageUndoProvider } from './message-undo';
  import { SteerContext } from './steer-actions';
  import { SurfaceActiveContext } from './surface-activity';
  import { declareDrawnFromProps } from './transcript-list-row-equality';
  import { transcriptRowHeightStore } from './transcript-row-estimates';
  import { TurnEndWorkContext } from './transcript-status';
  import { TurnLoopContext } from './turn-loop';
  import { useConversationLinkSurfaces } from './use-conversation-link-surfaces';
  import { useConversationRowRenderer } from './use-conversation-row-renderer';
  import { useTranscriptRows } from './use-conversation-rows';
  import { useTranscriptFollow } from './use-transcript-follow';
  import { useTranscriptReveal } from './use-transcript-reveal';

  const nothing = async () => null;
  window.mixdogDesktop = {
    invokeCapability: async () => ({ value: null }), perfLog() {}, previewUndo: () => new Promise(() => {}),
    undoToPoint: () => new Promise(() => {}), abandonUndo: () => new Promise(() => {}),
  };
  // The page learns how tall rows of a kind are from whichever pane measures one first, and would tell the other.
  transcriptRowHeightStore().record = () => false;
  const noop = () => {};
  const steer = { actions: { sendNow() {}, cancel() {}, retry() {} }, draft: { current: null }, canSendNow: true };
  const SESSIONS = { coding: 'sess-own', bot: 'sess_home_lead', room: 'sess_room_abcdef' };

  let state = {
    mode: 'coding', items: [], liveItem: null, pending: [], steer: [], busy: false, spinner: null, commandStatus: null,
    commandBusy: false, thinking: '', optimistic: 0, readOnly: false, transitioning: false, question: '', undo: null,
    devices: false, viewer: null, work: null, historyStart: true, active: true, visit: 0,
  };
  const listeners = new Set();
  const store = {
    subscribe: listener => { listeners.add(listener); return () => listeners.delete(listener); },
    get: () => state,
  };
  const set = next => {
    state = { ...state, ...next };
    flushSync(() => listeners.forEach(listener => listener()));
  };

  const drawn = { kept: 0, always: 0 };
  // The one says it draws from its props alone, as what it wraps does or does not; the other says nothing.
  const Kept = ({ children }) => { drawn.kept += 1; return children; };
  const Always = ({ children }) => { drawn.always += 1; return children; };
  declareDrawnFromProps(Kept);
  const QuestionCard = memo(function QuestionCard({ id }) { return <p className="card">Which one, {id}?</p>; });
  const panes = {};

  function Pane({ name, as: As }) {
    const now = useSyncExternalStore(store.subscribe, store.get);
    const { items, liveItem, busy, commandBusy, readOnly, question } = now;
    const session = SESSIONS[now.mode];
    const agentMode = now.mode !== 'coding';
    const viewport = useRef(null);
    const content = useRef(null);
    const scrollToEndRef = useRef(noop);
    const setAnchorBottomRef = useRef(noop);
    const identity = useRef(session + name);
    const key = session + ':' + name;
    const follow = useTranscriptFollow({ viewport, content, sessionKey: key, scrollToEndRef, setAnchorBottomRef });
    const { transcriptRows, settledTurnKeys } = useTranscriptRows({
      identity: key, sessionKey: key, settledItems: items, settledRowItems: items, failedTurnKeys: [],
      precomputedTurnKeys: null, pendingItems: now.pending, steerItems: now.steer, liveItem, busy, commandBusy,
      commandActivityVisible: commandBusy, commandActivityStartedAt: 0, optimisticActivityStartedAt: now.optimistic,
      room: now.mode === 'room', footerFollowsCards: !agentMode,
    });
    const links = useConversationLinkSurfaces({}, {
      turnChangesSessionId: readOnly ? '' : session, turnChangesBusy: busy, turnChangesRunning: busy, runningTurnKey: '',
    });
    const questionCard = useMemo(() => question ? <QuestionCard id={question} /> : null, [question]);
    const { renderTranscriptRow, turnLoop, turnEndWork } = useConversationRowRenderer({
      snapshot: {
        sessionId: session, busy, spinner: now.spinner, commandStatus: now.commandStatus, commandBusy,
        thinking: now.thinking, toolApproval: question ? { toolCallId: question } : null, items,
      },
      sessionWork: now.work, disclosureScope: session, readOnly, transitioning: now.transitioning, onOpenSettings: noop,
      settledItems: items, settledTurnKeys, optimisticActivityStartedAt: now.optimistic, submit: nothing,
      resumeTurn: nothing, questionCard, agentMode, historyStart: now.historyStart,
    });
    const renderRow = useCallback((row, index, rows) => {
      const node = renderTranscriptRow(row, index, rows);
      return node === null || node === undefined || node === false ? node : <As>{node}</As>;
    }, [As, renderTranscriptRow]);
    const revealed = useTranscriptReveal({
      identity: key, visit: now.visit, enabled: now.active, draft: false, viewport, content,
      hasScrollGesture: follow.hasScrollGesture, pinned: follow.following,
    });
    panes[name] = { follow, viewport };
    return <SurfaceActiveContext.Provider value={now.active}>
      <SteerContext.Provider value={readOnly ? null : steer}>
        <MessageUndoProvider steer={readOnly ? null : steer} sessionId={session} pendingUndo={now.undo} enabled={!readOnly}>
          <section className="conversation" data-pane={name} data-chat-mode={agentMode ? 'agent' : undefined}>
            <TurnLoopContext.Provider value={turnLoop}>
              <TurnEndWorkContext.Provider value={turnEndWork}>
                <ConversationTranscript
                  view={{ viewport, content, follow, setTranscriptAnchorBottomRef: setAnchorBottomRef, scrollToEndRef }}
                  source={{ requestEarlierTranscript: noop, requestLaterTranscript: noop, transcriptHistoryActive: false,
                    transcriptIdentity: identity, activeStreamingTail: liveItem, transcriptHistoryFailed: false,
                    retryTranscriptHistory: noop }}
                  timeline={{ transcriptRows, transcriptRevealed: revealed, transcriptListShown: true,
                    jumpToLatest: noop, shouldAnchorTranscriptBottom: follow.following }}
                  links={links} sessionKey={key} busy={busy} draftMode={false} routeSessionId={session}
                  activeProjectPath="" transitioning={now.transitioning} pendingPromptCount={now.pending.length}
                  visibleWarmPaintHandoff={false} project="C:/work" multiDevice={now.devices} viewerDevice={now.viewer}
                  renderRow={renderRow} itemCount={items.length} agentMode={agentMode} />
              </TurnEndWorkContext.Provider>
            </TurnLoopContext.Provider>
          </section>
        </MessageUndoProvider>
      </SteerContext.Provider>
    </SurfaceActiveContext.Provider>;
  }

  /** What the rows of a pane are, less its own name, those React gives its ids, and how a bot's face stands: the page
   *  moves one face at a time. */
  const markup = name => {
    const names = new Map();
    const space = document.querySelector('[data-pane="' + name + '"] .transcript-virtual-space');
    // Where a row glides to its place (transcript-list-end-glide.ts) is told by the clock, not by how it was drawn.
    const rows = space.outerHTML.replaceAll(':' + name + ':', ':')
      .replace(/(<div class="transcript-virtual-row"[^>]* style=")([^"]*)/g, (_, tag, style) =>
        tag + style.replace(/ ?(will-change|transform|clip-path): [^;]*;/g, '').trim())
      .replace(/<svg class="mx-av"[^>]*data-look="([^"]*)"[^>]*>.*?<\\/svg>/g, '<face $1>');
    return rows.replace(/_r_[0-9a-z]+_|«r[0-9a-z]+»|:r[0-9a-z]+:/g, id => {
      if (!names.has(id)) names.set(id, 'id' + names.size);
      return names.get(id);
    });
  };

  function randomOf(seed) {
    let at = seed;
    const next = () => {
      at = (Math.imul(at, 1664525) + 1013904223) >>> 0;
      return at / 0x100000000;
    };
    const int = count => Math.floor(next() * count);
    return { next, int, pick: list => list[int(list.length)], chance: odds => next() < odds };
  }

  const DAY = 86_400_000;
  const AGENTS = ['agent-a', 'agent-b', 'agent-c'];
  const WORDS = 'the list of rows stands where it stood and only what changed in it is drawn again for the reader '.split(' ');

  /** One conversation, changed a step at a time. Each step answers what it did. */
  function conversationOf(random, mode) {
    let serial = 0;
    let at = 1_700_000_000_000;
    let turnStart = at;
    const sends = [];
    const id = kind => kind + ++serial;
    const later = () => (at += 1_000 + random.int(90_000) + (random.chance(0.05) ? DAY : 0));
    const words = count => Array.from({ length: count }, () => random.pick(WORDS)).join(' ');
    const text = () => random.chance(0.15)
      ? '# ' + words(3) + '\\n\\n- ' + words(4) + '\\n- ' + words(3) + '\\n\\n\\x60\\x60\\x60js\\nconst a = 1;\\n\\x60\\x60\\x60'
      : words(3 + random.int(40));
    const prompt = extra => {
      const key = id('u');
      const item = { id: key, kind: 'user', text: words(2 + random.int(20)), at: later(), checkpointId: 'c' + key, ...extra };
      return random.chance(0.9) ? setHistoryPositions(item, 'pos-' + key, 'pos-' + key) : item;
    };
    const reply = () => ({ id: id('a'), kind: 'assistant', text: text(), at: later() });
    const tool = extra => {
      const name = random.pick(['read', 'edit', 'shell', 'grep']);
      const args = name === 'shell' ? { command: 'npm test' } : { path: 'src/part-' + random.int(5) + '.ts' };
      return { id: id('t'), callId: 'call-' + serial, kind: 'tool', name, args, startedAt: later(), ...extra };
    };
    const answered = item => ({ ...item, provisional: undefined, completedAt: later(),
      ...(random.chance(0.15) ? { result: 'refused', isError: true } : { result: words(3) }) });
    const send = () => {
      const sessionId = random.pick(AGENTS);
      const sendId = id('send');
      sends.push([sessionId, sendId]);
      return tool({ name: 'session', args: { action: 'send', session_id: sessionId, prompt: 'x' },
        result: JSON.stringify({ accepted: true, sendId }), completedAt: later() });
    };
    const report = () => {
      const [sessionId, sendId] = sends.length ? random.pick(sends) : [random.pick(AGENTS), undefined];
      const status = random.pick(['working', 'started', 'blocked', 'completed', 'failed']);
      return { id: id('n'), kind: 'notice', text: 'report ' + words(4), at: later(),
        routine: { kind: 'task', status, sessionId, ...(sendId ? { sendId } : {}),
          ...(status === 'working' ? { line: words(3) } : {}) } };
    };
    const speech = () => ({ id: id('n'), kind: 'notice', text: text(), at: later(),
      room: { kind: 'speech', speaker: random.pick(AGENTS), name: 'Bot ' + random.int(3) } });
    const typing = () => ({ id: 'typing', kind: 'notice', text: '',
      room: { kind: 'typing', speaker: random.pick([...AGENTS, '']), name: 'Bot', deciding: random.chance(0.4) } });
    const ask = () => tool({ name: 'ask_user', args: { questions: [{ question: 'Which one?', options: [{ label: 'a' }] }] } });
    const turn = () => {
      const rows = [prompt()];
      for (let round = random.int(5); round >= 0; round -= 1) {
        rows.push(reply(), ...Array.from({ length: 1 + random.int(3) }, () => answered(tool())));
      }
      if (random.chance(0.2)) rows.push(send(), report());
      if (mode === 'room') rows.push(speech(), speech());
      rows.push(reply(), end());
      return rows;
    };
    const end = () => ({ id: id('d'), kind: 'turndone', at: later(), completedAt: at, startedAt: turnStart, elapsedMs: at - turnStart,
      status: random.pick(['completed', 'completed', 'completed', 'cancelled', 'failed']),
      ...(random.chance(0.8) ? { loopStartedAt: turnStart } : {}), ...(random.chance(0.5) ? { loopSettledAt: at } : {}) });
    const withRows = (items, next) => {
      if (random.chance(0.85)) noteCarried(next, items, sharedPrefix(next, items));
      return { items: next };
    };
    const append = (...rows) => withRows(state.items, [...state.items.filter(item => item.id !== 'typing'), ...rows]);
    const replaced = (index, item) => withRows(state.items, state.items.with(index, item));
    const settledLive = () => state.liveItem ? [{ ...state.liveItem, id: id('a'), streaming: undefined }] : [];
    const running = items => items.findLastIndex(item => item.kind === 'tool' && item.completedAt === undefined);
    const STEPS = {
      'text streams in': () => state.liveItem
        ? { liveItem: { ...state.liveItem, text: state.liveItem.text + ' ' + words(1 + random.int(12)) } }
        : { busy: true, spinner: state.spinner ?? { startedAt: later(), mode: 'thinking' },
            liveItem: { id: 'live' + ++serial, kind: 'assistant', text: words(4), at: later(), streaming: true } },
      'a call starts': () => ({ ...append(...settledLive(), random.chance(0.85) ? tool({ provisional: random.chance(0.3) }) : ask()),
        liveItem: null, busy: true }),
      'a call is answered': () => {
        const index = running(state.items);
        return index < 0 ? append(answered(tool())) : { ...replaced(index, answered(state.items[index])), question: '' };
      },
      'a call is withdrawn': () => state.items.at(-1)?.provisional ? withRows(state.items, state.items.slice(0, -1)) : null,
      'a question is asked': () => {
        const index = state.items.findLastIndex(item => item.name === 'ask_user' && item.completedAt === undefined);
        return { question: state.question || index < 0 ? '' : state.items[index].callId };
      },
      'a prompt is sent': () => {
        turnStart = later();
        return { ...append(...settledLive(), prompt()), liveItem: null, busy: true, pending: [],
          spinner: { startedAt: turnStart, mode: 'thinking' }, optimistic: 0 };
      },
      'a message waits': () => random.chance(0.5)
        ? { steer: state.steer.length ? state.steer.slice(1) : [prompt({ pending: true, steer: random.pick(['pending', 'sending', 'failed']) })] }
        : { pending: state.pending.length ? [] : [prompt({ pending: true })], optimistic: state.pending.length ? 0 : later() },
      'the turn ends': () => ({ ...append(...settledLive(), ...(random.chance(0.8) ? [reply()] : []), end()), liveItem: null,
        busy: false, spinner: null, thinking: '', question: '' }),
      'work is handed off': () => append(...settledLive(), random.chance(0.6) ? send() : report()),
      'a member speaks': () => mode === 'room' ? append(random.chance(0.6) ? speech() : typing()) : append(reply()),
      'a report turns out': () => {
        const index = state.items.findLastIndex(item => item.routine);
        if (index < 0) return null;
        const item = state.items[index];
        return replaced(index, { ...item, routine: { ...item.routine, status: random.pick(['completed', 'blocked', 'failed']) } });
      },
      'older rows are loaded': () => withRows([], [...turn(), ...turn(), ...state.items]),
      'the oldest rows are let go': () => withRows([], state.items.slice(random.int(Math.ceil(state.items.length / 3)))),
      'a row leaves': () => withRows(state.items, state.items.toSpliced(random.int(state.items.length), 1)),
      'a row comes between': () => withRows(state.items, state.items.toSpliced(random.int(state.items.length), 0,
        random.chance(0.5) ? reply() : answered(tool()))),
      'an old row changes': () => {
        const index = random.int(state.items.length);
        const item = state.items[index];
        const next = item.kind === 'tool' ? answered(item) : { ...item, text: words(5), at: later() - random.int(3) * DAY };
        return replaced(index, item.kind === 'user' ? setHistoryPositions(next, 'pos-' + item.id, random.pick(['', 'pos-' + item.id])) : next);
      },
      'the conversation is compacted': () => append(...settledLive(), { id: id('s'), kind: 'statusdone', status: 'compacted', at: later() }),
      'the spinner moves on': () => ({ spinner: state.busy ? { startedAt: turnStart, mode: random.pick(['thinking', 'tool-use', 'responding']),
        outputTokens: random.int(9_000) } : null, thinking: random.chance(0.3) ? words(4) : '' }),
      'a command runs': () => ({ commandBusy: !state.commandBusy, commandStatus: state.commandBusy ? null : { label: 'Compacting', startedAt: later() } }),
      'it is read alone': () => ({ readOnly: !state.readOnly }),
      'it goes on elsewhere': () => ({ transitioning: !state.transitioning }),
      'an undo runs': () => ({ undo: state.undo ? null : { opId: id('op'), phase: random.pick(['preparing', 'cut']), mode: 'both' } }),
      'an undo has cut': () => {
        const cut = random.pick(state.items);
        return { undo: state.undo ? null : { opId: id('op'), phase: 'committed', mode: 'both', receipt: {
          outcome: { kind: 'committed' }, removedTurns: 2, revertedFiles: random.int(3), cutPosition: { afterItemId: cut?.id } } } };
      },
      'another device joins': () => ({ devices: !state.devices, viewer: random.pick([null, 'phone']) }),
      'work goes on behind it': () => ({ work: state.work ? null : { agents: 1 + random.int(2), shells: random.int(2), waiting: true } }),
      'the history begins here': () => ({ historyStart: !state.historyStart }),
    };
    return {
      open(turns) { return { items: Array.from({ length: turns }, turn).flat() }; },
      steps: Object.keys(STEPS),
      step(name) { return STEPS[name](); },
    };
  }

  const frame = () => new Promise(resolve => requestAnimationFrame(() => setTimeout(resolve)));
  const both = act => { act('kept'); act('always'); };
  const viewOf = name => panes[name].viewport.current;
  const HANDS = {
    'the reader scrolls': random => {
      const by = (random.next() - 0.5) * 2_400;
      both(name => { panes[name].follow.pause(); viewOf(name).scrollTop += by; });
    },
    'the reader goes to the end': () => flushSync(() => both(name => panes[name].follow.resume())),
    'a card is opened or shut': random => {
      const cards = name => [...viewOf(name).querySelectorAll('.transcript-virtual-row button[aria-expanded]:not([aria-haspopup])')];
      const [one, other] = [cards('kept'), cards('always')];
      if (!one.length) return;
      const index = random.int(one.length);
      const open = one[index].getAttribute('aria-expanded');
      // The line of a turn's work opens in both at once, and each pane keeps the place of the line pressed in it.
      if (one[index].closest('.turn-work')) {
        flushSync(() => { one[index].click(); other[index]?.click(); });
        return;
      }
      flushSync(() => one[index].click());
      // What the page keeps for the session opens in both panes at once.
      if (other[index]?.isConnected && other[index].getAttribute('aria-expanded') === open) flushSync(() => other[index].click());
    },
    'the text takes another size': random => setChatTextSize(random.pick(['small', 'default', 'large'])),
    'the skin changes': random => { document.documentElement.dataset.theme = random.pick(['light', 'dark']); },
    'the pane is hidden': () => set({ active: false }),
    'the pane is shown again': () => set({ active: true, visit: state.visit + 1 }),
    'time passes': async () => { for (let left = 20; left > 0; left -= 1) await frame(); },
  };

  window.fixture = {
    async run({ mode, seed, steps }) {
      const random = randomOf(seed);
      const conversation = conversationOf(random, mode);
      state = { ...state, mode, ...conversation.open(6) };
      flushSync(() => createRoot(document.getElementById('root')).render(<>
        <Pane name="kept" as={Kept} /><Pane name="always" as={Always} />
      </>));
      const done = ['opened'];
      const compare = when => {
        const [kept, always] = [markup('kept'), markup('always')];
        if (kept === always) return null;
        let from = 0;
        while (kept[from] === always[from]) from += 1;
        const around = text => text.slice(Math.max(0, from - 260), from + 200);
        return { steps: done.slice(-6), when, kept: around(kept), always: around(always) };
      };
      for (let left = 30; left > 0; left -= 1) await frame();
      drawn.kept = 0;
      drawn.always = 0;
      const names = [...conversation.steps, ...Object.keys(HANDS)];
      let rows = 0;
      for (let step = 0; step < steps; step += 1) {
        // Most of a conversation is text and calls coming in.
        const name = !state.active ? 'the pane is shown again'
          : random.chance(0.4) ? random.pick(['text streams in', 'text streams in', 'a call starts', 'a call is answered'])
          : random.pick(names);
        done.push(name);
        if (HANDS[name]) await HANDS[name](random);
        else if (state.items.length || name === 'older rows are loaded') {
          const next = conversation.step(name);
          if (next) set(next);
        }
        const apart = compare('in the commit');
        if (apart) return { step, apart };
        for (let left = random.pick([0, 1, 1, 2, 8]); left > 0; left -= 1) {
          await frame();
          const later = compare('some frames on');
          if (later) return { step, apart: later };
        }
        rows = Math.max(rows, document.querySelectorAll('[data-pane="kept"] .transcript-virtual-row').length);
      }
      return { step: steps, apart: null, rows, drawn };
    },
  };
`;

const inert = {
  name: 'worker-stub',
  setup(builder) {
    builder.onResolve({ filter: /\?worker$/ }, (args) => ({ path: args.path, namespace: 'worker-stub' }));
    builder.onLoad({ filter: /.*/, namespace: 'worker-stub' }, () => ({
      contents: 'export default class {};',
      loader: 'js',
    }));
    builder.onResolve({ filter: /.*/ }, (args) =>
      args.kind === 'dynamic-import' && !/^\.\/(markdown-ast|MarkdownBody)$/.test(args.path)
        ? { path: args.path, external: true }
        : null
    );
  },
};
const asData = Object.fromEntries(['.woff', '.woff2', '.ttf', '.svg', '.png', '.jpg'].map((type) => [type, 'dataurl']));

let built;
const bundle = () =>
  (built ??= Promise.all([
    build({
      stdin: { contents: HARNESS, loader: 'jsx', resolveDir: fileURLToPath(new URL('.', import.meta.url)) },
      outfile: 'transcript-list-row-equality.js',
      bundle: true,
      write: false,
      format: 'iife',
      jsx: 'automatic',
      logLevel: 'silent',
      define: { 'process.env.NODE_ENV': '"production"', 'import.meta.url': '"http://localhost/renderer/"' },
      loader: asData,
      plugins: [inert],
    }),
    appStyles(),
  ]).then(([{ outputFiles }, styles]) =>
    pageAssets(
      outputFiles.find((file) => file.path.endsWith('.js')).text,
      [styles, ...outputFiles.filter((file) => file.path.endsWith('.css')).map((file) => file.text)].join('\n')
    )
  ));
const launch = (options) => puppeteer.launch({ ...options, args: [...(options.args ?? []), ...VIRTUAL_CLOCK_ARGS] });

const RUNS = [
  { mode: 'coding', seeds: [3, 17, 404, 2026], steps: 260 },
  { mode: 'bot', seeds: [5], steps: 140 },
  { mode: 'room', seeds: [9], steps: 140 },
];
for (const { mode, seeds, steps } of RUNS) {
  for (const seed of seeds) {
    test(`rows left undrawn are the rows drawn again, in a ${mode} conversation that changes at random (${seed})`, async (t) => {
      const page = await warmPage(t, { launch });
      const errors = [];
      page.on('pageerror', (error) => errors.push(String(error.stack ?? error)));
      await page.setViewport({ width: 1300, height: 560 });
      await page.setContent(
        '<!doctype html><html><head><style>html,body{height:100%;margin:0}#root{display:flex;height:100vh}.conversation{width:650px;height:100vh}</style></head><body><div id="root"></div></body></html>'
      );
      await installVirtualClock(page);
      await (await bundle())(page);
      const got = await page.evaluate((run) => window.fixture.run(run), { mode, seed, steps });
      assert.deepEqual(errors, []);
      assert.equal(got.apart, null, `step ${got.step}: ${JSON.stringify(got.apart, null, 1)}`);
      t.diagnostic(`${got.rows} rows mounted, drawn ${got.drawn.kept} times for ${got.drawn.always}`);
      if (mode === 'coding') {
        assert.ok(
          got.drawn.kept * 3 < got.drawn.always,
          `drawn ${got.drawn.kept} times, ${got.drawn.always} without it`
        );
      }
    });
  }
}
