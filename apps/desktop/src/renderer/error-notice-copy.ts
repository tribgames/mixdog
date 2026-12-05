import { t } from './i18n';
import { localizedFailureHeadline } from './transcript-failure-text';

// Runtime phrases use explicit translation keys so catalog extraction keeps
// them even though the failure classifier itself runs outside the renderer.
const copy = new Map<string, () => string>([
  ['An attached image exceeds the provider limit.', () => t('An attached image exceeds the provider limit.')],
  [
    'Use smaller or fewer images, then try again.',
    () => t('Use smaller or fewer images, then try again.'),
  ],
  ['The request exceeds the size limit.', () => t('The request exceeds the size limit.')],
  [
    'Remove some attachments or shorten the message, then try again.',
    () => t('Remove some attachments or shorten the message, then try again.'),
  ],
  ['You reached the provider usage limit.', () => t('You reached the provider usage limit.')],
  [
    'Wait for the limit to reset, or choose another account.',
    () => t('Wait for the limit to reset, or choose another account.'),
  ],
  ['Check the connection, then try again.', () => t('Check the connection, then try again.')],
  ['Check your sign-in or API key, then try again.', () => t('Check your sign-in or API key, then try again.')],
  ['The provider rejected this request.', () => t('The provider rejected this request.')],
  ['Review the details, then try again.', () => t('Review the details, then try again.')],
  ['Sign-in expired.', () => t('Sign-in expired.')],
  ['Sign in again from Providers.', () => t('Sign in again from Providers.')],
  ['Something went wrong.', () => t('Something went wrong.')],
  ['Try again.', () => t('Try again.')],
  ['The provider is busy right now.', () => t('The provider is busy right now.')],
  ['Try again in a moment, or switch to another model.', () => t('Try again in a moment, or switch to another model.')],
  [
    'The provider is temporarily limiting requests.',
    () => t('The provider is temporarily limiting requests.'),
  ],
  ['Try again in a moment.', () => t('Try again in a moment.')],
  ["This model isn't included in your plan.", () => t("This model isn't included in your plan.")],
  [
    'Upgrade your plan, or choose another model or provider.',
    () => t('Upgrade your plan, or choose another model or provider.'),
  ],
  [
    'This provider account is out of credits or at its spend limit.',
    () => t('This provider account is out of credits or at its spend limit.'),
  ],
  [
    'Check your billing with the provider, then try again.',
    () => t('Check your billing with the provider, then try again.'),
  ],
  ["You don't have access to this resource.", () => t("You don't have access to this resource.")],
  [
    'Check your account permissions, or choose another model.',
    () => t('Check your account permissions, or choose another model.'),
  ],
  ['The conversation is too long for this model.', () => t('The conversation is too long for this model.')],
  ['Compact the conversation, or start a new one.', () => t('Compact the conversation, or start a new one.')],
  [
    'The provider refused this request under its safety policy.',
    () => t('The provider refused this request under its safety policy.'),
  ],
  ['Rephrase the request, or choose another model.', () => t('Rephrase the request, or choose another model.')],
  [
    'The requested service tier is unavailable right now.',
    () => t('The requested service tier is unavailable right now.'),
  ],
  ['Switch to the standard tier, or try again later.', () => t('Switch to the standard tier, or try again later.')],
  ["This model isn't available for this account.", () => t("This model isn't available for this account.")],
  [
    'Choose another model, or check the model and endpoint in Providers.',
    () => t('Choose another model, or check the model and endpoint in Providers.'),
  ],
  [
    "The provider couldn't find the requested model or endpoint.",
    () => t("The provider couldn't find the requested model or endpoint."),
  ],
  ['The provider rejected a tool definition.', () => t('The provider rejected a tool definition.')],
  [
    'Disable the tool or MCP server named in the details, then try again.',
    () => t('Disable the tool or MCP server named in the details, then try again.'),
  ],
]);

const TOOL_SURFACE_CODE = 'TOOL_SURFACE_EXCEEDS_CONTEXT';
const TOOL_SURFACE_MARK = new RegExp(`\\(${TOOL_SURFACE_CODE}\\)`);

// The runtime words this error in English with the sizes inline (and compaction
// cannot fix it). Each line is matched by shape and re-spoken through keyed
// copy; a line that does not match stays as the runtime wrote it.
const tokenCount = (value: string) => t('{{value}} tokens', { value });

const TOOL_SURFACE_HEADLINES = new Map<string, () => string>([
  [
    'Tool definitions and system context leave no room for conversation history',
    () => t('Tool definitions and system context leave no room for conversation history'),
  ],
  [
    'The configured compaction headroom leaves no room for conversation history',
    () => t('The configured compaction headroom leaves no room for conversation history'),
  ],
]);

