import assert from 'node:assert/strict';
import test from 'node:test';

import { attachmentFileExtension, viewedAttachmentExtension } from './attachment-file-type.ts';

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
