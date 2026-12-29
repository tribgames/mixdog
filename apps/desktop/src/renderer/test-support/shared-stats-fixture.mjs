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
    effort: ['low', 'medium', 'high'][index],
    kept,
    limit,
    ms: 90_000 * (index + 1),
    tokens: 40_000 * (index + 1),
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
    ...(period === 1 && { days: ['2026-12-24', '2026-12-23', '2026-12-21'] }),
    share: {
      all: { rows: ranked(MODELS.map((row, index) => ({ ...row, share: 50 - index * 10, gain: 0, ...curves }))) },
      lead: {
        rows: ranked(MODELS.map((row, index) => ({ ...row, share: 50 - index * 10, gain: index * 1.2, ...curves }))),
      },
      worker: { rows: ranked([{ ...MODELS[1], share: 100, ...curves }]) },
    },
    speed: {
      all: MODELS.map((row, index) => ({
        ...row,
        kept: 84 - index,
        taskLimit: 2 + index,
        taskMs: 400_000,
        taskTokens: 210_000,
        tokS: 78,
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
    value: valueRows(6, period),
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
      worth: 20 * (factor - index),
      factor: factor - index,
      ...(period > 1 && { move: 0, course: days(period, factor - index) }),
    }))
  );

const OAUTH = { anthropic: 'anthropic-oauth', openai: 'openai-oauth', antigravity: 'antigravity-oauth' };
const RUNS = {
  anthropic: ['claude-opus-5-6'],
  openai: ['gpt-6.3-astra'],
  antigravity: ['gemini-4-neon', 'claude-opus-5-6'],
};
const effortOptions = ['low', 'medium', 'high'].map((value) => ({ value, label: value }));

/** The models a person can use with these subscriptions connected; all of them can be left to the automatic effort. */
export const modelsOf = (connected) =>
  connected.flatMap((key) =>
    RUNS[key].map((model) => ({
      provider: OAUTH[key],
      id: model,
      model,
      display: model,
      effortOptions,
      autoEffortCapable: true,
    }))
  );

export const LEAD = { provider: 'anthropic-oauth', model: 'claude-sonnet-5', effort: 'high' };
export const FOLLOWS_MAIN = { provider: 'default', model: 'default' };
const MODULES = {
  git: { installed: true, enabled: true },
  media: { installed: true, enabled: false },
  autoEffort: { installed: true, enabled: true },
};

/** The figures of one day before today. */
export const figuresOfDay = (day, over) => sharedFigures(1, { from: day, to: day, days: undefined, ...over });

/** The app's host as the statistics use it. `answers` has what the server says for a period or a day, `kept` what the core
 *  holds of it; `calls` keeps what is written, which its sections then hold. `modules`, `mcpStatus` and `settings`: null is what the host never says. */
export function sharedStatsHost({
  connected = ['anthropic', 'openai'],
  answers = {},
  kept = {},
  lead = LEAD,
  agents = [{ id: 'worker', label: 'Worker', custom: true, kind: null, routeConfigured: true, route: LEAD }],
  webSearch = FOLLOWS_MAIN,
  models: options = modelsOf(connected),
  searchModels = options,
  modules = MODULES,
  settings = {},
  mcpStatus = { servers: [] },
  failing = [],
  awaits,
} = {}) {
  const calls = [];
  const source = toolModulesSource();
  let main = lead;
  if (modules) source.publish(modules);
  source.publishSection('agents', agents);
  source.publishSection('webSearch', webSearch);
  source.publishSection('presets', [{ id: 'workflow-lead', ...lead }]);
  source.publishSection('providerSetup', {
    oauth: Object.entries(OAUTH).map(([key, id]) => ({ id, authenticated: connected.includes(key) })),
    api: [],
    local: [],
  });
  const never = new Promise(() => {});
  const replies = {
    listProviderModels: options,
    listWebSearchModels: searchModels,
    getToolModuleSettings: modules ?? never,
    mcpStatus: mcpStatus ?? never,
    setAgentRoute(id, route) {
      const saved = agents.map((agent) => (agent.id === id ? { ...agent, routeConfigured: true, route } : agent));
      source.publishSection('agents', saved);
      return route;
    },
    setWebSearchRoute(route) {
      source.publishSection('webSearch', route);
      return route;
    },
    setRoute({ provider, model, effort, effortAuto }) {
      main = { provider, model, effort, effortAuto };
      const preset = { id: 'workflow-lead', ...main };
      source.publishSection('presets', [preset]);
      return { ...main, preset };
    },
  };
  return {
    calls,
    asked: [],
    /** What the core still waits for after joining: the first `report`, or the `file` with it. */
    awaits,
    routeAutoEffort: true,
    readCapabilities(requests) {
      return Promise.all(
        requests.map(async ({ capability, args }) => {
          const { period, day, held } = args[0];
          const span = day ?? period;
          const sharing = { offered: true, joined: true, awaits: this.awaits };
          if (held) return { ok: true, value: { sharing, figures: kept[span] } };
          this.asked.push([capability, span]);
          const answer = (await answers[span]) ?? { figures: sharedFigures(day ? 1 : period) };
          return { ok: true, value: { sharing, unreachable: false, ...answer } };
        })
      );
    },
    async invokeCapability({ capability, args = [] }) {
      if (/^(set|toggle|begin|add)/.test(capability)) calls.push([capability, ...args]);
      if (failing.includes(capability)) throw new Error(`${capability} was refused`);
      const reply = replies[capability] ?? {};
      return { value: await (typeof reply === 'function' ? reply(...args) : reply) };
    },
    listProviderModels: async () => options,
    getSnapshot: async () => main,
    readSettings: async () => settings ?? never,
    updateSetting: async (key, value) => ({ [key]: value }),
    sections: source.sections,
  };
}
