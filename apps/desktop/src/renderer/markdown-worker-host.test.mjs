import assert from 'node:assert/strict';
import test from 'node:test';
import { MarkdownWorkerHost } from './markdown-worker-host.ts';

class FakeWorker {
  handlers = new Map();
  sent = [];
  terminated = 0;
  addEventListener(type, listener) {
    this.handlers.set(type, listener);
  }
  postMessage(value) {
    this.sent.push(value);
  }
  terminate() {
    this.terminated += 1;
  }
  emit(type, event) {
    this.handlers.get(type)?.(event);
  }
  reply(index = 0) {
    const { id, text } = this.sent[index];
    this.emit('message', {
      data: {
        id,
        root: { type: 'root', children: [{ type: 'text', value: text }] },
      },
    });
  }
}

for (const type of ['error', 'messageerror']) {
  test(`${type} rejects all pending work and does not recreate a broken bootstrap`, async () => {
    const worker = new FakeWorker();
    let creations = 0;
    let prevented = 0;
    const host = new MarkdownWorkerHost(() => {
      creations += 1;
      return worker;
    });
    const first = host.parse('one');
    const second = host.parse('two');
    const settled = Promise.allSettled([first, second]);
    worker.emit(type, {
      message: 'failed',
      preventDefault() {
        prevented += 1;
      },
    });
    assert.deepEqual(
      (await settled).map((result) => result.status),
      ['rejected', 'rejected']
    );
    await assert.rejects(host.parse('later'));
    assert.equal(prevented, 1);
    assert.equal(creations, 1);
    assert.equal(worker.terminated, 1);
  });
}

test('worker error rejects both in-flight and queued non-high parses and marks host unavailable', async () => {
  const worker = new FakeWorker();
  const host = new MarkdownWorkerHost(() => worker);
  const first = host.parse('queued-1', 'normal');
  const second = host.parse('queued-2', 'normal');
  assert.equal(worker.sent.length, 0, 'normal parses wait one microtask so same-flush high parses can preempt');
  await Promise.resolve();
  assert.equal(worker.sent.length, 1, 'dispatches first normal parse after microtask');
  assert.equal(worker.sent[0].text, 'queued-1');

  const settled = Promise.allSettled([first, second]);
  worker.emit('error', { message: 'boom', preventDefault() {} });
  assert.deepEqual(
    (await settled).map((result) => result.status),
    ['rejected', 'rejected']
  );
  assert.equal(host.available, false);
  assert.equal(worker.terminated, 1);
  await assert.rejects(host.parse('after-error', 'high'));
});
