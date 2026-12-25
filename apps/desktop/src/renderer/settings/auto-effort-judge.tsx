import { useMemo, useState } from 'react';

import type { DesktopModelSelection } from '../../shared/contract';
import { t } from '../i18n';
import { customProviderDisplayNames, filterConfiguredModels } from '../model-catalog';
import { ModelRouteEditor } from '../ModelRouteEditor';
import { OpenSelect } from '../OpenSelect';
import { normalizeModelOptions } from '../provider-display';
import { record } from '../record-utils';
import { useSidebarReferences } from '../sidebar-reference-cache';
import type { CapabilityApi, RecordValue } from './capability-data';
import { ExtensionAction, ExtensionItemRow } from './extension-detail';

/** Saves the changed fields, and the API key where one is given. `refused`: why the address was not taken, in words; any
 *  other failure is told by its toast. */
export type SaveJudge = (patch: RecordValue, key?: string) => Promise<{ saved: boolean; refused?: string }>;

const API_ADDRESS = 'https://api.typesafe.ai';
const API_MODEL = 'jev-latest';
const MODEL_KEYS = ['quickProviderModels', 'providerSetup'] as const;

function JudgeModel({
  api,
  route,
  disabled,
  onSave,
}: {
  api: CapabilityApi;
  route: RecordValue;
  disabled: boolean;
  onSave: SaveJudge;
}) {
  const { values } = useSidebarReferences(api, MODEL_KEYS, true);
  const models = useMemo(
    () => filterConfiguredModels(normalizeModelOptions(values.quickProviderModels), values.providerSetup),
    [values.quickProviderModels, values.providerSetup]
  );
  const providerNames = useMemo(() => customProviderDisplayNames(values.providerSetup), [values.providerSetup]);
  // A route without an effort runs at Low.
  const value = { ...route, effectiveEffort: route.effort || 'low' } as unknown as DesktopModelSelection;
  return (
    <span className="auto-effort-judge-route">
      <ModelRouteEditor
        dropdown
        ariaLabel={t('Model')}
        models={models}
        providerNames={providerNames}
        value={value}
        disabled={disabled}
        catalogLoaded={models.length > 0}
        onChange={({ provider, model, effort, fast, modelParameters }) =>
          void onSave({
            route: {
              provider,
              model,
              ...(effort ? { effort } : {}),
              ...(fast === undefined ? {} : { fast }),
              ...(modelParameters ? { modelParameters } : {}),
            },
          })
        }
      />
    </span>
  );
}

/** A text setting saved on Enter or when the field is left; a refused one stays in the field to be corrected. */
function JudgeText({
  label,
  value,
  placeholder,
  disabled,
  onEdit,
  onSave,
}: {
  label: string;
  value: string;
  placeholder: string;
  disabled: boolean;
  onEdit?(): void;
  onSave(value: string): ReturnType<SaveJudge>;
}) {
  const [draft, setDraft] = useState<string | null>(null);
  const save = () => {
    if (draft === null) return;
    if (draft.trim() === value) setDraft(null);
    else
      void onSave(draft.trim()).then(({ refused }) => {
        if (!refused) setDraft(null);
      });
  };
  return (
    <span className="auto-effort-judge-field">
      <input
        aria-label={label}
        value={draft ?? value}
        placeholder={placeholder}
        spellCheck={false}
        autoComplete="off"
        disabled={disabled}
        onChange={(event) => {
          setDraft(event.currentTarget.value);
          onEdit?.();
        }}
        onBlur={save}
        onKeyDown={(event) => {
          if (event.key === 'Enter' && !event.nativeEvent.isComposing) event.currentTarget.blur();
        }}
      />
    </span>
  );
}

