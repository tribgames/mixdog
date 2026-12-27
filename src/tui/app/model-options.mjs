import { theme } from '../theme.mjs';
import { displayModelName, effortDisplayLabel } from '../../../packages/protocol-client/src/rows/model-display.mjs';
import { isRollingModelAlias } from '../lib/model-alias.mjs';
import { providerDisplayName } from '../lib/provider-display-name.mjs';
import { DAYBREAK_PROVIDER, daybreakBlueOn } from '../lib/openai-daybreak.mjs';

export const parsedModelVersion = (id) => {
  const text = String(id || '').toLowerCase();
  const claude = text.match(/^claude-[a-z]+-(\d+)(?:[-.](\d+))?/);
  if (claude) return [Number(claude[1]) || 0, Number(claude[2]) || 0];
  const compact = text.match(
    /(?:^|[-_])(?:o|gpt|grok|qwen|llama|mistral|gemma|phi|glm)(\d+)(?:\.(\d+))?(?:\.(\d{1,3}))?/
  );
  const version = compact || text.match(/(?:^|[-_v])(\d+)(?:\.(\d+))?(?:\.(\d{1,3}))?/);
  if (!version) return [];
  return version
    .slice(1)
    .filter((v) => v != null)
    .map((v) => Number(v) || 0);
};

export const releaseTime = (m) => {
  if (m?.releaseDate) {
    const t = Date.parse(m.releaseDate);
    if (Number.isFinite(t)) return t;
  }
  const created = Number(m?.created);
  if (Number.isFinite(created) && created > 0) {
    return created < 1_000_000_000_000 ? created * 1000 : created;
  }
  const dated = String(m?.id || '').match(/(?:^|-)(\d{4})(\d{2})(\d{2})(?:$|-)/);
  if (!dated) return 0;
  return Date.parse(`${dated[1]}-${dated[2]}-${dated[3]}`) || 0;
};

export const isClaudeModel = (m) => {
  const provider = String(m?.provider || '').toLowerCase();
  const id = String(m?.id || '').toLowerCase();
  return provider.includes('anthropic') && /^claude-[a-z]+-/.test(id);
};

export const modelVersion = (m) => {
  const fromId = parsedModelVersion(m?.id);
  return fromId.length ? fromId : parsedModelVersion(m?.display || m?.name);
};

export const compareModelVersion = (a, b) => {
  const va = modelVersion(a);
  const vb = modelVersion(b);
  if (va.length === 0 && vb.length === 0) return 0;
  if (va.length === 0) return 1;
  if (vb.length === 0) return -1;
  for (let i = 0; i < Math.max(va.length, vb.length); i += 1) {
    const delta = (vb[i] || 0) - (va[i] || 0);
    if (delta) return delta;
  }
  return 0;
};

export const compareModelRecency = (a, b) => {
  if (isClaudeModel(a) && isClaudeModel(b)) {
    if (!!a?.latest !== !!b?.latest) return a?.latest ? -1 : 1;
    const versionDelta = compareModelVersion(a, b);
    if (versionDelta) return versionDelta;
    const ta = releaseTime(a);
    const tb = releaseTime(b);
    if (ta !== tb) return tb - ta;
    return String(a?.display || a?.id || '').localeCompare(String(b?.display || b?.id || ''));
  }

  const ta = releaseTime(a);
  const tb = releaseTime(b);
  const versionDelta = compareModelVersion(a, b);
  // Release dates win only when both sides have one; sparse OAuth catalogs
  // must not sink undated (often newest) models below dated/latest ones.
  if (ta > 0 && tb > 0 && ta !== tb) return tb - ta;
  if (versionDelta) return versionDelta;
  if (!!a?.latest !== !!b?.latest) return a?.latest ? -1 : 1;
  if (ta !== tb) return tb - ta;
  return String(a?.display || a?.id || '').localeCompare(String(b?.display || b?.id || ''));
};

export const modelFamily = (m) => {
  const text = String(m?.id || m?.display || '').toLowerCase();
  const claude = text.match(/^claude-([a-z]+)/);
  if (claude) return claude[1];
  if (m?.family) return String(m.family).toLowerCase();
  const first = text.match(/^[a-z]+(?:-[a-z]+)?/);
  return first ? first[0] : 'model';
};

export const modelContextWindow = (m) => {
  const raw = Number(m?.contextWindow);
  const n = Number.isFinite(raw) && raw > 0 ? raw : 0;
  if (n > 0) return n;
  const id = String(m?.id || '').toLowerCase();
  const version = parsedModelVersion(id);
  if (isClaudeModel(m)) {
    if ((version[0] || 0) >= 5) return 1_000_000;
    if (/^claude-(opus|sonnet)-4-(6|7|8)(?:$|-)/.test(id)) return 1_000_000;
  }
  return 0;
};

