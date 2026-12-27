import assert from 'node:assert/strict';
import { mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import test from 'node:test';
import { main } from './update-credits.mjs';

const NOW = Date.parse('2026-06-15T00:00:00Z');
const monthly = (monthlyPriceInDollars) => ({ monthlyPriceInDollars, isOneTime: false });
const oneTime = (monthlyPriceInDollars) => ({ monthlyPriceInDollars, isOneTime: true });
const sponsorship = (login, createdAt = '2026-06-01', extra = {}) => ({
  createdAt: `${createdAt}T12:00:00Z`,
  isActive: true,
  privacyLevel: 'PUBLIC',
  tier: monthly(5),
  sponsorEntity: { login },
  ...extra,
});
const activity = (action, login, day, sponsorsTier, previousSponsorsTier = null) => ({
  action,
  timestamp: day.includes('T') ? day : `${day}T12:00:10Z`,
  sponsor: { login },
  sponsorsTier,
  previousSponsorsTier,
});
const started = (login, day, tier) => activity('NEW_SPONSORSHIP', login, day, tier);
const contributor = (login, contributions, type = 'User') => ({ login, contributions, type });
const connection = (nodes, totalCount = nodes.length) => ({ data: { user: { connection: { totalCount, nodes } } } });

const answers = {
  sponsorships: [connection([sponsorship('only')])],
  activities: [connection([started('only', '2026-06-01', monthly(5))])],
  contributors: [[contributor('only', 1)]],
};

/** A `gh` that serves the fixture answers and accepts only the three reads the script makes. */
function fakeGh(overrides = {}) {
  const served = { ...answers, ...overrides };
  return (args) => {
    const query = args.find((arg) => arg.startsWith('query='));
    let answer = served.contributors;
    if (query?.includes('sponsorshipsAsMaintainer(')) answer = served.sponsorships;
    else if (query?.includes('sponsorsActivities(')) answer = served.activities;
    else assert.ok(args.includes('repos/tribgames/mixdog/contributors?per_page=100'), args.join(' '));
    if (answer instanceof Error) throw answer;
    return answer;
  };
}

function run(t, overrides) {
  const directory = mkdtempSync(join(tmpdir(), 'mixdog-credits-'));
  t.after(() => rmSync(directory, { recursive: true, force: true }));
  t.mock.method(console, 'log', () => {});
  const errors = t.mock.method(console, 'error', () => {});
  const file = join(directory, 'credits.json');
  writeFileSync(file, 'the previous file');
  const code = main({ gh: fakeGh(overrides), file, now: NOW });
  return {
    code,
    text: readFileSync(file, 'utf8'),
    files: readdirSync(directory),
    error: errors.mock.calls.map(({ arguments: [message] }) => message).join('\n'),
  };
}

test('sponsors: total paid first, then active before ended, then the earlier start; private ones never', (t) => {
  const ended = { isActive: false, tier: oneTime(10) };
  const { code, text } = run(t, {
    sponsorships: [
      connection([sponsorship('late', '2026-05-02'), sponsorship('ended', '2026-01-01', ended)], 5),
      connection(
        [
          sponsorship('early', '2026-05-01'),
          sponsorship('hidden', '2026-01-01', { privacyLevel: 'PRIVATE' }),
          sponsorship('most', '2026-04-01'),
        ],
        5
      ),
    ],
    activities: [
      connection([started('early', '2026-05-01', monthly(5)), started('late', '2026-05-02', monthly(5))], 4),
      connection([started('ended', '2026-01-01', oneTime(10)), started('Most', '2026-04-01', monthly(5))], 4),
    ],
  });
  assert.equal(code, 0);
  assert.deepEqual(JSON.parse(text).sponsors, ['most', 'early', 'late', 'ended']);
  assert.doesNotMatch(text, /hidden|\b(5|10|15)\b|2026/);
});

test('a failed or partial answer leaves the file as it was and exits non-zero', async (t) => {
  const cases = {
    'gh fails on the sponsorships': { sponsorships: new Error('gh: HTTP 502') },
    'gh fails on the activities': { activities: new Error('gh: HTTP 504') },
    'gh fails on the contributors': { contributors: new Error('gh: HTTP 403') },
    'errors beside data': {
      sponsorships: [{ ...connection([sponsorship('only')]), errors: [{ message: 'partial' }] }],
    },
    'no account': { sponsorships: [{ data: { user: null } }] },
    'a page is missing': { sponsorships: [connection([sponsorship('only')], 2)] },
    'a sponsor is hidden from this sign-in': {
      sponsorships: [connection([sponsorship('x', '2026-06-01', { sponsorEntity: null })])],
    },
    'an activity is withheld': { activities: [connection([null])] },
    'an activity page is missing': { activities: [connection([], 1)] },
    'an activity without its sponsor': { activities: [connection([{ ...started('x', '2026-06-01'), sponsor: null }])] },
    'an activity without its tier': { activities: [connection([started('only', '2026-06-01', null)])] },
    'signed in as another account': {
      sponsorships: [connection([sponsorship('only', '2026-06-01', { tier: null })])],
      activities: [connection([])],
    },
    'no contributors': { contributors: [[]] },
    'a contributor without a login': { contributors: [[contributor('only', 1), { contributions: 1, type: 'User' }]] },
  };
  for (const [name, overrides] of Object.entries(cases)) {
    await t.test(name, (t) => {
      const { code, text, files, error } = run(t, overrides);
      assert.equal(code, 1);
      assert.equal(text, 'the previous file');
      assert.deepEqual(files, ['credits.json']);
      assert.match(error, /^update-credits: /);
    });
  }
});