function JudgeKey({
  address,
  saved,
  disabled,
  onSave,
}: {
  address: string;
  saved: boolean;
  disabled: boolean;
  onSave: SaveJudge;
}) {
  const [replacing, setReplacing] = useState(false);
  const [key, setKey] = useState('');
  const close = () => {
    setKey('');
    setReplacing(false);
  };
  const save = () => {
    if (!key.trim()) return;
    // The key belongs to the address shown here, which another device may have changed since.
    void onSave({ address }, key.trim()).then(({ saved: done }) => {
      if (done) close();
    });
  };
  if (saved && !replacing) {
    return (
      <span key="saved" className="auto-effort-judge-field">
        <input type="text" value="••••••••••••" aria-label={t('Saved API key')} disabled readOnly />
        <ExtensionAction disabled={disabled} ariaLabel={t('Replace API key')} onClick={() => setReplacing(true)}>
          {t('Replace')}
        </ExtensionAction>
      </span>
    );
  }
  return (
    <span key="editing" className="auto-effort-judge-field">
      <input
        type="password"
        aria-label={t('API key')}
        placeholder={t('API key')}
        autoComplete="off"
        spellCheck={false}
        // biome-ignore lint/a11y/noAutofocus: the key field is what the Replace button just asked for.
        autoFocus={replacing}
        disabled={disabled}
        value={key}
        onChange={(event) => setKey(event.currentTarget.value)}
        onBlur={() => {
          if (!key) setReplacing(false);
        }}
        onKeyDown={(event) => {
          if (event.key === 'Enter' && !event.nativeEvent.isComposing) save();
          else if (event.key === 'Escape' && replacing) {
            event.stopPropagation();
            close();
          }
        }}
      />
      <ExtensionAction disabled={disabled || !key.trim()} onClick={save}>
        {t('Save')}
      </ExtensionAction>
    </span>
  );
}

/** Who judges a message's difficulty: the built-in model, a connected model or a System One API. */
export function AutoEffortJudgeRows({
  api,
  judge,
  disabled,
  onSave,
}: {
  api: CapabilityApi;
  judge: RecordValue;
  disabled: boolean;
  onSave: SaveJudge;
}) {
  const external = judge.kind === 'external';
  const usesApi = judge.source === 'api';
  const [addressFault, setAddressFault] = useState<string>();
  const save: SaveJudge = async (patch, key) => {
    const result = await onSave(patch, key);
    if ('address' in patch) setAddressFault(result.refused);
    return result;
  };
  return (
    <>
      <ExtensionItemRow
        title={t('Judge model')}
        description={
          external
            ? t(
                'The message and part of the previous reply are sent to the chosen model, with one call for each message.'
              )
            : undefined
        }
        fault={
          external && judge.failed === true
            ? t('The last judgment failed, so the message was sent at the base effort.')
            : undefined
        }
        control={
          <OpenSelect
            className="extensions-select"
            ariaLabel={t('Judge model')}
            value={external ? 'external' : 'local'}
            disabled={disabled}
            options={[
              { value: 'local', label: t('Default model') },
              { value: 'external', label: t('External model') },
            ]}
            onChange={(kind) => void save({ kind })}
          />
        }
      />
      {external ? (
        <ExtensionItemRow
          title={t('Connection method')}
          control={
            <OpenSelect
              className="extensions-select"
              ariaLabel={t('Connection method')}
              value={usesApi ? 'api' : 'model'}
              disabled={disabled}
              options={[
                { value: 'model', label: t('Connected model') },
                { value: 'api', label: t('API') },
              ]}
              onChange={(source) => void save({ source })}
            />
          }
        />
      ) : null}
      {external && !usesApi ? (
        <ExtensionItemRow
          title={t('Model')}
          control={<JudgeModel api={api} route={record(judge.route)} disabled={disabled} onSave={save} />}
        />
      ) : null}
      {external && usesApi ? (
        <>
          <ExtensionItemRow
            title={t('Address')}
            fault={addressFault}
            control={
              <JudgeText
                label={t('Address')}
                value={String(judge.address || '')}
                placeholder={API_ADDRESS}
                disabled={disabled}
                onEdit={() => setAddressFault(undefined)}
                onSave={(address) => save({ address })}
              />
            }
          />
          <ExtensionItemRow
            title={t('Model')}
            control={
              <JudgeText
                label={t('Model')}
                value={String(judge.model || '')}
                placeholder={API_MODEL}
                disabled={disabled}
                onSave={(model) => save({ model })}
              />
            }
          />
          <ExtensionItemRow
            title={t('API key')}
            control={
              <JudgeKey
                address={String(judge.address || '')}
                saved={judge.keySaved === true}
                // A refused address stands in its field, unsaved: a key given now would go to the address saved before.
                disabled={disabled || addressFault !== undefined}
                onSave={save}
              />
            }
          />
        </>
      ) : null}
    </>
  );
}