export const formatContextWindow = (tokens) => {
  const n = Number(tokens);
  if (!Number.isFinite(n) || n <= 0) return '';
  // Some providers (Gemini) report binary windows (1_048_576 / 131_072);
  // display exact powers of two with 1024-based units so they read
  // 1M / 128k, not 1.049M / 131k. (Power-of-two check avoids misfiring on
  // decimal windows like 128_000 that happen to divide by 1024.)
  const unit = n >= 1024 && (n & (n - 1)) === 0 ? 1024 : 1000;
  const mega = unit * unit;
  if (n >= mega) {
    const m = n / mega;
    const label = Number.isInteger(m) ? m.toFixed(0) : m.toFixed(3).replace(/0+$/, '').replace(/\.$/, '');
    return `${label}M Context`;
  }
  return `${Math.round(n / unit)}k Context`;
};

export const modelFamilyLimit = (provider, family) => {
  const p = String(provider || '').toLowerCase();
  if (!p.includes('anthropic')) return 8;
  if (family === 'opus') return 3;
  return 1;
};

export const normalizeModelOptions = (models) => {
  if (!Array.isArray(models)) return [];
  const providers = new Map();
  for (const model of models) {
    if (!model?.provider || !model?.id) continue;
    if (!providers.has(model.provider)) providers.set(model.provider, new Map());
    const families = providers.get(model.provider);
    const family = modelFamily(model);
    if (!families.has(family)) families.set(family, []);
    families.get(family).push(model);
  }

  const normalized = [];
  for (const [provider, families] of providers.entries()) {
    const providerModels = [];
    for (const [family, group] of families.entries()) {
      const limit = modelFamilyLimit(provider, family);
      // Version limits must not hide rolling routes, even when several
      // vendors' "~..." IDs share the fallback family.
      let versions = 0;
      providerModels.push(
        ...group
          .slice()
          .sort(compareModelRecency)
          .filter((model) => isRollingModelAlias(model.id) || versions++ < limit)
      );
    }
    normalized.push(...providerModels.sort(compareModelRecency));
  }
  return normalized;
};

// Provider display names live in runtime/shared so error text can name the provider too.
export { providerDisplayName };

export { effortDisplayLabel };

export const fastDisplayLabel = (enabled = true) => `Fast ${enabled ? 'On' : 'Off'}`;

export const modelDescription = (m) =>
  [String(m?.description || '').trim(), m.fastCapable ? 'Fast Available' : ''].filter(Boolean).join(' · ');

const modelRecordDisplayName = (model) => displayModelName(model?.id, model?.provider, model?.display || model?.name);

// Daybreak Blue reads as part of the model ("GPT-6 Sol Blue"), ahead of effort.
const routeModelDisplayName = (route) =>
  [
    displayModelName(route?.model, route?.provider, route?.modelDisplay || ''),
    route?.provider === DAYBREAK_PROVIDER && daybreakBlueOn(route?.modelParameters) ? 'Blue' : '',
  ]
    .filter(Boolean)
    .join(' ');

export const buildProviderModelItems = (models, provider, currentRoute = null) => {
  const providerModels = models.filter((model) => model.provider === provider);
  return providerModels.map((model) => ({
    value: `model:${model.provider}:${model.id}`,
    label: modelRecordDisplayName(model),
    marker: currentRoute?.provider === model.provider && currentRoute?.model === model.id ? '✓' : '',
    markerColor: theme.success,
    description: modelDescription(model),
    _action: 'select-model',
    _provider: model.provider,
    _modelId: model.id,
    _model: model,
  }));
};

// The configured speed tier: Ultrafast when the fast route asks for it.
const routeSpeedLabel = (route) => {
  if (!route?.fast) return '';
  return route.modelParameters?.serviceTier === 'ultrafast' ? 'Ultrafast' : 'Fast';
};

// Model · Effort · Fast/Ultrafast, dropping the empty parts.
const routeModelDetails = (route) =>
  [routeModelDisplayName(route), route.effort ? effortDisplayLabel(route.effort) : '', routeSpeedLabel(route)]
    .filter(Boolean)
    .join(' · ');

export const routeModelLabel = (route) => (route?.model ? routeModelDetails(route) : '(unset)');

export const agentModelProfile = (route) => (route?.model ? routeModelDetails(route) : '');

export const agentModelParts = (route) => [
  { text: route?.model ? routeModelDisplayName(route) : '', width: 17 },
  { text: route?.effort ? effortDisplayLabel(route.effort) : '', width: 6 },
  { text: routeSpeedLabel(route), width: 9 },
];

export const routeFromModel = (model, effort = null) => ({
  provider: model.provider,
  model: model.id,
  ...(effort && effort !== 'auto' ? { effort } : {}),
});
