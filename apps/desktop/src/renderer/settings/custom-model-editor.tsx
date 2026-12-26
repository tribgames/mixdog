import { useId, useState } from 'react';

import { t } from '../i18n';
import { Dialog } from '../ui/dialog';
import { TextField } from '../ui/fields';
import { Group, Row } from '../ui/group';
import { Button } from '../ui/primitives';
import { Segmented } from '../ui/segments';
import type { RecordValue } from './capability-data';
import { record } from '../record-utils';
import { errorMessage } from '../editor-pane-session-errors';
import { WordedError } from '../ErrorNotice';
import { pairRecord, pairRows, type PairRow } from './pair-list-rows';
import {
  blockedModelHeader,
  ModelRequestHeaders,
  parseRequestBody,
  RequestBodyField,
  requestBodyText,
  RequestOptionsSection,
} from './custom-request-options';
import { Switch } from '../ui/switch';
import { Select } from '../ui/select';

const REASONING_LEVELS = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'] as const;
type ReasoningLevel = (typeof REASONING_LEVELS)[number];

const isLevel = (value: unknown): value is ReasoningLevel => REASONING_LEVELS.includes(value as ReasoningLevel);

const rankedLevels = (levels: readonly ReasoningLevel[]) => REASONING_LEVELS.filter((item) => levels.includes(item));

function toggleLevel(levels: readonly ReasoningLevel[], level: ReasoningLevel): ReasoningLevel[] {
  return rankedLevels(levels.includes(level) ? levels.filter((item) => item !== level) : [...levels, level]);
}

function wireFormatOptions(protocol: string) {
  return [
    { value: 'standard', label: t('Standard') },
    ...(protocol === 'openai-chat' ? [{ value: 'deepseek', label: t('DeepSeek format') }] : []),
  ];
}

function effectiveLevels(row: RecordValue): ReasoningLevel[] {
  const source = Array.isArray(row.reasoningLevels)
    ? row.reasoningLevels
    : Array.isArray(row.reasoningOptions)
      ? row.reasoningOptions
      : [];
  return rankedLevels(source.filter(isLevel));
}

type Patch = Record<string, unknown>;

interface ModelOverrideInput {
  patch: Patch;
  reasoning: Patch;
  levels: ReasoningLevel[];
  wireValues: Record<string, string>;
  bodyText: string;
  storedBody: string;
  headerRows: PairRow[];
  storedHeaders: PairRow[];
}

/** Shapes the pending edits into the save patch; a null value resets the stored override to inherited. */
function buildModelOverridePatch(input: ModelOverrideInput): { out: Patch } | { error: string } {
  const { reasoning, levels, wireValues, bodyText, storedBody, headerRows, storedHeaders } = input;
  const out: Patch = { ...input.patch };
  for (const key of ['contextWindow', 'maxOutputTokens']) {
    const value = out[key];
    if (value === undefined || value === null) continue;
    const parsed = Number(String(value).trim());
    if (String(value).trim() === '') out[key] = null;
    else if (!Number.isSafeInteger(parsed) || parsed <= 0) {
      return { error: t('{{name}} must be a positive whole number.', { name: key }) };
    } else out[key] = parsed;
  }
  if (typeof out.name === 'string') out.name = out.name.trim() || null;
  if (Object.keys(reasoning).length) {
    const next: Patch = { ...reasoning };
    const pruned = (values: Record<string, string>) =>
      Object.fromEntries(
        Object.entries(values).filter(
          ([level, value]) => levels.includes(level as ReasoningLevel) && String(value).trim() !== ''
        )
      );
    if (next.wireValues && typeof next.wireValues === 'object') {
      next.wireValues = pruned(next.wireValues as Record<string, string>);
    } else if (Array.isArray(next.levels) && !('wireValues' in next)) {
      // New levels drop the wire values of levels no longer listed.
      const kept = pruned(wireValues);
      if (Object.keys(kept).length !== Object.keys(wireValues).length)
        next.wireValues = Object.keys(kept).length ? kept : null;
    }
    out.reasoning = next;
  }
  if (bodyText !== storedBody) {
    const { value } = parseRequestBody(bodyText);
    out.requestBody = Object.keys(value).length ? value : null;
  }
  if (JSON.stringify(headerRows) !== JSON.stringify(storedHeaders)) {
    let values: Record<string, string>;
    try {
      values = pairRecord(headerRows, t('Headers for this model only'));
    } catch (reason) {
      return { error: errorMessage(reason) };
    }
    out.requestHeaders = Object.keys(values).length ? values : null;
  }
  return { out };
}

