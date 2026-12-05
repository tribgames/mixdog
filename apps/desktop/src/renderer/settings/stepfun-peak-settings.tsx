import { useEffect, useMemo, useRef, useState } from 'react';

import type { DesktopApi } from '../../shared/contract';
import {
  normalizedStepFunPeakPolicy,
  type StepFunPeakPolicy,
} from '../../shared/stepfun-peak';
import { RouteChainEditor } from '../RouteChainEditor';
import { customProviderDisplayNames } from '../model-catalog';
import { readModelManagementCatalog } from '../model-catalog-cache';
import type { RecordValue } from '../desktop-types';
import type { DesktopModelOption } from '../../shared/contract-session';
import { t } from '../i18n';
import { Group } from './capability-controls';

export function StepFunPeakSettings({
  api,
  provider,
  providerSetup,
}: {
  api: Partial<DesktopApi>;
  provider: RecordValue;
  providerSetup?: unknown;
}) {
  const stored = useMemo(
    () => normalizedStepFunPeakPolicy(provider.peakPolicy) ?? { mode: 'off' as const },
    [provider.peakPolicy]
  );
  const [confirmed, setConfirmed] = useState<StepFunPeakPolicy>(stored);
  const [draft, setDraft] = useState<StepFunPeakPolicy | null>(null);
  const [modeDraft, setModeDraft] = useState<StepFunPeakPolicy['mode'] | null>(null);
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [models, setModels] = useState<DesktopModelOption[]>([]);
  const latestWrite = useRef(0);
  const busyRef = useRef(false);
  const mode = draft?.mode ?? modeDraft ?? confirmed.mode;

  useEffect(() => {
    if (busyRef.current) return;
    setConfirmed(stored);
    setDraft(null);
    setModeDraft(null);
  }, [stored]);

  useEffect(() => {
    let current = true;
    void readModelManagementCatalog(api, true).then(
      (rows) => {
        if (current) setModels(rows);
      },
      () => undefined
    );
    return () => {
      current = false;
    };
  }, [api]);

  const write = (next: StepFunPeakPolicy) => {
    const writeId = ++latestWrite.current;
    setDraft(next);
    setBusy(true);
    busyRef.current = true;
    setFailed(false);
    void api.setStepFunPeakPolicy?.(next).then(
      (reply) => {
        if (writeId !== latestWrite.current) return;
        const saved = normalizedStepFunPeakPolicy(reply?.peakPolicy) ?? next;
        setConfirmed(saved);
        setDraft(null);
        setModeDraft(null);
        busyRef.current = false;
        setBusy(false);
      },
      () => {
        if (writeId !== latestWrite.current) return;
        setDraft(null);
        setModeDraft(null);
        busyRef.current = false;
        setBusy(false);
        setFailed(true);
      }
    );
  };

  const chooseMode = (mode: StepFunPeakPolicy['mode']) => {
    setFailed(false);
    if (mode === 'switch') {
      if (confirmed.mode !== 'switch') setModeDraft('switch');
      return;
    }
    setModeDraft(null);
    write({ mode });
  };

  return (
    <Group className="settings-stepfun-peak" title={t('Peak hours')} description={t('step-5 and step-5-preview use 2x credits on Step Plan during Mon–Fri 09:00–12:00 and 14:00–18:00 Beijing time (UTC+8).')}>
      <label className="mixdog-settings__row">
        <span className="mixdog-settings__row-title">{t('Peak hours')}</span>
        <select
          aria-label={t('Peak hours')}
          value={mode}
          disabled={busy || !api.setStepFunPeakPolicy}
          onChange={(event) => chooseMode(event.currentTarget.value as StepFunPeakPolicy['mode'])}
        >
          <option value="off">{t('Off')}</option>
          <option value="pause">{t('Pause and resume after peak')}</option>
          <option value="switch">{t('Auto-switch to another model')}</option>
        </select>
      </label>
      {mode === 'switch' && (
        <div className="settings-stepfun-peak-alternate">
          <span className="mixdog-settings__row-title">{t('Peak fallback model')}</span>
          <RouteChainEditor
            route={(draft?.mode === 'switch'
              ? draft.alternate
              : confirmed.mode === 'switch'
                ? confirmed.alternate
                : {}) as RecordValue}
            models={models.filter((model) => !(model.provider === 'stepfun' && ['step-5', 'step-5-preview'].includes(model.model)))}
            providerNames={customProviderDisplayNames(providerSetup)}
            disabled={busy || !api.setStepFunPeakPolicy}
            composerParity={false}
            label={t('Peak fallback model')}
            fallbacks={false}
            onChange={(selection) => {
              const alternate = {
                provider: String(selection.provider || '').trim(),
                model: String(selection.model || '').trim(),
                ...(typeof selection.effort === 'string' && selection.effort ? { effort: selection.effort } : {}),
              };
              const next = normalizedStepFunPeakPolicy({ mode: 'switch', alternate });
              if (next) write(next);
            }}
          />
        </div>
      )}
      {failed && (
        <p className="settings-error" role="alert">
          {t('Could not save the setting.')}
        </p>
      )}
    </Group>
  );
}
