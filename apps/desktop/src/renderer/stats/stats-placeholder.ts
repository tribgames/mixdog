// What stands under the bars while the figures load: nobody reads it, it gives the page its places and the bars their
// lengths.
import { readStatsFigures, type StatsFigures, type StatsPeriod } from './stats-figures';

const MODELS = [
  ['anthropic', 'claude-opus-5', 'high'],
  ['openai', 'gpt-6-sol', 'high'],
  ['google', 'gemini-3-pro', 'high'],
  ['anthropic', 'claude-haiku-5', 'low'],
  ['deepseek', 'deepseek-v4-flash', 'medium'],
  ['xai', 'grok-5', 'high'],
] as const;
const PLANS = [
  ['anthropic', 40, ['max', 'pro', 'ultra']],
  ['openai', 32, ['plus', 'pro-100', 'pro-200', 'business-standard']],
  ['antigravity', 12, ['ai-pro', 'ai-ultra-5x', 'ai-ultra-20x']],
  ['xai', 7, ['supergrok', 'supergrok-heavy']],
] as const;
const AGENTS = ['lead', 'web-search', 'explore', 'maintainer', 'worker', 'heavy-worker', 'reviewer', 'advisor'];
const ADDONS = {
  extensions: ['git', 'memory', 'browser', 'autoEffort', 'visualize', 'office', 'tidy', 'media', 'voice', 'computer'],
  connectors: ['gmail', 'notion', 'google-calendar', 'google-drive', 'jira', 'linear', 'supabase', 'vercel', 'sentry'],
};

function placeholder(days: StatsPeriod): StatsFigures | null {
  const level = (value: number) => Array.from({ length: days }, () => value);
  const rows = Array.from({ length: 14 }, (_, index) => {
    const [maker, name, effort] = MODELS[index % MODELS.length] ?? MODELS[0];
    const model = index < MODELS.length ? name : `${name}-${index}`;
    const share = 24 / (index + 1);
    // One model rose, so that the tile of the dashboard has a figure too.
    const course = index === 0 ? level(share).fill(share - 8.8, 0, 1) : level(share);
    return { maker, model, effort, share, rank: index + 1, move: 0, course };
  });
  const speed = { kept: 88.8, taskTokens: 188_000, taskLimit: 2.2, taskMs: 380_000, tokS: 88 };
  const speeds = rows.map(({ maker, model, effort }) => ({
    ...{ maker, model, ...speed },
    efforts: ['medium', effort].map((one) => ({ effort: one, ...speed })),
  }));
  const courses = (index: number, at: number) => ({
    kept: level(88 - index * 3 + at * 4),
    taskMs: level(380_000 - index * 36_000 - at * 20_000),
    tokS: level(84 - index * 8 + at * 4),
  });
  const addons = (ids: readonly string[]) =>
    ids.map((id, index) => ({ id, on: 88 - index * 8, used: 66 - index * 6, rank: index + 1, move: 0 }));
  const figures = {
    kind: 'mixdog-stats',
    v: 1,
    period: days,
    to: '2026-01-31',
    share: {
      ...Object.fromEntries(AGENTS.map((id) => [id, rows.slice(0, 3).map((row) => ({ ...row, share: 33 }))])),
      all: rows,
      lead: rows,
    },
    speed: Object.fromEntries(['all', ...AGENTS].map((id) => [id, speeds])),
    trend: rows.slice(0, 10).map(({ maker, model }, index) => ({
      maker,
      model,
      ...courses(index, 1),
      efforts: ['medium', 'high'].map((effort, at) => ({ effort, ...courses(index, at) })),
    })),
    sweet: rows.slice(0, 6).map(({ maker, model }) => ({
      maker,
      model,
      sweet: 'high',
      efforts: ['medium', 'high', 'xhigh'].map((effort) => ({
        ...{ effort, kept: 88.8, limit: 0.88, ms: 88_000, tokens: 88_000 },
      })),
    })),
    plans: {
      rows: PLANS.map(([provider, share, tiers]) => ({
        provider,
        share,
        tiers: tiers.map((tier) => ({ tier, share: 25 })),
      })),
    },
    mix: {
      rows: PLANS.flatMap(([one], at) => PLANS.slice(at).map(([other]) => (one === other ? [one] : [one, other])))
        .slice(0, 12)
        .map((members, index) => ({ members, share: 11.1, rank: index + 1, move: 0 })),
    },
    extensions: addons(ADDONS.extensions),
    connectors: addons(ADDONS.connectors),
    value: PLANS.flatMap(([provider, share, tiers]) =>
      tiers.map((tier, index) => ({
        provider,
        tier,
        usd: 20,
        worth: 880,
        factor: share + 10 - index * 4,
        course: level(share + 10 - index * 4),
      }))
    ),
  };
  return readStatsFigures(figures, days);
}
const made = new Map<number, StatsFigures | null>();
export function placeholderFigures(days: StatsPeriod): StatsFigures | null {
  if (!made.has(days)) made.set(days, placeholder(days));
  return made.get(days) ?? null;
}
