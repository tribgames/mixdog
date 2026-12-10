import assert from 'node:assert/strict';
import test from 'node:test';

import { createBrowserCommandQueue } from './command-queue.ts';
import { PAGE_CLOSED_WAITING, USER_CHANGED_PAGE, USER_STILL_USING } from './command-queue-local-input.ts';
import { READ_ONLY_ACTIONS } from './host-types.ts';

function takeoverFixture(run, options = {}) {
  return createBrowserCommandQueue({
    chains: new Map(),
    pendingReads: new Map(),
    sessionId: (command) => command.session_id || 'owner',
    backgroundEntryByPageId: () => null,
    run,
    bounded: async (work, _timeout, _label, signal) => {
      signal.throwIfAborted();
      let abort;
      try {
        return await Promise.race([
          work,
          new Promise((_, reject) => {
            abort = () => reject(signal.reason);
            signal.addEventListener('abort', abort, { once: true });
          }),
        ]);
      } finally {
        signal.removeEventListener('abort', abort);
      }
    },
    readOnlyActions: new Set(['snapshot']),
    commandTimeoutMs: 42_000,
    ...options,
  });
}

test('snapshots serialize on their page without delaying independent background pages', async () => {
  const started = [];
  let releaseFirst;
  const firstSnapshot = new Promise((resolve) => {
    releaseFirst = resolve;
  });
  const queue = takeoverFixture(
    async (command) => {
      started.push(`${command.tab}:${command.query}`);
      if (command.query === 'first') await firstSnapshot;
      return { text: 'ok' };
    },
    { readOnlyActions: READ_ONLY_ACTIONS }
  );
  const commands = [
    queue.executeSerialized({ action: 'snapshot', background: true, tab: 'a', query: 'first' }),
    queue.executeSerialized({ action: 'snapshot', background: true, tab: 'a', query: 'second' }),
    queue.executeSerialized({ action: 'snapshot', background: true, tab: 'b', query: 'independent' }),
  ];
  try {
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(started, ['a:first', 'b:independent']);
  } finally {
    releaseFirst();
    await Promise.all(commands);
  }
  assert.deepEqual(started, ['a:first', 'b:independent', 'a:second']);
});

const flush = () => new Promise((resolve) => setImmediate(resolve));

/** A queue whose quiet window runs on a clock the test moves: `advance` moves performance.now and the timers together. */
function quietFixture(t, run, options = {}) {
  let clock = 1_000;
  t.mock.method(performance, 'now', () => clock);
  t.mock.timers.enable({ apis: ['setTimeout'] });
  return {
    queue: takeoverFixture(run, options),
    advance: async (ms) => {
      clock += ms;
      t.mock.timers.tick(ms);
      await flush();
    },
  };
}

const human = { action: 'remote_control' };

test('human takeover aborts the dispatched command, and the queued observation runs once the user is quiet, without delaying independent pages', async (t) => {
  const events = [];
  let entered;
  const started = new Promise((resolve) => {
    entered = resolve;
  });
  const { queue, advance } = quietFixture(t, async (command, signal) => {
    events.push(command.action);
    if (command.action === 'wait') {
      entered();
      await new Promise((_, reject) => signal.addEventListener('abort', () => reject(signal.reason), { once: true }));
    }
    return { text: 'done' };
  });
  const active = queue.executeSerialized({ action: 'wait' });
  const cancelled = assert.rejects(active, /interrupted by local user input/);
  await started;
  const queued = queue.executeSerialized({ action: 'snapshot' });
  await queue.executeLocal(
    human,
    async () => {
      events.push('human');
    },
    { takeover: true }
  );
  await cancelled;
  const independent = Promise.all([
    queue.executeSerialized({ action: 'background', background: true, tab: 'research' }),
    queue.executeSerialized({ action: 'other', session_id: 'other' }),
  ]);
  await flush();
  assert.deepEqual(events, ['wait', 'human', 'background', 'other'], 'other pages run while this one waits');
  await independent;
  await advance(1_000);
  assert.equal((await queued).text, 'done');
  assert.deepEqual(
    events,
    ['wait', 'human', 'background', 'other', 'snapshot'],
    'the aborted command is not run again'
  );
});

