import assert from 'node:assert/strict';
import { EventEmitter } from 'node:events';
import { registerHooks } from 'node:module';
import test from 'node:test';

registerHooks({
  resolve(specifier, context, next) {
    return specifier === 'node:fs/promises'
      ? {
          url:
            'data:text/javascript,' +
            encodeURIComponent(`
        export const open = (...args) => globalThis.downloadFileFixture.open(...args);
      `),
          shortCircuit: true,
        }
      : next(specifier, context);
  },
});
const {
  createBrowserDownloadLedger,
  createBrowserDownloads,
  MAX_BROWSER_DOWNLOAD_BYTES,
  MAX_BROWSER_SESSION_DOWNLOAD_BYTES,
} = await import('./downloads.ts');

function ledgerFixture() {
  const ledger = createBrowserDownloadLedger({
    downloadsDirectory: () => process.env.MIXDOG_DATA_DIR,
    sessionIdForGuest: (guest) => guest.session,
    defaultSessionId: 'default',
  });
  let next = 0;
  const start = (session = 's') => {
    const filename = `fixture-${++next}.bin`;
    const item = Object.assign(new EventEmitter(), {
      received: 0,
      cancels: 0,
      getFilename: () => filename,
      setSavePath() {},
      getURL: () => 'https://fixture.example/download',
      getMimeType: () => 'application/octet-stream',
      getTotalBytes: () => -1,
      getReceivedBytes() {
        return this.received;
      },
      cancel() {
        this.cancels++;
      },
    });
    ledger.onWillDownload({}, item, { session });
    return item;
  };
  return { ledger, start };
}

test('parallel downloads share one session byte budget rather than overwriting each other', () => {
  for (const event of ['updated', 'done']) {
    const { ledger, start } = ledgerFixture();
    const items = Array.from({ length: 5 }, () => start());
    const portion = Math.floor(MAX_BROWSER_SESSION_DOWNLOAD_BYTES / 5);
    assert.ok(portion < MAX_BROWSER_DOWNLOAD_BYTES);
    for (const item of items) {
      item.received = portion;
      item.emit('updated');
    }
    assert.ok(items.every((item) => item.cancels === 0));
    const remainder = MAX_BROWSER_SESSION_DOWNLOAD_BYTES - portion * 5;
    items[4].received += remainder;
    items[4].emit('updated');
    assert.equal(items[4].cancels, 0, 'the exact session limit is allowed');
    items[4].received++;
    items[4].emit(event, {}, 'completed');
    if (event === 'updated') assert.equal(items[4].cancels, 1);
    else assert.equal(ledger.downloadsForSession('s')[0].state, 'cancelled_size_limit');
    assert.equal(start('independent').cancels, 0, 'another session keeps its own budget');
  }
});

test("releasing a deleted session cancels its running downloads and no one else's", () => {
  const { ledger, start } = ledgerFixture();
  const done = start();
  done.emit('done', {}, 'completed');
  const running = start();
  const other = start('other');
  ledger.release('s', { cancel: true });
  assert.deepEqual([done.cancels, running.cancels, other.cancels], [0, 1, 0]);
  ledger.release('other');
  assert.equal(other.cancels, 0, 'a release that keeps transfers cancels nothing');
});

const completed = {
  id: 'd1',
  state: 'completed',
  file: 'fixture.txt',
  path: 'fixture.txt',
  url: 'https://fixture.example/download',
  mimeType: 'text/plain',
  received: 4,
  total: 4,
};

test('cancellation during download attachment closes the handle and never returns file bytes', async () => {
  for (const phase of ['open', 'stat', 'read', 'final-stat', 'close']) {
    const controller = new AbortController();
    const reason = new Error(`cancel during ${phase}`);
    const calls = [];
    let stats = 0;
    const finish = (name) => {
      calls.push(name);
      if (phase === name) controller.abort(reason);
    };
    globalThis.downloadFileFixture = {
      open: async () => {
        finish('open');
        return {
          stat: async () => {
            finish(++stats === 1 ? 'stat' : 'final-stat');
            return { size: 4, isFile: () => true };
          },
          read: async (buffer) => {
            finish('read');
            buffer.write('test');
            return { bytesRead: 4 };
          },
          close: async () => finish('close'),
        };
      },
    };
    const downloads = createBrowserDownloads({
      downloads: () => [completed],
      pause: async () => {},
      attachMaxBytes: 8,
    });
    await assert.rejects(
      downloads.listDownloads('s', { attach: true }, controller.signal),
      (error) => error === reason
    );
    const sequence = ['open', 'stat', 'read', 'final-stat'];
    assert.deepEqual(
      calls,
      phase === 'close' ? [...sequence, 'close'] : [...sequence.slice(0, sequence.indexOf(phase) + 1), 'close']
    );
  }
});

test('download attachment still preserves exact bytes and enforces size and in-flight file integrity', async () => {
  for (const variant of ['valid', 'too-large', 'changed', 'short-read']) {
    let stats = 0;
    let closed = 0;
    let reads = 0;
    globalThis.downloadFileFixture = {
      open: async () => ({
        stat: async () => {
          let size = 4;
          if (variant === 'too-large') size = 9;
          else if (++stats > 1 && variant === 'changed') size = 5;
          return { size, isFile: () => true };
        },
        read: async (buffer) => {
          reads++;
          if (variant === 'short-read') return { bytesRead: 0 };
          buffer.write('test');
          return { bytesRead: 4 };
        },
        close: async () => {
          closed++;
        },
      }),
    };
    const downloads = createBrowserDownloads({
      downloads: () => [completed],
      pause: async () => {},
      attachMaxBytes: 8,
    });
    if (variant === 'valid') {
      const result = await downloads.listDownloads('s', { attach: true });
      assert.equal(Buffer.from(result.file.data, 'base64').toString(), 'test');
    } else {
      await assert.rejects(downloads.listDownloads('s', { attach: true }), /inline attachment limit|changed while/);
    }
    assert.equal(closed, 1);
    if (variant === 'too-large') assert.equal(reads, 0);
  }
});