const TOOL_SURFACE_REMEDIES = new Map<string, () => string>([
  [
    'Lower the configured headroom (compaction.reservedTokens or MIXDOG_AGENT_COMPACT_RESERVED_TOKENS), or use a model with a larger context window.',
    () =>
      t(
        'Lower the configured headroom (compaction.reservedTokens or MIXDOG_AGENT_COMPACT_RESERVED_TOKENS), or use a model with a larger context window.'
      ),
  ],
  [
    'Use a model with a larger context window, or send a smaller eager tool surface (disable MCP servers or custom tools this session does not need).',
    () =>
      t(
        'Use a model with a larger context window, or send a smaller eager tool surface (disable MCP servers or custom tools this session does not need).'
      ),
  ],
  [
    'Use a model with a larger context window, or send a smaller eager tool surface (disable MCP servers or custom tools this session does not need), or configure fewer reserved tokens (compaction.reservedTokens).',
    () =>
      t(
        'Use a model with a larger context window, or send a smaller eager tool surface (disable MCP servers or custom tools this session does not need), or configure fewer reserved tokens (compaction.reservedTokens).'
      ),
  ],
]);

function localizeToolSurfaceLine(line: string): string {
  const window = /^(.+): context window ([\d,]+) tokens, compaction boundary ([\d,]+) tokens\.$/.exec(line);
  if (window) {
    return t('{{target}}: context window {{window}}, compaction boundary {{boundary}}.', {
      target: window[1],
      window: tokenCount(window[2]),
      boundary: tokenCount(window[3]),
    });
  }
  const fixed =
    /^Fixed per-request overhead: tool definitions ([\d,]+) tokens \((\d+) tools\), protected system context ([\d,]+) tokens, configured headroom ([\d,]+) tokens; nothing remains for conversation history\.$/.exec(
      line
    );
  if (fixed) {
    return t(
      'Fixed per-request overhead: tool definitions {{tools}} ({{toolCount}} tools), protected system context {{system}}, configured headroom {{headroom}}; nothing remains for conversation history.',
      {
        tools: tokenCount(fixed[1]),
        toolCount: fixed[2],
        system: tokenCount(fixed[3]),
        headroom: tokenCount(fixed[4]),
      }
    );
  }
  const measured = /^The provider measured the last request at ([\d,]+) tokens\.$/.exec(line);
  if (measured) return t('The provider measured the last request at {{tokens}}.', { tokens: tokenCount(measured[1]) });
  if (line === 'Compacting the conversation history cannot reduce these.') {
    return t('Compacting the conversation history cannot reduce these.');
  }
  const largest = /^Largest tool definitions: (.+)\.$/.exec(line);
  if (largest) {
    const tools = largest[1]
      .split(/, (?=\S+ \([\d,]+ tokens\))/)
      .map((entry) => {
        const match = /^(\S+) \(([\d,]+) tokens\)$/.exec(entry);
        return match ? `${match[1]} (${tokenCount(match[2])})` : entry;
      })
      .join(', ');
    return t('Largest tool definitions: {{tools}}.', { tools });
  }
  return line;
}

/** The fixed tool-surface overflow in the UI language: its headline (with the
 *  typed code), the remedy as the next step, and the sizes as the details.
 *  Null for any other failure. */
export function localizeToolSurfaceError(details: string): { summary: string; recovery: string; body: string } | null {
  if (!TOOL_SURFACE_MARK.test(details)) return null;
  const lines = details
    .replace(/^\s*Error:\s*/, '')
    .split('\n')
    .map((line) => line.trim())
    .filter(Boolean);
  const head = new RegExp(`^(.*) \\(${TOOL_SURFACE_CODE}\\)\\.$`).exec(lines[0] ?? '');
  if (!head) return null;
  const headline = TOOL_SURFACE_HEADLINES.get(head[1])?.() ?? head[1];
  let recovery = '';
  const body: string[] = [];
  for (const line of lines.slice(1)) {
    const remedy = TOOL_SURFACE_REMEDIES.get(line);
    if (remedy) recovery = remedy();
    else body.push(localizeToolSurfaceLine(line));
  }
  return { summary: `${headline} (${TOOL_SURFACE_CODE})`, recovery, body: body.join('\n') };
}

const ROUTE_FALLBACK_REASONS = new Map<string, () => string>([
  ['usage limit reached', () => t('usage limit reached')],
  ['peak 2x hours', () => t('peak 2x hours')],
  ['not included in the plan', () => t('not included in the plan')],
  ['out of credits', () => t('out of credits')],
  ['rate-limited', () => t('rate-limited')],
  ['unavailable', () => t('unavailable')],
  ['sign-in failed', () => t('sign-in failed')],
  ['access denied', () => t('access denied')],
  ['model not available', () => t('model not available')],
  ['context too long', () => t('context too long')],
]);
const ROUTE_FALLBACK_NOTICE_RE = new RegExp(
  `^(.+) (${[...ROUTE_FALLBACK_REASONS.keys()].join('|')}) — switched to (.+)\\.$`
);

/** The runtime's model-fallback notice (`<from> <reason> — switched to <to>.`)
 *  in the UI language; null for any other notice. */
export function localizeRouteFallbackNotice(text: string): string | null {
  const match = ROUTE_FALLBACK_NOTICE_RE.exec(text);
  if (!match) return null;
  const reason = ROUTE_FALLBACK_REASONS.get(match[2])?.() ?? match[2];
  return t('{{from}} {{reason}} — switched to {{to}}.', { from: match[1], reason, to: match[3] });
}