test('an observation that arrives during the quiet window runs once it ends; a state-changing one is not sent', async (t) => {
  const events = [];
  const { queue, advance } = quietFixture(t, async (command) => {
    events.push(command.action);
    return { text: 'done' };
  });
  await queue.executeLocal(human, async () => {}, { takeover: true });
  const snapshot = queue.executeSerialized({ action: 'snapshot' });
  const click = queue.executeSerialized({ action: 'click', ref: 'e1' });
  const refused = assert.rejects(click, (error) => error.message === USER_CHANGED_PAGE);
  await advance(999);
  assert.deepEqual(events, []);
  await advance(1);
  assert.equal((await snapshot).text, 'done');
  await refused;
  assert.deepEqual(events, ['snapshot'], 'the click was aimed from an observation older than the user input');
});

test('a waiting command runs on the page it was aimed at, and ends unsent when that page closes', async (t) => {
  const pages = new Set(['p1', 'p2']);
  let current = 'p1';
  const ran = [];
  const { queue, advance } = quietFixture(
    t,
    async (command) => {
      ran.push(`${command.action}:${command.tab}`);
      return { text: 'done' };
    },
    {
      currentPageId: () => current,
      aimedPageId: (command) => command.tab || current,
      pageExists: (_owner, pageId) => pages.has(pageId),
    }
  );
  await queue.executeLocal(human, async () => {}, { takeover: true });
  const read = queue.executeSerialized({ action: 'read' });
  await advance(1_000);
  assert.equal((await read).text, 'done');

  // The user moved to another tab while it waited: a read that named a tab keeps to it, one for "the tab shown" is not
  // sent, so the user is not taken back.
  await queue.executeLocal(human, async () => {}, { takeover: true });
  const named = queue.executeSerialized({ action: 'read', tab: 'p1' });
  const shown = assert.rejects(
    queue.executeSerialized({ action: 'read' }),
    (error) => error.message === USER_CHANGED_PAGE
  );
  current = 'p2';
  await advance(1_000);
  assert.equal((await named).text, 'done');
  await shown;
  assert.deepEqual(ran, ['read:p1', 'read:p1'], 'not the page selected since');

  current = 'p1';
  await queue.executeLocal(human, async () => {}, { takeover: true });
  const released = queue.executeSerialized({ action: 'read' });
  queue.releasePage('p1');
  await assert.rejects(released, (error) => error.message === PAGE_CLOSED_WAITING);

  await queue.executeLocal(human, async () => {}, { takeover: true });
  const gone = assert.rejects(
    queue.executeSerialized({ action: 'snapshot' }),
    (error) => error.message === PAGE_CLOSED_WAITING
  );
  pages.delete('p1');
  current = 'p2';
  await advance(1_000);
  await gone;
  assert.deepEqual(ran, ['read:p1', 'read:p1'], 'nothing reached a page that took its place');
});

/** A queue over the pages p1 and p2, `current` the one shown; it records what each command ran on. */
function twoPageFixture(t) {
  const ran = [];
  const pages = { current: 'p1' };
  const fixture = quietFixture(
    t,
    async (command) => {
      ran.push(`${command.action}:${command.tab ?? pages.current}`);
      return { text: 'done' };
    },
    {
      currentPageId: () => pages.current,
      aimedPageId: (command) => command.tab || pages.current,
      pageExists: () => true,
    }
  );
  return { ...fixture, ran, pages };
}

