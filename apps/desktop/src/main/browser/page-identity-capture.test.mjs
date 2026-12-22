import assert from 'node:assert/strict';
import { registerHooks } from 'node:module';
import test from 'node:test';

import { safeApprovalImageUrl } from '../../renderer/approval-prompt-media.ts';
import { safeDataImageUrl } from './approval-card-media.ts';
import { createBrowserPageIdentityStore } from './page-identity.ts';
import { icoFile, iconBitmap } from './test-fixtures/ico.ts';

registerHooks({
  resolve: (specifier, context, next) =>
    specifier === 'electron'
      ? {
          url: 'data:text/javascript,export const nativeImage={createFromBuffer:()=>({isEmpty:()=>true})};',
          shortCircuit: true,
        }
      : next(specifier, context),
});
const { captureBrowserPageThumbnail, readBrowserFavicon } = await import('./page-identity-capture.ts');

const PNG = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==',
  'base64'
);
const bitmap = (size) => ({ size, bytes: iconBitmap(size) });

const readIcon = (bytes, type = 'image/x-icon') =>
  readBrowserFavicon(
    { fetch: async () => new Response(bytes, { headers: { 'content-type': type } }) },
    'https://a.test/favicon.ico',
    'https://a.test/'
  );

test('an ICO gives its smallest bitmap of 32 px or more, else its largest, as an ICO every reader takes', async () => {
  for (const [sizes, kept] of [
    [[16], 16],
    [[16, 32], 32],
    [[64, 48, 32, 16], 32],
    [[16, 48, 64], 48],
    [[16, 24], 24],
  ]) {
    const icon = await readIcon(icoFile(sizes.map(bitmap)), 'text/plain');
    assert.equal(
      icon,
      `data:image/x-icon;base64,${icoFile([bitmap(kept)]).toString('base64')}`,
      `${sizes} keeps ${kept}`
    );
    assert.equal(safeDataImageUrl(icon), icon);
    assert.equal(safeApprovalImageUrl(icon), icon);
    const store = createBrowserPageIdentityStore();
    store.restore({ pages: [['https://a.test/', { favicon: icon }]] });
    assert.equal(store.lookup('https://a.test/').favicon, icon);
  }
});

test('a bitmap too large for the cards that show icons leaves its place to the next best', async () => {
  const icon = await readIcon(icoFile([bitmap(16), bitmap(64)]));
  assert.equal(icon, `data:image/x-icon;base64,${icoFile([bitmap(16)]).toString('base64')}`);
  assert.equal(await readIcon(icoFile([bitmap(64)])), null);
});

test('of two bitmaps of one size, the one with more colours is kept', async () => {
  const coarse = Buffer.alloc(40 + 2 * 4 + 4 * 32 + 4 * 32);
  iconBitmap(32).copy(coarse, 0, 0, 40);
  coarse.writeUInt16LE(1, 14);
  const icon = await readIcon(icoFile([{ size: 32, bytes: coarse }, bitmap(32)]));
  assert.equal(icon, `data:image/x-icon;base64,${icoFile([bitmap(32)]).toString('base64')}`);
});

test('a PNG is stored as one, in an ICO or under its name', async () => {
  for (const file of [PNG, icoFile([bitmap(16), { size: 256, bytes: PNG }])]) {
    assert.match(await readIcon(file), /^data:image\/png;base64,/);
  }
});

test('an ICO whose directory or bitmap does not hold together gives nothing', async () => {
  const good = icoFile([bitmap(32)]);
  const broken = (change) => {
    const file = Buffer.from(good);
    change(file);
    return file;
  };
  const files = {
    'header only': good.subarray(0, 6),
    'cut directory': good.subarray(0, 20),
    'cut bitmap': good.subarray(0, -1),
    'no entries': broken((file) => file.writeUInt16LE(0, 4)),
    'more entries than bytes': broken((file) => file.writeUInt16LE(0xffff, 4)),
    cursor: broken((file) => file.writeUInt16LE(2, 2)),
    'offset past the end': broken((file) => file.writeUInt32LE(0xffffffff, 18)),
    'offset into the directory': broken((file) => file.writeUInt32LE(6, 18)),
    'length past the end': broken((file) => file.writeUInt32LE(0xffffffff, 14)),
    'no length': broken((file) => file.writeUInt32LE(0, 14)),
    'pixels short of the size': broken((file) => file.writeUInt32LE(2000, 14)),
    'another size than listed': broken((file) => file.writeInt32LE(4096, 26)),
    'no such depth': broken((file) => file.writeUInt16LE(7, 36)),
    text: Buffer.from('\0\0\x01\0<!doctype html><title>Not found</title>'),
  };
  assert.ok(await readIcon(good));
  for (const [name, file] of Object.entries(files)) assert.equal(await readIcon(file), null, name);
});

const unreadable = async () => {
  throw new Error('Script failed to execute');
};

/** A page of `frames` (each what it answers, and whether it is gone), the first its own. */
function pictured(frames) {
  const subtree = frames.map(([executeJavaScript, gone = false]) => ({
    executeJavaScript,
    isDestroyed: () => gone,
    detached: gone,
  }));
  const picture = {
    isEmpty: () => false,
    getSize: () => ({ width: 208, height: 132 }),
    crop: () => picture,
    resize: () => picture,
    toJPEG: () => Buffer.from('shot'),
  };
  const guest = {
    captures: 0,
    mainFrame: Object.assign(subtree[0], { framesInSubtree: subtree }),
    async capturePage() {
      guest.captures += 1;
      return picture;
    },
  };
  return guest;
}

test('a page with a frame that cannot be read, or a password in it, is not even captured', async () => {
  const empty = async () => 0;
  for (const [name, frames] of Object.entries({
    'a live frame fails': [[empty], [unreadable]],
    'a live frame runs no script': [[empty], [async () => undefined]],
    'the page itself fails': [[unreadable]],
    'a password in a frame': [[empty], [async () => 2]],
  })) {
    const guest = pictured(frames);
    assert.equal(await captureBrowserPageThumbnail(guest), false, name);
    assert.equal(guest.captures, 0, name);
  }
  const guest = pictured([[empty], [unreadable, true], [async () => 1]]);
  assert.match(await captureBrowserPageThumbnail(guest), /^data:image\/jpeg;/, 'a frame that is gone holds nothing');
});

test('a password filled in, or a frame lost sight of, during the capture drops it', async () => {
  for (const [name, then] of Object.entries({ filled: async () => 2, unreadable })) {
    let asked = 0;
    const guest = pictured([[async () => 0], [() => (asked++ ? then() : Promise.resolve(0))]]);
    assert.equal(await captureBrowserPageThumbnail(guest), false, name);
    assert.equal(guest.captures, 1, name);
  }
});

test('a page that starts to close while its fields are read is not captured', async () => {
  const { markGuestDetaching } = await import('./guest-teardown.ts');
  const guest = pictured([
    [
      async () => {
        markGuestDetaching(guest);
        return 0;
      },
    ],
  ]);
  assert.equal(await captureBrowserPageThumbnail(guest), null);
  assert.equal(guest.captures, 0);
});
