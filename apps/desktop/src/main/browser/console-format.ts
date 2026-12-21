export interface BrowserConsoleArgument {
  type?: string;
  subtype?: string;
  value?: unknown;
  description?: string;
  preview?: {
    description?: string;
    overflow?: boolean;
    properties?: Array<{ name?: string; value?: string }>;
  };
}

const MAX_PREVIEW_PROPERTIES = 12;

function formatArgument(argument: BrowserConsoleArgument | undefined): string {
  if (!argument) return '';
  if (argument.value !== undefined) {
    if (typeof argument.value === 'string') return argument.value;
    try {
      return JSON.stringify(argument.value) ?? String(argument.value);
    } catch {
      return String(argument.value);
    }
  }
  const preview = argument.preview;
  const properties = preview?.properties?.slice(0, MAX_PREVIEW_PROPERTIES) || [];
  if (properties.length) {
    const body = properties.map((property) => `${property.name}: ${property.value}`).join(', ');
    const overflow = preview?.overflow || (preview?.properties?.length || 0) > properties.length ? ', …' : '';
    const label = preview?.description && preview.description !== 'Object' ? `${preview.description} ` : '';
    return `${label}{${body}${overflow}}`;
  }
  return argument.description || preview?.description || argument.subtype || argument.type || '';
}

/** The most console text one call yields: what the console ledger reads of an entry. */
const MAX_CONSOLE_CALL_CHARS = 8_000;

/** Each argument's text is masked within this clip before the console budget
 *  is cut from the joined result. It is the per-string clip the engine lane
 *  redacted before, so every token or stored credential it masked is masked
 *  here too; the secret patterns have no longest match, so no smaller margin is exact. */
const MASKED_WINDOW_CHARS = 32 * 1024;

/** The arguments as text up to `budget`; the arguments after it are never formatted. */
function formatBounded(args: BrowserConsoleArgument[], budget: number): string {
  const parts: string[] = [];
  let used = 0;
  for (const argument of args) {
    if (used >= budget) break;
    const text = formatArgument(argument);
    if (!text) continue;
    parts.push(text.slice(0, budget - used));
    used += text.length + 1;
  }
  return parts.join(' ');
}

export function formatConsoleArguments(args: BrowserConsoleArgument[]): string {
  return formatBounded(args, MAX_CONSOLE_CALL_CHARS);
}

/** The arguments masked one by one, until the budget is filled or a window of
 *  their text was read: an argument is never cut before it is masked. */
function maskedConsoleText(args: BrowserConsoleArgument[], redact: (text: string) => string): string {
  const parts: string[] = [];
  let read = 0;
  let written = 0;
  for (const argument of args) {
    if (read >= MASKED_WINDOW_CHARS || written >= MAX_CONSOLE_CALL_CHARS) break;
    const text = formatArgument(argument).slice(0, MASKED_WINDOW_CHARS);
    if (!text) continue;
    read += text.length;
    const masked = redact(text);
    parts.push(masked);
    written += masked.length + 1;
  }
  return parts.join(' ').slice(0, MAX_CONSOLE_CALL_CHARS);
}

/** A `Runtime.consoleAPICalled` reduced to its text, the first script frame and
 *  what the router reads, so nothing downstream walks the arguments' previews. */
export function boundedConsoleCall(
  params: Record<string, unknown>,
  redact: (text: string) => string
): Record<string, unknown> {
  const args = Array.isArray(params.args) ? (params.args as BrowserConsoleArgument[]) : [];
  const frame = (params.stackTrace as { callFrames?: Array<{ url?: string; lineNumber?: number }> } | undefined)
    ?.callFrames?.find((candidate) => candidate.url);
  return {
    type: params.type,
    args: [{ type: 'string', value: maskedConsoleText(args, redact) }],
    timestamp: params.timestamp,
    executionContextId: params.executionContextId,
    ...(frame ? { stackTrace: { callFrames: [{ url: frame.url, lineNumber: frame.lineNumber }] } } : {}),
  };
}

/** Chromium counts lines from zero; a reader counts from one. */
export function formatConsoleSource(url: string, lineNumber?: unknown): string {
  if (!url) return '';
  const line = Number(lineNumber);
  return Number.isFinite(line) ? ` (${url}:${Math.trunc(line) + 1})` : ` (${url})`;
}