test('a state-changing command after the user input ended is not sent until that page is observed', async (t) => {
  const { queue, advance, ran, pages } = twoPageFixture(t);
  await queue.executeSerialized({ action: 'snapshot' });
  await queue.executeLocal(human, async () => {}, { takeover: true });
  await advance(1_000);
  const refused = () =>
    assert.rejects(
      queue.executeSerialized({ action: 'press', key: 'Enter' }),
      (error) => error.message === USER_CHANGED_PAGE
    );

  await refused();
  assert.deepEqual(ran, ['snapshot:p1'], 'nothing was dispatched');

  pages.current = 'p2';
  await queue.executeSerialized({ action: 'snapshot' });
  pages.current = 'p1';
  await refused();
  assert.deepEqual(ran, ['snapshot:p1', 'snapshot:p2'], 'a snapshot of another page does not count');

  await queue.executeSerialized({ action: 'list_tabs' });
  await refused();

  await queue.executeSerialized({ action: 'snapshot' });
  assert.equal((await queue.executeSerialized({ action: 'press', key: 'Enter' })).text, 'done');
  assert.deepEqual(ran, ['snapshot:p1', 'snapshot:p2', 'list_tabs:p1', 'snapshot:p1', 'press:p1']);
});

test("the agent's own commands do not hold back its next one", async (t) => {
  const { queue, ran } = twoPageFixture(t);
  await queue.executeSerialized({ action: 'snapshot' });
  await queue.executeSerialized({ action: 'press', key: 'Enter' });
  await queue.executeSerialized({ action: 'navigate', url: 'https://a.test/' });
  await queue.executeSerialized({ action: 'press', key: 'Tab' });
  assert.deepEqual(ran, ['snapshot:p1', 'press:p1', 'navigate:p1', 'press:p1']);
});

test('the command ceiling counts the wait for the user, and ends a command still waiting unsent', async (t) => {
  const timeouts = [];
  const ran = [];
  const { queue, advance } = quietFixture(
    t,
    async (command) => {
      ran.push(command.action);
      return { text: 'done' };
    },
    {
      commandTimeoutMs: 5_000,
      bounded: async (work, timeoutMs) => {
        timeouts.push(timeoutMs);
        return await work;
      },
    }
  );
  await queue.executeLocal(human, async () => {}, { takeover: true });
  const read = queue.executeSerialized({ action: 'read' });
  await advance(1_000);
  await read;
  assert.equal(timeouts.at(-1), 4_000, 'the second the command waited is spent');

  // A pressed pointer the user never lets go of.
  await queue.executeLocal(human, async () => {}, { takeover: true, held: true });
  const held = queue.executeSerialized({ action: 'read' });
  const ended = assert.rejects(held, (error) => error.message === USER_STILL_USING);
  await advance(5_000);
  await ended;
  assert.deepEqual(ran, ['read'], 'it was never sent');
});

test('waiting commands run in the order they came, and more user input extends the wait', async (t) => {
  const events = [];
  const { queue, advance } = quietFixture(t, async (command) => {
    events.push(command.ref);
    return { text: command.ref };
  });
  await queue.executeLocal(human, async () => {}, { takeover: true });
  const first = queue.executeSerialized({ action: 'read', ref: 'first' });
  const second = queue.executeSerialized({ action: 'snapshot', ref: 'second' });
  await advance(600);
  await queue.executeLocal(human, async () => {}, { takeover: true });
  await advance(600);
  assert.deepEqual(events, [], 'the first quiet window has passed, the second has not');
  await advance(400);
  assert.deepEqual([(await first).text, (await second).text], ['first', 'second']);
  assert.deepEqual(events, ['first', 'second']);
});

test('cancelling a waiting command ends its wait with the caller reason, not the takeover error', async (t) => {
  const events = [];
  const { queue, advance } = quietFixture(t, async (command) => {
    events.push(command.action);
    return { text: 'done' };
  });
  await queue.executeLocal(human, async () => {}, { takeover: true });
  const controller = new AbortController();
  const waiting = queue.executeSerialized({ action: 'click' }, controller.signal);
  controller.abort(new Error('turn stopped'));
  await assert.rejects(waiting, (error) => error.message === 'turn stopped');
  await advance(1_000);
  assert.deepEqual(events, []);
});

