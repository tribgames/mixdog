import assert from 'node:assert/strict';
import test from 'node:test';
import { TerminalDataBufferer } from './terminal-data-buffer.ts';

test('leading-edge delivery still respects the acknowledgement window and resumes producers', (t) => {
  t.mock.timers.enable({ apis: ['setTimeout'] });
  const delivered = [];
  const flow = [];
  const buffer = new TerminalDataBufferer((event) => delivered.push(event), { delayMs: 16, leadingEdge: true }, 4, {
    pause: (id) => flow.push(['pause', id]),
    resume: (id) => flow.push(['resume', id]),
  });
  buffer.push({ id: 'term', data: '1234' });
  buffer.push({ id: 'term', data: '56' });
  t.mock.timers.tick(16);
  assert.deepEqual(delivered, [{ id: 'term', data: '1234' }]);
  assert.deepEqual(flow, [['pause', 'term']]);
  buffer.acknowledge('term', 4);
  assert.equal(delivered[1].data, '56');
  buffer.acknowledge('term', 2);
  assert.deepEqual(flow, [
    ['pause', 'term'],
    ['resume', 'term'],
  ]);
  buffer.dispose();
});
