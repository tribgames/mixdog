import test from 'node:test';
import { act } from 'react';
import {
  applyVisualizeEvent,
  assertEndDrawnOnce,
  edit,
  end,
  file,
  mountPane,
  openOf,
  prompt,
  reply,
  seen,
  tab,
} from './turn-cards-arrival-fixtures.mjs';

test('a turn ending in the conversation the reader watches: its footer and both cards come with its end, before its panel has it', async (t) => {
  const view = await mountPane(t);
  view.files = [file('src/a.ts')];
  // The running turn's opens are kept back by the host until it has applied the turn's end.
  await act(async () =>
    applyVisualizeEvent({
      sessionId: 's1',
      state: { sessionId: 's1', tabs: [], active: null },
      held: true,
      heldSince: 1_000,
      heldCalls: ['vis1'],
    })
  );
  const running = [prompt, openOf(), edit('e1', 'src/a.ts', 1_300)];
  await view.render({ items: running, busy: true, activityAt: 1_000 });
  const frames = [];
  // The core ends the turn; main has not applied its end to the panel yet.
  view.renderSync({ items: [...running, reply, end], busy: false });
  frames.push(seen(view));
  await view.settleReads();
  frames.push(seen(view));
  await act(async () =>
    applyVisualizeEvent({ sessionId: 's1', state: { sessionId: 's1', tabs: [tab('v1', 'site/a.html')], active: 'v1' } })
  );
  frames.push(seen(view));
  await view.settleReads();
  frames.push(seen(view));
  assertEndDrawnOnce(
    frames,
    { band: false, footer: true, changes: '1', tiles: 1, tileStates: ['open'] },
    'turn end (tile never flashes closed while held)'
  );
});
