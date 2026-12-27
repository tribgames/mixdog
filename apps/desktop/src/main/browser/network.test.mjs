import assert from 'node:assert/strict';
import { join } from 'node:path';
import test from 'node:test';

import {
  browserDownloadExceedsLimit,
  browserDownloadSavePath,
  MAX_BROWSER_DOWNLOAD_BYTES,
  safeBrowserDownloadName,
} from './downloads.ts';
import { browserStorageKeyIsSensitive } from './page-state.ts';

test('browser storage diagnostics classify opaque credential keys', () => {
  assert.equal(browserStorageKeyIsSensitive('access_token'), true);
  assert.equal(browserStorageKeyIsSensitive('session-id'), true);
  assert.equal(browserStorageKeyIsSensitive('theme'), false);
});

test('browser downloads stay inside the download directory with stable collision handling', () => {
  assert.equal(safeBrowserDownloadName('../secrets.txt'), 'secrets.txt');
  assert.equal(safeBrowserDownloadName('..\\..\\NUL.txt'), '_NUL.txt');
  assert.equal(safeBrowserDownloadName('bad:name?.json'), 'bad_name_.json');

  const directory = join('safe', 'downloads');
  const occupied = new Set([join(directory, 'report.pdf'), join(directory, 'rs-report.pdf')]);
  const destination = browserDownloadSavePath(directory, '../report.pdf', {
    exists: (path) => occupied.has(path),
    now: () => 1_000,
  });
  assert.equal(destination.file, 'report.pdf');
  assert.equal(destination.path, join(directory, 'rs-1-report.pdf'));
  assert.equal(browserDownloadExceedsLimit(0, MAX_BROWSER_DOWNLOAD_BYTES), false);
  assert.equal(browserDownloadExceedsLimit(MAX_BROWSER_DOWNLOAD_BYTES + 1, -1), true);
  assert.equal(browserDownloadExceedsLimit(0, -1, 3 * 1024 * 1024 * 1024), true);
});
