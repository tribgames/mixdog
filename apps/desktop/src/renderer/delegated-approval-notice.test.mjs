import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';
import { installTestDom, toolModulesSource } from './test-support/test-dom.mjs';

// react-dom decides at import time whether a DOM exists: the bootstrap window stands until each test installs its own.
const { restore: restoreBootstrapDom } = installTestDom(null);
test.after(restoreBootstrapDom);
const { default: React, act } = await import('react');
const { ComposerIsland } = await import('./ComposerIsland.tsx');
const { useConversationApprovals, conversationIslandFlash } = await import('./use-conversation-approvals.tsx');
const { connect } = await import('../../../../packages/protocol-client/src/client.ts');
const { MockNetwork } = await import('../../../../packages/protocol-client/src/mock.ts');
const { sessionReducer, sessionStateOf } = await import('../../../../packages/protocol-client/src/session-state.ts');
const clientOptions = JSON.parse(
  readFileSync(new URL('../../../../packages/protocol-client/conformance/options.json', import.meta.url), 'utf8')
);

/** A client of a core whose top-level chat `lead` this window follows (and not the sub-agent that asks). */
async function leadOnly() {
  const net = new MockNetwork();
  const connecting = connect({
    target: { id: 'local' },
    connector: net,
    clientInfo: clientOptions.clientInfo,
    capabilities: clientOptions.capabilities,
    threadReducer: sessionReducer,
    clock: { sleep: () => Promise.resolve() },
    random: () => 0,
  });
  const conn = await net.accept();
  const init = JSON.parse(await conn.nextSent());
  conn.serverSend({ id: init.id, result: { ...clientOptions.initializeResult, serverInstanceId: 's1' } });
  await conn.nextSent(); // initialized
  const client = await connecting;
  const resumed = client.resumeThread('lead', { lastItems: 50 });
  const resume = JSON.parse(await conn.nextSent());
  conn.serverSend({
    id: resume.id,
    result: { thread: { id: 'lead' }, subscription: { id: 'sub-lead', mode: 'snapshot', epoch: 'e1', startSeq: 1 } },
  });
  await resumed;
  const heard = (type) =>
    new Promise((done) => {
      const off = client.on((event) => {
        if (event.type !== type) return;
        off();
        done();
      });
    });
  const folded = new Promise((done) => {
    const off = client.store.subscribe((change) => {
      if (change.type !== 'thread' || change.threadId !== 'lead') return;
      off();
      done();
    });
  });
  conn.serverSend({
    method: 'thread/snapshot',
    params: { threadId: 'lead', thread: { id: 'lead' }, items: [], state: {} },
    feed: { id: 'lead', epoch: 'e1', seq: 0 },
  });
  await folded;
  return {
    client,
    lead: () => sessionStateOf(client, 'lead'),
    async offer(id, params) {
      const offered = heard('serverRequest');
      conn.serverSend({ id, method: 'item/tool/requestApproval', params });
      await offered;
    },
    async resolve(requestId, threadId, resolution) {
      const resolved = heard('serverRequestResolved');
      conn.serverSend({ method: 'serverRequest/resolved', params: { threadId, requestId, resolution } });
      await resolved;
    },
  };
}

/** The sub-agent `child`'s shell approval as the core sends it: shown on its top-level chat `lead` (approvals/mod.rs
 *  `request_params`, actor.rs `approval_id`). */
const childShell = {
  threadId: 'child',
  surfaceThreadId: 'lead',
  chain: ['lead'],
  turnId: 'turn-1',
  itemId: 'call-1',
  requestedAt: 10,
  order: 1,
  card: {
    id: 'ap-7',
    kind: 'approval',
    name: 'shell',
    args: { command: 'ls' },
    sessionId: 'child',
    surfaceSessionId: 'lead',
    chain: ['lead'],
  },
};

/** The parent chat's island as the conversation wires it (use-conversation-island.ts), over `snapshot` at each `show`. */
function mountIsland(t, first) {
  const { window, document, root } = installTestDom(t, {
    expose: ['HTMLElement', 'Element', 'Node', 'MouseEvent', 'MutationObserver', 'getComputedStyle'],
    rootId: 'root',
  });
  window.matchMedia = () => ({ matches: false, addEventListener() {}, removeEventListener() {} });
  window.requestAnimationFrame = (callback) => window.setTimeout(() => callback(Date.now()), 16);
  window.cancelAnimationFrame = (id) => window.clearTimeout(id);
  window.mixdogDesktop = { ...toolModulesSource(), viewerDevice: async () => 'DESKTOP-7' };
  const routeSessionIdRef = { current: 'lead' };
  function Island({ snapshot }) {
    const approvals = useConversationApprovals(snapshot, routeSessionIdRef);
    return React.createElement(ComposerIsland, {
      sessionId: 'lead',
      approval: approvals.approvalDock,
      flash: conversationIslandFlash(approvals.retiredApproval, approvals.answeredElsewhere, approvals.viewerDevice),
    });
  }
  const show = (snapshot) => act(async () => root.render(React.createElement(Island, { snapshot })));
  return {
    show,
    ready: show(first),
    notice: () => document.querySelector('.composer-island-flash')?.textContent ?? null,
  };
}

for (const [approved, said] of [
  [true, 'Allowed'],
  [false, 'Denied'],
]) {
  test(`a sub-agent's approval ${said.toLowerCase()} on another device says so in the parent chat that showed it`, async (t) => {
    const core = await leadOnly();
    t.after(() => core.client.close());
    await core.offer('7', childShell);
    assert.equal(core.lead().toolApproval?.id, 'ap-7', "the parent shows the sub-agent's card");
    const island = mountIsland(t, core.lead());
    await island.ready;
    assert.equal(island.notice(), null);

    await core.resolve('7', 'child', { kind: 'decided', decision: { approved }, device: 'Pixel 9', at: 20 });
    await island.show(core.lead());
    assert.equal(island.notice(), `Run a command · ${said} from Pixel 9`);
    assert.equal(core.lead().toolApproval, null);
    assert.equal(core.lead().toolApprovalResult, undefined, "the parent's own result is not the sub-agent's");
  });
}
