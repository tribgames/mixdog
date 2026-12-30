#!/usr/bin/env node
// Which test files a Windows slot of the gate runs because their own text skips cases off Windows (plan.json routes with
// `windowsOnly`), so that a new one needs no registration.
//
// Usage: node scripts/ci/coverage/windows-only.mjs <leg>#<slot> [<folder>]   (the tracked files, relative to the folder, on one line)
import { readFileSync } from 'node:fs';
import { fileURLToPath, pathToFileURL } from 'node:url';

import { trackedFiles } from './inventory.mjs';
import { clausesFor, loadPlan } from './plan.mjs';

const ROOT = fileURLToPath(new URL('../../../', import.meta.url));
export const readTracked = (path) => readFileSync(`${ROOT}/${path}`, 'utf8');

/** The test files under `folder` that the plan routes to the obligation `slot`. */
export function filesOf(plan, slot, folder, tracked, read = readTracked) {
  return tracked
    .filter((path) => path.startsWith(folder) && path.endsWith('.test.mjs'))
    .filter((path) => clausesFor(plan, 'node', path, read).requires.some((clause) => clause.anyOf.includes(slot)))
    .map((path) => path.slice(folder.length));
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  const [slot, folder] = process.argv.slice(2);
  const files = filesOf(loadPlan(), slot, folder ? `${folder}/` : '', trackedFiles(ROOT));
  // An empty list would run the whole lane.
  if (!files.length) throw new Error(`no test file is routed to ${slot}`);
  console.log(files.join(' '));
}
