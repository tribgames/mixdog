import assert from 'node:assert/strict';
import { readFileSync } from 'node:fs';
import test from 'node:test';

import {
  ATTACHMENT_MIME_EXTENSIONS,
  attachmentFileExtension,
  OPENABLE_ATTACHMENT_EXTENSIONS,
  viewedAttachmentExtension,
} from './attachment-file-type.ts';

test('the endings another app is handed are the ones the core writes', () => {
  const rust = readFileSync(
    new URL('../../../../native/core/crates/mixdog-core-domains/src/domains/desktop_residual_b.rs', import.meta.url),
    'utf8'
  );
  const table = (name) => new RegExp(`const ${name}:[^=]*= &\\[([\\s\\S]*?)\\n\\];`).exec(rust)[1];
  const strings = (text) => [...text.matchAll(/"([^"]*)"/g)].map(([, value]) => value);
  assert.deepEqual(OPENABLE_ATTACHMENT_EXTENSIONS, strings(table('OPENABLE_ATTACHMENT_EXTENSIONS')));
  const types = strings(table('MIME_EXTENSIONS'));
  assert.deepEqual(Object.entries(ATTACHMENT_MIME_EXTENSIONS).flat(), types);
});

test('an attachment goes to another app under its own ending, its type’s, or as plain text; what could run goes nowhere', () => {
  for (const [name, mime, extension, viewed = extension] of [
    ['shot.jpeg', 'image/png', 'jpeg'],
    ['shot.exe', 'image/png', 'png'],
    ['memo', 'audio/x-wav', 'wav'],
    ['memo', 'audio/3gpp', '3gp'],
    ['clip.exe', 'video/quicktime', 'mov'],
    ['plan.HWP', 'application/octet-stream', 'hwp'],
    ['report', 'application/pdf', 'pdf'],
    ['a.bat', 'application/ld+json', 'txt'],
    ['a.html', 'text/html', 'txt'],
    ['a.exe', 'application/x-msdownload', ''],
    ['a.zip', 'application/zip', ''],
    ['run.sh', 'application/x-sh', ''],
    ['report', 'application/msword', ''],
    ['book.xlsm', 'application/vnd.ms-excel.sheet.macroEnabled.12', '', 'xlsm'],
    ['letter.docm', 'application/octet-stream', '', 'docm'],
    ['deck.pptm', '', '', 'pptm'],
  ]) {
    assert.equal(attachmentFileExtension(name, mime), extension, `${name} ${mime}`);
    assert.equal(viewedAttachmentExtension(name, mime), viewed, `viewed: ${name} ${mime}`);
  }
});
