// What a call sends (JSON), as the names and values its approval card lists.
import type { ApprovalFact } from './approval-prompt';
import { t } from './i18n';
import { describeSchedule, scheduleMoment } from './schedule-words';
import { asRecord } from './text-format';
import {
  toolActivityActionLabel,
  toolActivityFieldLabel,
  toolActivityFieldValue,
  toolActivityMaskSecrets,
} from './transcript-tool-format';

function factName(key: string): string {
  if (key === 'timezone') return t('Time zone');
  if (key === 'url') return t('Address');
  // An id names what it is the id of.
  const name = toolActivityFieldLabel(key.replace(/([a-z0-9])(?:_id|Id)$/, '$1'));
  return name.trim() ? name : JSON.stringify(key);
}

function plainValue(value: unknown): string {
  if (typeof value === 'boolean') return value ? t('On') : t('Off');
  if (Array.isArray(value) && value.length) return value.map(plainValue).join(', ');
  if (value === null || value === undefined || value === '' || typeof value === 'object') return t('None');
  return String(value);
}

interface Sent {
  /** The names it stands under, outermost first, its own last; and the keys they are the names of. */
  names: string[];
  keys: string[];
  value: string;
}

function collect(value: unknown, names: string[], keys: string[], out: Sent[]): void {
  if (Array.isArray(value) && value.some((item) => item !== null && typeof item === 'object')) {
    for (const [index, item] of value.entries()) {
      const nth = (path: string[]) =>
        value.length > 1 ? path.with(-1, `${path[path.length - 1]} ${index + 1}`) : path;
      collect(item, nth(names), nth(keys), out);
    }
    return;
  }
  const parts = Array.isArray(value) ? [] : Object.entries(asRecord(value) ?? {});
  if (!parts.length) {
    const timeout = keys[keys.length - 1] === 'timeout_ms';
    out.push({ names, keys, value: timeout ? toolActivityFieldValue('timeout_ms', value) : plainValue(value) });
  }
  for (const [key, item] of parts) collect(item, [...names, factName(key)], [...keys, key], out);
}

/** The argument a setup action keeps its values under, where the card's title already says which that is. */
const TITLED_GROUPS = new Map([
  ['save_automation', 'entry'],
  ['set_desktop_settings', 'desktop'],
]);

/** When a schedule runs, in the schedule screen's words; '' when they cannot say it. */
function scheduleTime(key: string, value: unknown): string {
  if (key === 'everyMinutes') return Number(value) > 0 ? describeSchedule({ everyMinutes: value }) : '';
  if (typeof value !== 'string') return '';
  if (key === 'firstAt') return scheduleMoment(value);
  if (key === 'time') return describeSchedule({ whenCron: value });
  return key === 'at' && !Number.isNaN(Date.parse(value)) ? describeSchedule({ whenAt: value }) : '';
}

/** The setup tool's call, less what its title says. */
function setupParts({ action, automationKind, ...sent }: Record<string, unknown>): Sent[] {
  const out: Sent[] = [];
  const titled = TITLED_GROUPS.get(String(action));
  if (action !== undefined && !titled) {
    out.push({ names: [t('Action')], keys: ['action'], value: toolActivityActionLabel(plainValue(action)) });
  }
  if (
    automationKind !== undefined &&
    !(titled === 'entry' && ['schedule', 'webhook'].includes(String(automationKind)))
  ) {
    collect(automationKind, [factName('automationKind')], ['automationKind'], out);
  }
  for (const [key, group] of Object.entries(sent)) {
    const entry = Object.entries((key === titled && !Array.isArray(group) && asRecord(group)) || {});
    if (!entry.length) collect(group, [factName(key)], [key], out);
    for (const [name, value] of entry) {
      const time = titled === 'entry' ? scheduleTime(name, value) : '';
      if (time) out.push({ names: [name === 'firstAt' ? t('First run') : t('Time')], keys: [name], value: time });
      else collect(value, [factName(name)], [name], out);
    }
  }
  return out;
}

/** Groups that say nothing of what stands in them. */
const WRAPPER_KEYS = new Set([
  ...['properties', 'settings', 'options', 'config', 'configuration', 'attributes', 'fields'],
  ...['params', 'parameters', 'args', 'arguments', 'input'],
]);

const tally = (labels: string[]) => {
  const counts = new Map<string, number>();
  for (const label of labels) counts.set(label, (counts.get(label) ?? 0) + 1);
  return (label: string) => counts.get(label) ?? 0;
};

/** What each part reads under: its path, since a flag alone does not say what it lets happen ("Delete › All"), less the bare
 *  wrappers and any name said again further in; the whole path, then the keys themselves, where two would read alike.
 *  `taken`: the labels of the card's other rows. */
function rowLabels(parts: Sent[], taken: string[]): string[] {
  const read = (path: string[]) => path.join(' › ');
  let labels = parts.map(({ names, keys }) =>
    read(
      names.filter(
        (name, index) =>
          index === names.length - 1 || !(WRAPPER_KEYS.has(keys[index]) || names.includes(name, index + 1))
      )
    )
  );
  for (const longer of ['names', 'keys'] as const) {
    const shown = tally([...taken, ...labels]);
    labels = labels.map((label, index) => (shown(label) > 1 ? read(parts[index][longer]) : label));
  }
  return labels;
}
/** `sent` as names and values, its secrets masked. `taken`: the labels of the card's other rows. */
export function sentFacts(tool: string, given: Record<string, unknown>, taken: string[] = []): ApprovalFact[] {
  const sent = asRecord(toolActivityMaskSecrets(given, tool)) ?? {};
  const parts: Sent[] = [];
  if (tool === 'setup') parts.push(...setupParts(sent));
  else {
    for (const [key, value] of Object.entries(sent)) {
      if (key === 'action' && typeof value === 'string' && value)
        parts.push({ names: [t('Action')], keys: [key], value: toolActivityActionLabel(value) });
      else collect(value, [factName(key)], [key], parts);
    }
  }
  const labels = rowLabels(parts, taken);
  return parts.map(({ value }, index) => ({ label: labels[index], value }));
}