test('a waiting command fails with a clear error when its page is released', async (t) => {
  const { queue } = quietFixture(t, async () => ({ text: 'done' }));
  await queue.executeLocal(human, async () => {}, { takeover: true });
  const waiting = queue.executeSerialized({ action: 'click' });
  queue.releaseLocal(human);
  await assert.rejects(waiting, /page closed while the command waited/);
});

test('takeover retains the real in-flight dispatch fence after its caller is cancelled', async () => {
  let finish;
  let entered;
  const started = new Promise((resolve) => {
    entered = resolve;
  });
  const gate = new Promise((resolve) => {
    finish = resolve;
  });
  const queue = takeoverFixture(async () => {
    entered();
    await gate;
    return { text: 'done' };
  });
  const agent = queue.executeSerialized({ action: 'click' });
  const cancelled = assert.rejects(agent, /interrupted by local user input/);
  await started;
  let sent = false;
  const local = queue.executeLocal(
    { action: 'remote_control' },
    async () => {
      sent = true;
    },
    { takeover: true }
  );
  try {
    await cancelled;
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(sent, false, 'a cancelled response is not proof the edit stopped');
  } finally {
    finish();
    await local;
  }
  assert.equal(sent, true);
});

test('local takeover and tab-less automation share the selected support page queue', async () => {
  for (const target of [{ tab: 'work' }, { tab: 'p2' }, {}]) {
    let entered;
    const started = new Promise((resolve) => {
      entered = resolve;
    });
    const events = [];
    const queue = takeoverFixture(
      async (_command, signal) => {
        events.push('agent');
        entered();
        await new Promise((_, reject) => signal.addEventListener('abort', () => reject(signal.reason), { once: true }));
        return { text: 'unreachable' };
      },
      {
        currentPageId: () => 'p2',
        backgroundEntryByPageId: (_owner, id) => (id === 'p2' ? ['work', {}] : null),
      }
    );
    const agent = queue.executeSerialized({ action: 'wait', ...target });
    const cancelled = assert.rejects(agent, /interrupted by local user input/);
    await started;
    await queue.executeLocal(
      { action: 'remote_control', tab: 'p2' },
      async () => {
        events.push('human');
      },
      { takeover: true, maxWaitMs: 2_000 }
    );
    await cancelled;
    assert.deepEqual(events, ['agent', 'human']);
    assert.equal(queue.commandQueueKey({ action: 'navigate', background: true }), 'session:owner:background:bg');
  }
});

test('hover yields to automation, and a held human pointer holds agent edits back until release and idle', async (t) => {
  let finish;
  let entered;
  const started = new Promise((resolve) => {
    entered = resolve;
  });
  const gate = new Promise((resolve) => {
    finish = resolve;
  });
  let agentSignal;
  const { queue, advance } = quietFixture(t, async (_command, signal) => {
    agentSignal = signal;
    entered();
    await gate;
    return { text: 'done' };
  });
  const command = { action: 'remote_control' };
  const agent = queue.executeSerialized({ action: 'snapshot' });
  await started;
  try {
    await queue.executeLocal(command, async () => assert.fail('hover should be dropped'), {
      takeover: false,
      dropIfBusy: true,
    });
    assert.equal(agentSignal.aborted, false);
  } finally {
    finish();
    await agent;
  }
  await queue.executeLocal(command, async () => {}, { takeover: true, held: true });
  let ran = false;
  const read = queue.executeSerialized({ action: 'read' }).then((result) => {
    ran = true;
    return result;
  });
  await advance(1_050);
  assert.equal(ran, false, 'a pressed pointer holds the page past the quiet window');
  await queue.executeLocal(command, async () => {}, { takeover: true, held: false });
  await advance(999);
  assert.equal(ran, false, 'the quiet window restarts at the release');
  await advance(1);
  assert.equal((await read).text, 'done');
});

