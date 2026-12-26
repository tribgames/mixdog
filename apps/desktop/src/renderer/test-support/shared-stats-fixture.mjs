// Published shared statistics in the server's shapes, complete; a test takes away what it is about.
import { toolModulesSource } from './test-dom.mjs';

const MODELS = [
  { model: 'claude-opus-5-6', maker: 'anthropic', effort: 'high' },
  { model: 'gpt-6.3-astra', maker: 'openai', effort: 'high' },
  { model: 'gemini-4-neon', maker: 'google', effort: 'medium' },
];
const days = (count, value) => Array.from({ length: count }, () => value);
const ranked = (rows) => rows.map((row, index) => ({ ...row, rank: index + 1, move: 0 }));

const efforts = (...rows) =>
  rows.map(([kept, limit], index) => ({
    ...{
      effort: ['low', 'medium', 'high'][index],
      kept,
      limit,
      ms: 90_000 * (index + 1),
      tokens: 40_000 * (index + 1),
    },
  }));

/** Eight providers, best value first; what their plans are called and cost. */
export const PROVIDERS = [
  ['antigravity', 47, ['ai-ultra-20x', 'ai-pro']],
  ['anthropic', 39, ['pro', 'max']],
  ['openai', 28, ['pro-100', 'plus']],
  ['meta', 18, ['power']],
  ['xai', 14, ['ultra', 'super', 'premium', 'plus']],
  ['command-code', 11, ['pro']],
  ['opencode', 6, ['go', 'go-plus']],
  ['cursor', 5, ['pro']],
];

export function sharedFigures(period = 7, over = {}) {
  const curves = period === 1 ? {} : { course: days(period, 20) };
  return {
    v: 1,
    kind: 'mixdog-stats',
    period,
    from: '2026-12-18',
    to: '2026-12-24',
    picks: {
      lead: { rows: ranked(MODELS.map((row, index) => ({ ...row, share: 40 - index * 10 }))) },
      worker: { rows: ranked([{ ...MODELS[1], share: 55 }]) },
    },
    share: {
      all: { rows: ranked(MODELS.map((row, index) => ({ ...row, share: 50 - index * 10, gain: 0, ...curves }))) },
      lead: {
        rows: ranked(MODELS.map((row, index) => ({ ...row, share: 50 - index * 10, gain: index * 1.2, ...curves }))),
      },
    },
    speed: {
      all: MODELS.map((row, index) => ({
        ...row,
        kept: 84 - index,
        taskLimit: 2 + index,
        taskMs: 400_000,
        taskTokens: 210_000,
        tokS: 78,
        ttftMs: 2400,
      })),
      lead: MODELS.map((row, index) => ({ ...row, kept: 84 - index, taskLimit: 2 + index, taskMs: 400_000 })),
    },
    languages: [
      { lang: 'csharp', rows: MODELS.map(({ model, maker }, index) => ({ model, maker, kept: 90 - index })) },
    ],
    plans: {
      rows: PROVIDERS.slice(0, 6).map(([provider, , tiers], index) => ({
        provider,
        share: [40, 30, 15, 8, 6, 1][index],
        tiers: tiers.map((tier) => ({ tier, share: 100 / tiers.length })),
      })),
    },
    mix: {
      rows: ranked([
        { members: ['anthropic', 'openai'], share: 60 },
        { members: ['anthropic'], share: 40 },
      ]),
    },
    extensions: ranked([
      { id: 'git', on: 92, used: 70 },
      { id: 'media', on: 30, used: 10 },
    ]),
    connectors: ranked([
      { id: 'gmail', on: 41, used: 30 },
      { id: 'notion', on: 20, used: 12 },
    ]),
    ...(period === 1
      ? {}
      : {
          trend: MODELS.map(({ model, maker }) => ({
            model,
            maker,
            kept: days(period, 84),
            taskMs: days(period, 400_000),
            tokS: days(period, 78),
          })),
          sweet: [
            { ...MODELS[2], sweet: null, efforts: efforts([80, 0.5], [80.4, 0.51]) },
            { ...MODELS[0], sweet: 'medium', efforts: efforts([77, 0.45], [84, 0.5], [85, 1]) },
          ],
          value: valueRows(6, period),
        }),
    ...over,
  };
}

/** The plan values of the first `count` providers. */
export const valueRows = (count, period = 7) =>
  PROVIDERS.slice(0, count).flatMap(([provider, factor, tiers]) =>
    tiers.map((tier, index) => ({
      provider,
      tier,
      usd: 20,
      factor: factor - index,
      move: 0,
      course: days(period, factor - index),
    }))
  );

const OAUTH = { anthropic: 'anthropic-oauth', openai: 'openai-oauth', antigravity: 'antigravity-oauth' };
const RUNS = {
  anthropic: ['claude-opus-5-6'],
  openai: ['gpt-6.3-astra'],
  antigravity: ['gemini-4-neon', 'claude-opus-5-6'],
};
const effortOptions = ['low', 'medium', 'high'].map((value) => ({ value, label: value }));

/** The models a person can use with these subscriptions connected. */
export const modelsOf = (connected) =>
  connected.flatMap((key) =>
    RUNS[key].map((model) => ({ provider: OAUTH[key], id: model, model, display: model, effortOptions }))
  );

/** The app's host as the statistics use it. `answers` has what the core says for a period; `calls` keeps what is written. */
export function sharedStatsHost({ connected = ['anthropic', 'openai'], answers = {} } = {}) {
  const calls = [];
  const options = modelsOf(connected);
  const source = toolModulesSource();
  const lead = { provider: 'anthropic-oauth', model: 'claude-sonnet-5', effort: 'high' };
  source.publish({ git: { installed: true, enabled: true }, media: { installed: true, enabled: false } });
  source.publishSection('agents', [{ id: 'worker', name: 'Worker', routeConfigured: true, route: lead }]);
  source.publishSection('webSearch', {});
  source.publishSection('presets', [{ id: 'workflow-lead', ...lead }]);
  source.publishSection('providerSetup', {
    oauth: Object.entries(OAUTH).map(([key, id]) => ({ id, authenticated: connected.includes(key) })),
    api: [],
    local: [],
  });
  const replies = { listProviderModels: options, listWebSearchModels: options, mcpStatus: { servers: [] } };
  return {
    calls,
    asked: [],
    readCapabilities(requests) {
      return Promise.all(
        requests.map(async ({ capability, args }) => {
          const { period } = args[0];
          this.asked.push([capability, period]);
          const answer = (await answers[period]) ?? { figures: sharedFigures(period) };
          return { ok: true, value: { sharing: { offered: true, joined: true }, unreachable: false, ...answer } };
        })
      );
    },
    async invokeCapability({ capability, args }) {
      if (/^(set|toggle|begin|add)/.test(capability)) calls.push([capability, ...args]);
      return { value: replies[capability] ?? {} };
    },
    listProviderModels: async () => options,
    getSnapshot: async () => lead,
    readSettings: async () => ({}),
    updateSetting: async (key, value) => ({ [key]: value }),
    sections: source.sections,
  };
}