export function CustomModelEditor({
  providerId,
  protocol,
  row,
  override,
  run,
  onClose,
  onSaved,
}: {
  providerId: string;
  protocol: string;
  row: RecordValue;
  override?: RecordValue;
  // biome-ignore lint/suspicious/noExplicitAny: callers pass any capability runner, down to a bare async callback.
  run: (capability: any, args?: unknown[], key?: string, refresh?: boolean, ...rest: any[]) => Promise<unknown>;
  onClose(): void;
  /** Receives the save's answer: the provider row as stored. */
  onSaved?(provider: RecordValue): void;
}) {
  const uid = useId();
  const modelId = String(row.id);
  const ov = override ?? {};
  const ovReasoning = record(ov.reasoning);
  // The stored override is what the model runs with, also when `row` predates
  // it: discovered rows reload only on the next discovery.
  const current: RecordValue = { ...row, ...ov };
  if (Array.isArray(ovReasoning.levels)) current.reasoningLevels = ovReasoning.levels;
  const custom = { ...record(row.customReasoning), ...ovReasoning };
  // Top-level patch and reasoning patch; a null value means "reset".
  const [patch, setPatch] = useState<Patch>({});
  const [reasoning, setReasoning] = useState<Patch>({});
  const [error, setError] = useState<unknown>(null);
  const [saving, setSaving] = useState(false);
  const storedBody = requestBodyText(ov.requestBody);
  const storedHeaders = pairRows(ov.requestHeaders);
  const [bodyText, setBodyText] = useState(storedBody);
  const [headerRows, setHeaderRows] = useState<PairRow[]>(storedHeaders);
  const bodyError = parseRequestBody(bodyText).error;
  const requestInvalid = bodyError !== '' || blockedModelHeader(headerRows) !== '';

  const has = (patchObj: Patch, key: string) => key in patchObj;
  const set = (key: string, value: unknown) => {
    setPatch((prev) => ({ ...prev, [key]: value }));
    setError('');
  };
  const setR = (key: string, value: unknown) => {
    setReasoning((prev) => ({ ...prev, [key]: value }));
    setError('');
  };
  const overridden = (value: unknown) => value !== undefined;
  /** Whether the model overrides `key`: the pending patch decides, else the stored override. */
  const overrides = (patchObj: Patch, stored: RecordValue, key: string) =>
    has(patchObj, key) ? patchObj[key] !== null : overridden(stored[key]);

  const hidden = has(patch, 'hidden') && patch.hidden !== null ? Boolean(patch.hidden) : current.hidden === true;
  // An override shows as the field's text; an inherited value only as its placeholder.
  const text = (key: 'name' | 'contextWindow' | 'maxOutputTokens') => {
    if (has(patch, key)) return patch[key] === null ? '' : String(patch[key]);
    return overridden(ov[key]) ? String(ov[key]) : '';
  };
  const inheritedText = (key: 'name' | 'contextWindow' | 'maxOutputTokens') => {
    // `row` carries the applied override; `row.inherited` is the value without it.
    const value = record(row.inherited)[key];
    return overrides(patch, ov, key) || !value ? t('Inherited') : String(value);
  };
  const levels: ReasoningLevel[] =
    has(reasoning, 'levels') && reasoning.levels !== null
      ? (reasoning.levels as ReasoningLevel[])
      : effectiveLevels(current);
  const wireFormat =
    has(reasoning, 'wireFormat') && reasoning.wireFormat !== null
      ? String(reasoning.wireFormat)
      : String(custom.wireFormat || 'standard');
  const wireValues = (
    has(reasoning, 'wireValues') && reasoning.wireValues !== null ? reasoning.wireValues : (custom.wireValues ?? {})
  ) as Record<string, string>;
  const replay =
    has(reasoning, 'replay') && reasoning.replay !== null ? Boolean(reasoning.replay) : custom.replay === true;

  // The levels row shows a short summary; a model that never set any inherits.
  const levelsSummary = levels.length
    ? levels.join(' · ')
    : overrides(reasoning, ovReasoning, 'levels')
      ? t('None')
      : t('Inherited');

  // Tri-state image input: no override = Auto (catalog / default), else on / off.
  const visionValue = has(patch, 'supportsVision') ? patch.supportsVision : ov.supportsVision;
  const visionChoice = visionValue === true ? 'on' : visionValue === false ? 'off' : 'auto';
  const visionOptions = [
    { value: 'auto', label: t('Auto') },
    { value: 'on', label: t('On') },
    { value: 'off', label: t('Off') },
  ];

  // A field's reset action exists only while the model overrides that field.
  const reset = (apply: () => void, isOverride: boolean, label: string) =>
    isOverride && (
      <Button
        variant="quiet"
        disabled={saving}
        aria-label={t('Reset {{name}} to inherited', { name: label })}
        onClick={apply}
      >
        {t('Reset')}
      </Button>
    );

  const save = async () => {
    const built = buildModelOverridePatch({
      patch,
      reasoning,
      levels,
      wireValues,
      bodyText,
      storedBody,
      headerRows,
      storedHeaders,
    });
    if ('error' in built) {
      setError(new WordedError(built.error));
      return;
    }
    const out = built.out;
    if (!Object.keys(out).length) {
      onClose();
      return;
    }
    setSaving(true);
    try {
      const saved = await run(
        'updateCustomProviderModel',
        [providerId, modelId, out],
        `custom-model-${uid}`,
        true,
        true,
        'throw'
      );
      onSaved?.(record(saved));
      onClose();
    } catch (reason) {
      setError(reason);
      setSaving(false);
    }
  };

  const textRow = (key: 'name' | 'contextWindow' | 'maxOutputTokens', label: string) => (
    <Row title={label} layout="auto">
      {reset(() => set(key, null), overrides(patch, ov, key), label)}
      <TextField
        width={220}
        inputMode={key === 'name' ? undefined : 'numeric'}
        value={text(key)}
        placeholder={inheritedText(key)}
        disabled={saving}
        autoComplete="off"
        onChange={(value) => set(key, value)}
      />
    </Row>
  );
  return (
    <Dialog
      size="middle"
      title={t('Edit model {{name}}', { name: modelId })}
      locked={saving}
      onClose={onClose}
      onSubmit={() => void save()}
      main={{ label: t('Save'), disabled: requestInvalid }}
      error={error ? { error } : undefined}
    >
      <Group>
        <Row title={t('Hide this model')} layout="auto">
          <Switch checked={hidden} disabled={saving} optimistic={false} onChange={(next) => set('hidden', next)} />
        </Row>
        {textRow('name', t('Display name'))}
        {textRow('contextWindow', t('Context window'))}
        {textRow('maxOutputTokens', t('Max output tokens'))}
        <Row title={t('Image input')} layout="auto">
          {reset(() => set('supportsVision', null), overrides(patch, ov, 'supportsVision'), t('Image input'))}
          <Segmented
            value={visionChoice}
            options={visionOptions}
            disabled={saving}
            onChange={(value) => set('supportsVision', value === 'on' ? true : value === 'off' ? false : null)}
          />
        </Row>
        <Row title={t('Reasoning levels')} layout="auto">
          {reset(() => setR('levels', null), overrides(reasoning, ovReasoning, 'levels'), t('Reasoning levels'))}
          {/* A checklist menu: the app's select menu in multi-select mode. */}
          <Select
            width={220}
            multiple
            values={levels}
            displayValue={levelsSummary}
            disabled={saving}
            menuMinWidth={180}
            options={REASONING_LEVELS.map((level) => ({ value: level, label: level }))}
            onChange={(level) => setR('levels', toggleLevel(levels, level as ReasoningLevel))}
          />
        </Row>
      </Group>
      <RequestOptionsSection
        hasValue={
          storedBody !== '' ||
          storedHeaders.length > 0 ||
          ['wireFormat', 'wireValues', 'replay'].some((key) => overridden(ovReasoning[key]))
        }
        hasError={requestInvalid}
      >
        <Row title={t('Wire format')} description={t('Reasoning format')} layout="auto">
          {reset(() => setR('wireFormat', null), overrides(reasoning, ovReasoning, 'wireFormat'), t('Wire format'))}
          <Segmented
            value={wireFormat}
            options={wireFormatOptions(protocol)}
            disabled={saving}
            onChange={(value) => setR('wireFormat', value)}
          />
        </Row>
        {levels.map((level, index) => (
          <Row key={level} title={t('Wire value for {{level}}', { level })} layout="auto">
            {index === 0 &&
              reset(() => setR('wireValues', null), overrides(reasoning, ovReasoning, 'wireValues'), t('Wire values'))}
            <TextField
              width={220}
              value={wireValues[level] ?? ''}
              disabled={saving}
              autoComplete="off"
              onChange={(value) => setR('wireValues', { ...wireValues, [level]: value })}
            />
          </Row>
        ))}
        <Row title={t('Replay reasoning content')} layout="auto">
          {reset(
            () => setR('replay', null),
            overrides(reasoning, ovReasoning, 'replay'),
            t('Replay reasoning content')
          )}
          <Switch checked={replay} disabled={saving} optimistic={false} onChange={(next) => setR('replay', next)} />
        </Row>
        <RequestBodyField
          text={bodyText}
          disabled={saving}
          error={bodyError}
          hint={t('JSON merged into this request; overrides provider.')}
          onChange={(next) => {
            setBodyText(next);
            setError('');
          }}
        />
        <ModelRequestHeaders
          rows={headerRows}
          disabled={saving}
          onChange={(next) => {
            setHeaderRows(next);
            setError('');
          }}
        />
      </RequestOptionsSection>
    </Dialog>
  );
}
