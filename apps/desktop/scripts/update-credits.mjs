// Rewrites the names Settings → Sponsors starts from with the list the home page publishes, read by the rules the app's
// core reads it by (shared_stats/people.rs). The release runs it before it bundles:
//   node apps/desktop/scripts/update-credits.mjs
import { renameSync, rmSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const SOURCE = 'https://mixdog.ai/people.json';
const TIMEOUT_MS = 5000;
const MAX_ANSWER = 64 * 1024;
const CREDITS_FILE = fileURLToPath(new URL('../src/renderer/settings/credits.json', import.meta.url));

/** The entries that can be GitHub logins, each once whatever its case. */
function logins(names) {
  if (!Array.isArray(names) || !names.every((name) => typeof name === 'string')) {
    throw new Error(`${SOURCE} is no list of names.`);
  }
  const seen = new Set();
  return names.filter((name) => {
    const key = name.toLowerCase();
    if (!/^[a-z0-9][a-z0-9-]{0,38}$/.test(key) || seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

async function readPeople(get) {
  const response = await get(SOURCE, { redirect: 'error', signal: AbortSignal.timeout(TIMEOUT_MS) });
  if (response.status !== 200) throw new Error(`${SOURCE} answered ${response.status}.`);
  const body = Buffer.from(await response.arrayBuffer());
  if (body.length > MAX_ANSWER) throw new Error(`${SOURCE} is too large.`);
  const { v, sponsors, contributors } = JSON.parse(body.toString('utf8'));
  if (v !== 1) throw new Error(`${SOURCE} is of an unknown version.`);
  return { sponsors: logins(sponsors), contributors: logins(contributors) };
}

/** As Biome formats it, so that unchanged names leave the committed file byte for byte. */
function creditsText(credits) {
  const lists = Object.entries(credits).map(([name, names]) => {
    const items = names.map((login) => JSON.stringify(login));
    const line = `  "${name}": [${items.join(', ')}]`;
    return line.length < 120 ? line : `  "${name}": [\n    ${items.join(',\n    ')}\n  ]`;
  });
  return `{\n${lists.join(',\n')}\n}\n`;
}

/** Never fails a build: without a good answer the file stays as it is. */
export async function main({ get = fetch, file = CREDITS_FILE } = {}) {
  const temporary = `${file}.${process.pid}.tmp`;
  try {
    const credits = await readPeople(get);
    writeFileSync(temporary, creditsText(credits));
    renameSync(temporary, file);
    console.log(`update-credits: ${credits.sponsors.length} sponsors, ${credits.contributors.length} contributors.`);
  } catch (error) {
    rmSync(temporary, { force: true });
    console.warn(`update-credits: ${error.message}\nThe existing file was left as it is.`);
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) await main();