const HEARTBEAT_BREAKER_NOTICE_RE =
  /^Heartbeat: the Maintainer model gave (\d+) (unusable replies|failed calls) in a row, so heartbeat checks no longer ask it until (?:Mixdog|the app) restarts or its model changes\. Only failing routines wake Mixy meanwhile\.$/;

/** The heartbeat's circuit-breaker warning (session-runtime/mixy-heartbeat.mjs,
 *  a notice in Mixy's chat) in the UI language; null for any other notice. */
export function localizeHeartbeatBreakerNotice(text: string): string | null {
  const match = HEARTBEAT_BREAKER_NOTICE_RE.exec(text);
  if (!match) return null;
  const failures = match[1];
  return match[2] === 'unusable replies'
    ? t(
        'Heartbeat: the Maintainer model gave {{failures}} unusable replies in a row, so heartbeat checks no longer ask it until the app restarts or its model changes. Only failing routines wake Mixy meanwhile.',
        { failures }
      )
    : t(
        'Heartbeat: the Maintainer model gave {{failures}} failed calls in a row, so heartbeat checks no longer ask it until the app restarts or its model changes. Only failing routines wake Mixy meanwhile.',
        { failures }
      );
}

/** The next-step line of a described error, in the UI language. */
export function localizeErrorRecovery(presentation: {
  recovery: string;
  recoveryTemplate?: string;
  params?: Record<string, string> | null;
}): string {
  const { recovery, recoveryTemplate, params } = presentation;
  if (recoveryTemplate === 'Try again in {{wait}}.') return t('Try again in {{wait}}.', params ?? {});
  if (recoveryTemplate === 'Resets at {{time}}. Switch accounts or providers to continue now.') {
    return t('Resets at {{time}}. Switch accounts or providers to continue now.', params ?? {});
  }
  return localizeErrorCopy(recovery);
}

export function localizeErrorCopy(text: string): string {
  return copy.get(text)?.() ?? localizedFailureHeadline(text);
}

const DREAMINA_OVER_LIMIT_WITH_COST_RE =
  /^This (generation|promotion|rework) costs up to (\d+) credits, above the limit of (\d+) credits per generation\. Nothing was spent\. Raise the limit in (?:Extensions|Settings) → Connectors → Dreamina\.$/;
const DREAMINA_OVER_LIMIT_RE =
  /^This (generation|promotion|rework) costs more than the limit of (\d+) credits per generation\. Nothing was spent\. Raise the limit in (?:Extensions|Settings) → Connectors → Dreamina\.$/;
const DREAMINA_TRANSPARENT_OVER_LIMIT_RE =
  /^This transparent generation costs up to (\d+) credits plus background removal, which leaves no room under the limit of (\d+) credits per generation\. Nothing was spent\. Raise the limit in (?:Extensions|Settings) → Connectors → Dreamina\.$/;

/** Dreamina's per-run credit-limit refusal (check_credit_limit / credit_limit_failure) in the UI language;
 *  null for any other failure. */
export function localizeDreaminaCreditLimitError(details: string): { summary: string; recovery: string } | null {
  const text = details
    .replace(/^(?:Error invoking remote method ['"][^'"]+['"]:\s*)?(?:Error:\s*)?/i, '')
    .trim();
  const recovery = () => t('Raise the limit in Extensions → Connectors → Dreamina.');
  const withCost = DREAMINA_OVER_LIMIT_WITH_COST_RE.exec(text);
  if (withCost) {
    const [, subject, cost, limit] = withCost;
    if (subject === 'promotion') {
      return {
        summary: t('Full render up to {{cost}} credits (limit {{limit}}). Nothing spent.', { cost, limit }),
        recovery: recovery(),
      };
    }
    if (subject === 'rework') {
      return {
        summary: t('Edit up to {{cost}} credits (limit {{limit}}). Nothing spent.', { cost, limit }),
        recovery: recovery(),
      };
    }
    return {
      summary: t('Up to {{cost}} credits (limit {{limit}}). Nothing spent.', { cost, limit }),
      recovery: recovery(),
    };
  }
  const overLimit = DREAMINA_OVER_LIMIT_RE.exec(text);
  if (overLimit) {
    const [, subject, limit] = overLimit;
    if (subject === 'promotion') {
      return {
        summary: t('Full render over {{limit}}-credit limit. Nothing spent.', { limit }),
        recovery: recovery(),
      };
    }
    if (subject === 'rework') {
      return {
        summary: t('Edit over {{limit}}-credit limit. Nothing spent.', { limit }),
        recovery: recovery(),
      };
    }
    return {
      summary: t('Over {{limit}}-credit limit. Nothing spent.', { limit }),
      recovery: recovery(),
    };
  }
  const transparent = DREAMINA_TRANSPARENT_OVER_LIMIT_RE.exec(text);
  if (transparent) {
    const [, cost, limit] = transparent;
    return {
      summary: t('Up to {{cost}} credits + cutout (limit {{limit}}). Nothing spent.', { cost, limit }),
      recovery: recovery(),
    };
  }
  return null;
}
