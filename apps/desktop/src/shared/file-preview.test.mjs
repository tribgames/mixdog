import assert from 'node:assert/strict';
import test from 'node:test';
import { editorFileOpener } from './file-preview.ts';

test('scripts, shortcuts, macro-enabled and unknown files never auto-launch', () => {
  for (const name of [
    'run.bat',
    'run.cmd',
    'run.ps1',
    'run.js',
    'run.vbs',
    'shortcut.lnk',
    'link.url',
    'app.appref-ms',
    'shell.scf',
    'deck.pptm',
    'report.docm',
    'budget.xlsm',
    'data.bin',
    'Dockerfile',
  ]) {
    assert.equal(editorFileOpener(name), 'editor', name);
  }
});
