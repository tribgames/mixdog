// What a call sends (JSON), as the names and values its approval card lists.
import type { ApprovalFact } from './approval-prompt';
import { t } from './i18n';
import { describeSchedule } from './schedule-words';
import { asRecord } from './text-format';
import { toolActivityActionLabel, toolActivityFieldLabel } from './transcript-tool-format';

function factName(key: string): string {
  if (key === 'timezone') return t('Time zone');
  if (key === 'url') return t('Address');
  // An id names what it is the id of.
  return toolActivityFieldLabel(key.replace(/([a-z0-9])(?:_id|Id)$/, '$1'));
}

function plainValue(value: unknown): string {
  if (typeof value === 'boolean') return value ? t('On') : t('Off');
  if (value === null || value === undefined) return t('None');
  return typeof value === 'object' ? JSON.stringify(value) : String(value);
}

interface Sent {
  label: string;
  value: string;
  path: string[];
}

/** A chain with one child at each step reads as its first name; anything wider as its own names. */
function collect(value: unknown, path: string[], label: string, out: Sent[]): void {
  if (Array.isArray(value) && value.some((item) => item !== null && typeof item === 'object')) {
    for (const [index, item] of value.entries()) {
      const name = value.length > 1 ? `${label} ${index + 1}` : label;
      collect(item, [...path.slice(0, -1), name], name, out);
    }
    return;
  }
  const parts = Array.isArray(value) ? [] : Object.entries(asRecord(value) ?? {});
  if (!parts.length) {
    const text = Array.isArray(value) && value.length ? value.map(plainValue).join(', ') : plainValue(value);
    out.push({ label, path, value: text });
    return;
  }
  for (const [key, item] of parts) {
    const name = factName(key);
    collect(item, [...path, name], parts.length === 1 ? label : name, out);
  }
}

/** The setup tool groups what it sends under its own argument names; those and its action are the title's to say. */
function setupParts(sent: Record<string, unknown>): Sent[] {
  const { action, automationKind: _kind, ...groups } = sent;
  const out: Sent[] = [];
  if (typeof action === 'string' && !['save_automation', 'set_desktop_settings'].includes(action)) {
    out.push({ label: t('Action'), path: [t('Action')], value: toolActivityActionLabel(action) });
  }
  for (const [key, group] of Object.entries(groups)) {
    const entry = asRecord(group);
    if (!entry) {
      collect(group, [factName(key)], factName(key), out);
      continue;
    }
    for (const [name, value] of Object.entries(entry)) {
      const timed = action === 'save_automation' && typeof value === 'string';
      if (timed && name === 'time')
        out.push({ label: t('Time'), path: [t('Time')], value: describeSchedule({ whenCron: value }) });
      else if (timed && name === 'at')
        out.push({ label: t('Time'), path: [t('Time')], value: describeSchedule({ whenAt: value }) });
      else collect(value, [factName(name)], factName(name), out);
    }
  }
  return out;
}

/** `sent` as names and values; a name two values share is spelled out with what it stands under. */
export function sentFacts(tool: string, sent: Record<string, unknown>): ApprovalFact[] {
  const facts: Sent[] = [];
  if (tool === 'setup') facts.push(...setupParts(sent));
  else {
    for (const [key, value] of Object.entries(sent)) {
      if (key === 'action' && typeof value === 'string')
        facts.push({ label: t('Action'), path: [t('Action')], value: toolActivityActionLabel(value) });
      else collect(value, [factName(key)], factName(key), facts);
    }
  }
  const shared = (label: string) => facts.filter((fact) => fact.label === label).length > 1;
  return facts.map(({ label, value, path }) => ({ label: shared(label) ? path.join(' › ') : label, value }));
}
