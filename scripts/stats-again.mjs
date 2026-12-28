#!/usr/bin/env node
// Has the running app tell the statistics server of the last thirty days anew, for whoever changes how something is measured.
// It asks through the ledger (`share::again`), so the app has no request and no window for it.
import { existsSync } from 'node:fs';
import { join } from 'node:path';
import { DatabaseSync } from 'node:sqlite';
import { setTimeout as sleep } from 'node:timers/promises';

import { defaultUserDataDir } from './lib/bench-sandbox.mjs';
import { argValue } from './lib/cli-args.mjs';

const DAY_MS = 86_400_000;
const LATE_DAYS = 30;
/** The app looks once a minute. */
const NOTICED_MS = 3 * 60_000;

const file = join(argValue('--data-dir') ?? defaultUserDataDir(), 'usage', 'ledger.sqlite');
if (!existsSync(file)) throw new Error(`사용량 기록이 없습니다: ${file}`);
const ledger = new DatabaseSync(file);
ledger.exec('PRAGMA busy_timeout=10000');
const rowOf = ledger.prepare('SELECT value FROM metadata WHERE key=?');
const read = (key) => JSON.parse(rowOf.get(key)?.value ?? 'null');

if (!read('share:ctl:state')) {
  console.error('통계에 참여하고 있지 않아 보낼 것이 없습니다.');
  process.exit(1);
}
ledger.prepare("INSERT OR IGNORE INTO metadata VALUES ('share:ctl:again','true')").run();
const asked = Date.now();
console.log('다시 보내 달라고 앱에 알렸습니다. 앱은 1분 안에 시작합니다.');
while (read('share:ctl:again')) {
  if (Date.now() - asked > NOTICED_MS) {
    console.error('앱이 응답하지 않습니다. 꺼져 있으면 다음에 켤 때 보냅니다. 켜져 있으면 이 기능이 없는 버전입니다.');
    process.exit(1);
  }
  await sleep(500);
}

const began = Date.now();
const seconds = () => `${Math.round((Date.now() - began) / 1000)}초`;
/** How many of the closed days the server takes it was not told of yet; one that is kept as empty is never told. */
function daysLeft({ closed, sealed, skew }) {
  let left = 0;
  for (let day = Math.floor((Date.now() + skew) / DAY_MS) - LATE_DAYS; day <= sealed; day++) {
    const key = String(day).padStart(7, '0');
    const empty = read(`share:day:${key}`)?.measure === 0;
    if (read(`share:out:${key}`) || !(closed.includes(day) || empty)) left += 1;
  }
  return left;
}
let shown = '';
for (;;) {
  const state = read('share:ctl:state');
  if (!state) throw new Error('보내는 중에 통계 참여가 꺼졌습니다.');
  const left = daysLeft(state);
  if (!left && state.told) break;
  const retry = read('share:ctl:retry')?.at ?? 0;
  const held =
    retry > Date.now() ? `, 서버가 받지 않아 ${new Date(retry).toLocaleTimeString('ko')}에 다시 보냅니다` : '';
  const now = `남은 날 ${left}일${held}`;
  if (now !== shown) console.log(`${now} (${seconds()})`);
  shown = now;
  await sleep(500);
}
console.log(`지난 ${LATE_DAYS}일과 오늘을 ${seconds()} 만에 모두 보냈습니다.`);
