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

/** The order `people` come out in; each is [sponsorship, ...activities]. */
function order(t, people) {
  const { code, text, error } = run(t, {
    sponsorships: [connection(people.map(([row]) => row))],
    activities: [connection(people.flatMap(([, ...rows]) => rows).reverse())],
  });
  assert.equal(code, 0, error);
  return JSON.parse(text).sponsors;
}

/** Asserts what `person` has paid by placing them between one-time sponsors a dollar below and above. */
function assertPaid(t, dollars, [row, ...rows]) {
  const once = (login, price) => [
    sponsorship(login, '2026-01-01', { tier: oneTime(price) }),
    started(login, '2026-01-01', oneTime(price)),
  ];
  assert.deepEqual(order(t, [once('less', dollars - 1), [row, ...rows], once('more', dollars + 1)]), [
    'more',
    row.sponsorEntity.login,
    'less',
  ]);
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

test('a monthly sponsorship pays at its start and on each anniversary reached by now', async (t) => {
  await t.test('the anniversary is reached', (t) =>
    assertPaid(t, 15, [sponsorship('a', '2026-04-14'), started('a', '2026-04-14', monthly(5))])
  );
  await t.test('the next one is a day away', (t) =>
    assertPaid(t, 10, [sponsorship('a', '2026-04-16'), started('a', '2026-04-16', monthly(5))])
  );
  await t.test('a start on the 31st pays on the last day of a shorter month', (t) =>
    assertPaid(t, 30, [sponsorship('a', '2025-12-31'), started('a', '2025-12-31', monthly(5))])
  );
});

test('a one-time payment counts once per payment, beside a monthly tier too', (t) => {
  assertPaid(t, 24, [
    sponsorship('a', '2026-05-01'),
    started('a', '2026-02-01', oneTime(7)),
    started('a', '2026-05-01', monthly(5)),
    started('a', '2026-05-20', oneTime(7)),
  ]);
});

test('tier changes and ends apply from their own row; scheduled changes and refunds do not count', async (t) => {
  await t.test('a change prices the payments after it, one on the billing day included', (t) =>
    assertPaid(t, 5 + 20 + 20 + 8, [
      sponsorship('a', '2026-03-10', { tier: monthly(8) }),
      started('a', '2026-03-10', monthly(5)),
      activity('TIER_CHANGE', 'a', '2026-03-20', monthly(20), monthly(5)),
      activity('PENDING_CHANGE', 'a', '2026-05-12', monthly(8), monthly(20)),
      activity('TIER_CHANGE', 'a', '2026-06-10T18:00:00Z', monthly(8), monthly(20)),
    ])
  );
  await t.test('no payment on the billing day the sponsorship ends', (t) =>
    assertPaid(t, 10, [
      sponsorship('a', '2026-03-10', { isActive: false }),
      started('a', '2026-03-10', monthly(5)),
      activity('CANCELLED_SPONSORSHIP', 'a', '2026-05-10T18:00:00Z', monthly(5)),
      activity('REFUND', 'a', '2026-06-12', monthly(5)),
    ])
  );
  await t.test('a sponsorship taken up again pays from its new start', (t) =>
    assertPaid(t, 15, [
      sponsorship('a', '2026-01-01'),
      started('a', '2026-01-01', monthly(5)),
      activity('CANCELLED_SPONSORSHIP', 'a', '2026-02-01', monthly(5)),
      started('a', '2026-05-01', monthly(5)),
    ])
  );
  await t.test('an end without a row stops the count at the last known activity', (t) =>
    assertPaid(t, 5, [sponsorship('a', '2026-01-01', { isActive: false }), started('a', '2026-01-01', monthly(5))])
  );
});

test('a start missing from the activities is read from the sponsorship', async (t) => {
  await t.test('its own date and tier', (t) => assertPaid(t, 15, [sponsorship('a', '2026-04-01')]));
  await t.test('the tier before a recorded change', (t) =>
    assertPaid(t, 5 + 5 + 9, [
      sponsorship('a', '2026-04-01', { tier: monthly(9) }),
      activity('TIER_CHANGE', 'a', '2026-05-20', monthly(9), monthly(5)),
    ])
  );
});

test('contributors: by commit count, without the maintainers, cursoragent and bots', (t) => {
  const { code, text } = run(t, {
    contributors: [
      [
        contributor('JYP8877', 900),
        contributor('tempest1033', 800),
        contributor('github-actions[bot]', 700, 'Bot'),
        contributor('renamed-bot', 600, 'Bot'),
        contributor('second', 3),
        contributor('cursoragent', 6),
      ],
      [contributor('first', 40), contributor('third', 3)],
    ],
  });
  assert.equal(code, 0);
  assert.deepEqual(JSON.parse(text), { sponsors: ['only'], contributors: ['first', 'second', 'third'] });
});

test('a login appears once in a list, whatever its case', (t) => {
  const { code, text } = run(t, {
    sponsorships: [
      connection([sponsorship('Twice', '2026-01-01', { isActive: false }), sponsorship('twice', '2026-05-01')]),
    ],
    activities: [connection([started('twice', '2026-05-01', monthly(5))])],
    contributors: [[contributor('Again', 9), contributor('again', 2)]],
  });
  assert.equal(code, 0);
  assert.deepEqual(JSON.parse(text), { sponsors: ['twice'], contributors: ['Again'] });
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
