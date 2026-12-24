// Rewrites the names Settings → Credits shows from GitHub. Run by hand before a release, with `gh` signed in as the
// sponsored account (no other account is shown its sponsors' tiers and activities):
//   node apps/desktop/scripts/update-credits.mjs
import { execFileSync } from 'node:child_process';
import { renameSync, rmSync, writeFileSync } from 'node:fs';
import { resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const MAINTAINER = 'JYP8877';
const REPOSITORY = 'tribgames/mixdog';
const NOT_CREDITED = new Set(['jyp8877', 'tempest1033', 'cursoragent']);
const CREDITS_FILE = fileURLToPath(new URL('../src/renderer/settings/credits.json', import.meta.url));

const connectionQuery = (field, nodes) => `query($login: String!, $endCursor: String) {
  user(login: $login) {
    connection: ${field} {
      totalCount
      pageInfo { hasNextPage endCursor }
      nodes { ${nodes} }
    }
  }
}`;
const LOGIN = '{ ... on User { login } ... on Organization { login } }';
const TIER = '{ monthlyPriceInDollars isOneTime }';
const SPONSORSHIPS = connectionQuery(
  'sponsorshipsAsMaintainer(first: 100, after: $endCursor, includePrivate: false, activeOnly: false)',
  `createdAt isActive privacyLevel tier ${TIER} sponsorEntity ${LOGIN}`
);
const ACTIVITIES = connectionQuery(
  'sponsorsActivities(first: 100, after: $endCursor, period: ALL, includePrivate: false)',
  `action timestamp sponsorsTier ${TIER} previousSponsorsTier ${TIER} sponsor ${LOGIN}`
);
// The other actions move no money of a known amount: PENDING_CHANGE only schedules a change that gets a row of its own
// when it takes effect, and REFUND names no sum.
const START = 'NEW_SPONSORSHIP';
const CHANGE = 'TIER_CHANGE';
const END = 'CANCELLED_SPONSORSHIP';

function runGh(args) {
  const output = execFileSync('gh', args, {
    encoding: 'utf8',
    maxBuffer: 64 * 1024 * 1024,
    stdio: ['ignore', 'pipe', 'inherit'],
  });
  return JSON.parse(output);
}

function readConnection(gh, query, name) {
  const pages = gh(['api', 'graphql', '--paginate', '--slurp', '-f', `login=${MAINTAINER}`, '-f', `query=${query}`]);
  const connections = pages.map((page) => page.data?.user?.connection);
  const nodes = connections.flatMap((connection) => connection?.nodes ?? []);
  // Without the rights to an entry GitHub answers null in its place, and no error.
  if (pages.some((page) => page.errors) || nodes.length !== connections[0]?.totalCount || nodes.includes(null)) {
    throw new Error(`GitHub did not return every entry of the ${name}.`);
  }
  return nodes;
}

function readLogin(account, name) {
  if (!account?.login) throw new Error(`GitHub returned an entry without a login in the ${name}.`);
  return account.login;
}

/** The first spelling of each login; GitHub treats logins as case-insensitive. */
function uniqueLogins(logins) {
  const seen = new Set();
  return logins.filter((login) => {
    const key = login.toLowerCase();
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/** The day `months` months after `start`, or that month's last day where it is shorter. */
function anniversary(start, months) {
  const date = new Date(start);
  const dayOfMonth = date.getUTCDate();
  date.setUTCMonth(date.getUTCMonth() + months);
  if (date.getUTCDate() !== dayOfMonth) date.setUTCDate(0);
  return date.getTime();
}

const utcDay = (time) => Math.floor(time / 86_400_000);

/** Dollars paid by one sponsor, from the activities in time order: a one-time tier once, a monthly tier at its start and
 *  on every anniversary up to `until`. */
function totalPaid(activities, until) {
  let paid = 0;
  let monthly = null;
  const charge = (isDue) => {
    while (monthly && isDue(anniversary(monthly.start, monthly.payments))) {
      paid += monthly.price;
      monthly.payments += 1;
    }
  };
  for (const { action, at, tier } of activities) {
    // Downgrades and cancellations take effect on a billing date, so one dated on an anniversary governs that payment.
    charge((due) => utcDay(due) < utcDay(at));
    if (action === END) {
      monthly = null;
      continue;
    }
    const price = tier.monthlyPriceInDollars;
    if (action === CHANGE && monthly && !tier.isOneTime) {
      monthly.price = price;
      continue;
    }
    paid += price;
    if (!tier.isOneTime) monthly = { start: at, payments: 1, price };
    else if (action === CHANGE) monthly = null;
  }
  charge((due) => due <= until);
  return paid;
}

function readActivities(gh) {
  const bySponsor = new Map();
  for (const activity of readConnection(gh, ACTIVITIES, 'sponsorship activities')) {
    const { action, timestamp, sponsor, sponsorsTier: tier, previousSponsorsTier: previousTier } = activity;
    if (![START, CHANGE, END].includes(action)) continue;
    const login = readLogin(sponsor, 'sponsorship activities').toLowerCase();
    const activities = bySponsor.get(login) ?? [];
    bySponsor.set(login, [...activities, { action, at: Date.parse(timestamp), tier, previousTier }]);
  }
  return bySponsor;
}

function readSponsors(gh, now) {
  const sponsorships = readConnection(gh, SPONSORSHIPS, 'sponsorships').filter(
    (sponsorship) => sponsorship.privacyLevel === 'PUBLIC'
  );
  const bySponsor = readActivities(gh);
  const sponsors = sponsorships.map(({ sponsorEntity, isActive, createdAt, tier }) => {
    const login = readLogin(sponsorEntity, 'sponsorships');
    const startedAt = Date.parse(createdAt);
    const activities = (bySponsor.get(login.toLowerCase()) ?? []).toSorted((a, b) => a.at - b.at);
    if (activities[0]?.action !== START) {
      activities.unshift({ action: START, at: startedAt, tier: activities[0]?.previousTier ?? tier });
    }
    if (activities.some((activity) => Number.isNaN(activity.at) || (activity.action !== END && !activity.tier))) {
      throw new Error(`GitHub returned no tier or date for ${login}; is gh signed in as ${MAINTAINER}?`);
    }
    // An ended sponsorship without a recorded end counts up to the last thing known of it.
    const paid = totalPaid(activities, isActive ? now : activities.at(-1).at);
    return { login, paid, isActive, startedAt };
  });
  sponsors.sort((a, b) => b.paid - a.paid || Number(b.isActive) - Number(a.isActive) || a.startedAt - b.startedAt);
  return uniqueLogins(sponsors.map(({ login }) => login));
}

function readContributors(gh) {
  const contributors = gh(['api', '--paginate', '--slurp', `repos/${REPOSITORY}/contributors?per_page=100`]).flat();
  if (!contributors.length) throw new Error('GitHub returned no contributors.');
  const people = contributors
    .map((contributor) => ({ ...contributor, login: readLogin(contributor, 'contributors') }))
    .filter(({ login, type }) => type !== 'Bot' && !login.endsWith('[bot]') && !NOT_CREDITED.has(login.toLowerCase()));
  people.sort((a, b) => b.contributions - a.contributions);
  return uniqueLogins(people.map(({ login }) => login));
}

/** Returns the exit code; the file changes only once both lists were read in full. */
export function main({ gh = runGh, file = CREDITS_FILE, now = Date.now() } = {}) {
  const temporary = `${file}.${process.pid}.tmp`;
  try {
    const credits = { sponsors: readSponsors(gh, now), contributors: readContributors(gh) };
    writeFileSync(temporary, `${JSON.stringify(credits, null, 2)}\n`);
    renameSync(temporary, file);
    console.log(`update-credits: ${credits.sponsors.length} sponsors, ${credits.contributors.length} contributors.`);
    return 0;
  } catch (error) {
    rmSync(temporary, { force: true });
    console.error(`update-credits: ${error.message}\nThe existing file was left as it is.`);
    return 1;
  }
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) process.exitCode = main();