test('another local input never aborts a dispatched human edit', async () => {
  const queue = takeoverFixture(async () => ({ text: 'unused' }));
  let finish;
  let entered;
  const started = new Promise((resolve) => {
    entered = resolve;
  });
  const gate = new Promise((resolve) => {
    finish = resolve;
  });
  let firstSignal;
  const sent = [];
  const command = { action: 'remote_control' };
  const first = queue.executeLocal(
    command,
    async (signal) => {
      firstSignal = signal;
      entered();
      await gate;
      sent.push('first');
    },
    { takeover: true }
  );
  await started;
  const second = queue.executeLocal(
    command,
    async () => {
      sent.push('second');
    },
    { takeover: true }
  );
  try {
    await new Promise((resolve) => setImmediate(resolve));
    assert.equal(firstSignal.aborted, false);
    assert.deepEqual(sent, []);
  } finally {
    finish();
    await Promise.all([first, second]);
  }
  assert.deepEqual(sent, ['first', 'second']);
});

test('local admission expires behind an agent without dispatching later or releasing its serialization fence', async () => {
  let release;
  const previous = new Promise((resolve) => {
    release = resolve;
  });
  const sent = [];
  const queue = createBrowserCommandQueue({
    chains: new Map([['foreground', previous]]),
    pendingReads: new Map(),
    backgroundEntryByPageId: () => null,
    run: async () => ({ text: '' }),
    bounded: async (operation) => await operation,
    readOnlyActions: new Set(),
    commandTimeoutMs: 42_000,
  });
  try {
    const expired = queue.executeSerialized(
      { action: 'remote_control' },
      undefined,
      async () => {
        sent.push('expired');
      },
      10
    );
    await assert.rejects(expired, /input expired; input was not sent/);
    const next = queue.executeSerialized({ action: 'remote_control' }, undefined, async () => {
      sent.push('next');
    });
    await new Promise((resolve) => setImmediate(resolve));
    assert.deepEqual(sent, []);
    release();
    await next;
    assert.deepEqual(sent, ['next']);
  } finally {
    release();
  }
});

test('an admission deadline does not cancel an edit after dispatch has started', async (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const controller = new AbortController();
  let started;
  const entered = new Promise((resolve) => {
    started = resolve;
  });
  let release;
  const gate = new Promise((resolve) => {
    release = resolve;
  });
  const queue = createBrowserCommandQueue({
    chains: new Map(),
    pendingReads: new Map(),
    backgroundEntryByPageId: () => null,
    run: async () => ({ text: '' }),
    bounded: async (operation) => await operation,
    readOnlyActions: new Set(),
    commandTimeoutMs: 42_000,
  });
  let dispatchSignal;
  const work = queue.executeSerialized(
    { action: 'remote_control' },
    controller.signal,
    async (signal) => {
      dispatchSignal = signal;
      started();
      await gate;
    },
    10
  );
  try {
    await entered;
    t.mock.timers.tick(25);
    assert.equal(dispatchSignal.aborted, false);
  } finally {
    release();
    await work;
  }
});

test('queued Browser Use commands release immediately when cancelled before dispatch', async () => {
  let releasePrevious;
  const previous = new Promise((resolve) => {
    releasePrevious = resolve;
  });
  const chains = new Map([['foreground', previous]]);
  let dispatches = 0;
  const queue = createBrowserCommandQueue({
    chains,
    pendingReads: new Map(),
    backgroundEntryByPageId: () => null,
    run: async () => {
      dispatches += 1;
      return { text: 'unexpected' };
    },
    bounded: async (operation) => await operation,
    readOnlyActions: new Set(),
    commandTimeoutMs: 45_000,
  });
  const controller = new AbortController();
  const pending = queue.executeSerialized({ action: 'open' }, controller.signal);
  controller.abort(new Error('fixture cancelled'));
  await assert.rejects(pending, /fixture cancelled/);
  assert.equal(dispatches, 0);
  const next = queue.executeSerialized({ action: 'open' });
  await Promise.resolve();
  assert.equal(dispatches, 0);
  releasePrevious();
  await next;
  assert.equal(dispatches, 1);
});
