import { useEffect, useRef, useState } from 'react';

import { t } from '../i18n';
import type { PanelContext, RecordValue } from './capability-data';
import { record, rows } from '../record-utils';
import { Entries, Entry } from '../ui/entries';
import { FieldNote } from '../ui/field';
import { PasswordField, TextField } from '../ui/fields';
import { Row } from '../ui/group';
import { Segmented } from '../ui/segments';

const ENV_CHECK_DEBOUNCE_MS = 300;
// The primary key and its additional keys make provider-accounts.mjs MAX_ACCOUNTS (20).
const MAX_EXTRA_KEYS = 19;

/** One additional key row: `id` for a saved key (a blank value keeps it), `apiKey` as typed. */
export type ExtraKeyRow = { id?: string; apiKey: string };

/** The provider's saved additional keys, by id only (values never reach the renderer). */
export function extraKeyRows(provider?: RecordValue): ExtraKeyRow[] {
  return rows(provider?.extraApiKeys).flatMap((row): ExtraKeyRow[] =>
    typeof row.id === 'string' ? [{ id: row.id, apiKey: '' }] : []
  );
}

/** The save input's `extraApiKeys`: a saved key keeps its id, a blank new row is dropped. */
export function extraKeysInput(values: ExtraKeyRow[]): RecordValue[] {
  return values
    .filter((row) => row.id || row.apiKey.trim())
    .map((row) => ({ ...(row.id ? { id: row.id } : {}), ...(row.apiKey.trim() ? { apiKey: row.apiKey } : {}) }));
}

/** "Additional keys": masked rows tried in order once a key hits its usage limit. */
export function CustomProviderExtraKeys({
  values,
  disabled,
  onChange,
}: {
  values: ExtraKeyRow[];
  disabled: boolean;
  onChange(values: ExtraKeyRow[]): void;
}) {
  return (
    <Row
      title={t('Additional keys')}
      description={t('Additional keys are used in order when one hits its usage limit.')}
      layout="wide"
    >
      <Entries
        addLabel={t('Add key')}
        disabled={disabled || values.length >= MAX_EXTRA_KEYS}
        onAdd={() => onChange([...values, { apiKey: '' }])}
      >
        {values.map((row, index) => (
          <Entry
            // biome-ignore lint/suspicious/noArrayIndexKey: key rows are edited by position and never reorder.
            key={index}
            removeLabel={t('Remove additional key {{number}}', { number: String(index + 1) })}
            disabled={disabled}
            onRemove={() => onChange(values.filter((_, rowIndex) => rowIndex !== index))}
          >
            <PasswordField
              label={t('Additional key {{number}}', { number: String(index + 1) })}
              value={row.apiKey}
              disabled={disabled}
              autoComplete="new-password"
              placeholder={row.id ? t('Leave blank to keep the saved key') : t('API key')}
              onChange={(value) =>
                onChange(values.map((entry, rowIndex) => (rowIndex === index ? { ...entry, apiKey: value } : entry)))
              }
            />
          </Entry>
        ))}
      </Entries>
    </Row>
  );
}

/** Debounced presence check of the named API key variable (on open and on
 *  typing): null while unchecked, unknown, or with no name to check. */
export function useKeyEnvPresence(run: PanelContext['run'], uid: string, checkedName: string): boolean | null {
  const [envFound, setEnvFound] = useState<boolean | null>(null);
  const runRef = useRef(run);
  runRef.current = run;
  useEffect(() => {
    setEnvFound(null);
    if (!checkedName) return;
    let stale = false;
    const timer = setTimeout(() => {
      runRef.current('checkCustomProviderKeyEnv', [checkedName], `custom-env-${uid}`, false, true, 'throw').then(
        (result) => {
          if (!stale) setEnvFound(record(result).found === true);
        },
        () => {
          if (!stale) setEnvFound(null);
        }
      );
    }, ENV_CHECK_DEBOUNCE_MS);
    return () => {
      stale = true;
      clearTimeout(timer);
    };
  }, [checkedName, uid]);
  return envFound;
}

/** The API key source (typed in, or read from an environment variable), its
 *  field, and the variable's presence hint. */
export function CustomProviderKeyFields({
  envMode,
  envName,
  envValid,
  envFound,
  apiKey,
  keyless,
  disabled,
  needsKey,
  keepsSavedKey,
  onEnvMode,
  onEnvName,
  onApiKey,
}: {
  envMode: boolean;
  envName: string;
  envValid: boolean;
  envFound: boolean | null;
  apiKey: string;
  keyless: boolean;
  disabled: boolean;
  needsKey: boolean;
  /** A blank key keeps the provider's saved one. */
  keepsSavedKey: boolean;
  onEnvMode(env: boolean): void;
  onEnvName(name: string): void;
  onApiKey(key: string): void;
}) {
  const keyPlaceholder = keepsSavedKey ? t('Leave blank to keep the saved key') : t('API key');
  const envHint = envFound
    ? t('Environment variable found. The key is read each time and is not stored.')
    : t('{{name}} was not found yet. If you just set it, restart the app to apply it.', { name: envName.trim() });
  return (
    <Row
      title={envMode ? t('API key environment variable') : t('API key')}
      layout="wide"
      side={
        <Segmented
          size="sm"
          label={t('API key source')}
          value={envMode ? 'env' : 'typed'}
          disabled={disabled || keyless}
          options={[
            { value: 'typed', label: t('Direct input') },
            { value: 'env', label: t('Environment variable') },
          ]}
          onChange={(next) => onEnvMode(next === 'env')}
        />
      }
    >
      {envMode ? (
        <TextField
          mono
          value={envName}
          disabled={disabled || keyless}
          required={!keyless}
          invalid={envName.trim() !== '' && !envValid}
          autoComplete="off"
          spellCheck={false}
          placeholder="MY_API_KEY"
          onChange={onEnvName}
        />
      ) : (
        <PasswordField
          value={apiKey}
          disabled={disabled || keyless}
          required={!keyless && needsKey}
          autoComplete="new-password"
          placeholder={keyPlaceholder}
          onChange={onApiKey}
        />
      )}
      {envMode && !keyless && envFound !== null && (
        <div role="status">
          <FieldNote>{envHint}</FieldNote>
        </div>
      )}
    </Row>
  );
}
