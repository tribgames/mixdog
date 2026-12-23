import assert from 'node:assert/strict';
import fs, { existsSync, mkdtempSync, readdirSync, readFileSync, rmSync } from 'node:fs';
import { registerHooks, syncBuiltinESMExports } from 'node:module';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';

// The host role's modules import Electron by name; the host id uses none of it.
const ELECTRON_NAMES = ['app', 'BrowserWindow', 'desktopCapturer', 'nativeImage', 'nativeTheme', 'screen', 'shell'];
registerHooks({
  resolve(specifier, context, next) {
    if (specifier !== 'electron') return next(specifier, context);
    const source = ELECTRON_NAMES.map((name) => `export const ${name} = {};`).join('\n');
    return { url: `data:text/javascript,${encodeURIComponent(source)}`, shortCircuit: true };
  },
});
const { readOrCreateHostId } = await import('./desktop-host-wiring.ts');

function profile(t) {
  const directory = mkdtempSync(join(tmpdir(), 'mixdog-host-id-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  return directory;
}

/** Every file write lands its first bytes, then finds the disk full. Returns the restore. */
function fillDisk(t) {
  const write = fs.writeFileSync;
  const mock = t.mock.method(fs, 'writeFileSync', (target, data) => {
    write(target, String(data).slice(0, 8));
    throw Object.assign(new Error('ENOSPC: no space left on device, write'), { code: 'ENOSPC' });
  });
  syncBuiltinESMExports();
  const restore = () => {
    mock.mock.restore();
    syncBuiltinESMExports();
  };
  t.after(restore);
  return restore;
}

test('the host id is created once and read back', (t) => {
  const directory = profile(t);
  const id = readOrCreateHostId(directory);
  assert.match(id, /^[0-9a-f-]{36}$/);
  assert.equal(readOrCreateHostId(directory), id);
  assert.equal(readFileSync(join(directory, 'host-id'), 'utf8'), id);
});

test('a full disk neither fails the start nor leaves a partial host id', (t) => {
  const directory = profile(t);
  t.mock.method(console, 'warn', () => {});
  const restore = fillDisk(t);

  const id = readOrCreateHostId(directory);
  assert.match(id, /^[0-9a-f-]{36}$/);
  assert.equal(readOrCreateHostId(directory), id, 'every caller of this run gets the same id');
  assert.equal(existsSync(join(directory, 'host-id')), false);
  assert.deepEqual(readdirSync(directory), []);

  restore();
  assert.equal(readOrCreateHostId(directory), id);
  assert.equal(readFileSync(join(directory, 'host-id'), 'utf8'), id, 'kept once there is room');
});
