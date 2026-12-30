#!/usr/bin/env node
// Installs the Noto faces the Office text-metrics suites measure in, from the folder an Actions cache restored where it holds them:
// the download alone made a run red (run 52104341608: HTTP 503 on every try). A downloaded face is left in the folder for the cache.
//
// Usage: node scripts/ci/office-fonts.mjs <folder>
import { copyFileSync, existsSync, mkdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';
import { setTimeout as sleep } from 'node:timers/promises';

import {
  getUserFontDirectory,
  NOTO_FONT_DEFINITIONS,
  prepareOfficeFonts,
  verifyFontBuffer,
} from '../../src/runtime/office/portable/font-provisioner.mjs';

const kept = process.argv[2];
if (!kept) throw new Error('usage: office-fonts.mjs <folder>');
const IDS = new Set(['noto-sans-latin', 'noto-sans-kr', 'noto-sans-jp']);
const targets = NOTO_FONT_DEFINITIONS.filter((font) => IDS.has(font.id));
const installed = getUserFontDirectory();
mkdirSync(installed, { recursive: true });
mkdirSync(kept, { recursive: true });
for (const font of targets) {
  const file = join(kept, font.fileName);
  if (!existsSync(file) || existsSync(join(installed, font.fileName))) continue;
  verifyFontBuffer(font, readFileSync(file));
  copyFileSync(file, join(installed, font.fileName));
}
for (let attempt = 1; ; attempt += 1) {
  const results = await prepareOfficeFonts({ targets });
  console.log(JSON.stringify(results, null, 2));
  if (Object.values(results).every((font) => font.installed)) {
    for (const font of targets) copyFileSync(results[font.id].path, join(kept, font.fileName));
    break;
  }
  if (attempt === 3) throw new Error('the Noto faces could not be installed');
  await sleep(attempt * 10_000);
}
