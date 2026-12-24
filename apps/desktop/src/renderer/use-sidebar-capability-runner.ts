import { useRef, useState } from 'react';

import { channelErrorCode } from '../shared/channel-error-codes';
import type { DesktopApi, DesktopCapability } from '../shared/contract';
import { t } from './i18n';
import { localizeCodedError } from './localized-error';
import { showErrorToast, showLocalizedErrorToast, showNoticeToast } from './notifications';
import { record, rows } from './record-utils';
import { errorMessageText, errorSummary, type ScreenNotice } from './ErrorNotice';

/** A save whose editor can close before it settles: its failure shows inline
 *  only while `showErrorInline()` holds, as a toast otherwise. */
type SaveSettlement = {
  showErrorInline(): boolean;
  /** A stored schedule's receipt: the list refresh then runs without holding the panel busy. */
  onSaved?(value: unknown): void;
};

/** What a panel mutation's failure heads with when its cause is unclassified. */
const FAILED_ACTION: Partial<Record<DesktopCapability, () => string>> = {
  saveSchedule: () => t("Couldn't save the schedule."),
  deleteSchedule: () => t("Couldn't delete the schedule."),
  setScheduleEnabled: () => t("Couldn't turn the schedule on or off."),
  saveWebhook: () => t("Couldn't save the webhook."),
  deleteWebhook: () => t("Couldn't delete the webhook."),
  setWebhookEnabled: () => t("Couldn't turn the webhook on or off."),
  retryRoutineDelivery: () => t("Couldn't retry the delivery."),
  createWorkflow: () => t("Couldn't save the workflow."),
  saveWorkflowPack: () => t("Couldn't save the workflow."),
  deleteWorkflow: () => t("Couldn't delete the workflow."),
  saveAgentDefinition: () => t("Couldn't save the agent."),
  deleteAgentDefinition: () => t("Couldn't delete the agent."),
  setAgentRoute: () => t("Couldn't save the route."),
  setWebSearchRoute: () => t("Couldn't save the route."),
};

/** The name of the file whose reference `args` sent and the PC no longer has whole. */
function lostFile(reason: unknown, [entry]: readonly unknown[]): string {
  const refusal = record(record(record(reason).detail).data);
  if (refusal.reason !== 'blobNotFound' && refusal.reason !== 'blobCorrupt') return '';
  const file = rows(record(entry).attachments).find(({ data }) => record(data).$blobRef === refusal.digest);
  return String(file?.name ?? '');
}

/** A failed panel call: a coded refusal in its own words (with the raw
 *  failure behind details), else the raw failure headed by the call that
 *  failed; the core's reason for refusing a schedule or webhook, or the file it
 *  no longer has, stands under that headline. */
function capabilityNotice(capability: DesktopCapability, reason: unknown, args: readonly unknown[]): ScreenNotice {
  const coded = localizeCodedError(reason);
  if (coded) return { summary: coded, error: reason };
  const failed = FAILED_ACTION[capability]?.();
  if (failed && channelErrorCode(reason)) return { summary: failed, recovery: errorMessageText(reason), error: reason };
  const name = lostFile(reason, args);
  if (failed && name) {
    const recovery = t('{{name}} could not be read back. Remove it and attach it again.', { name });
    return { summary: failed, recovery, error: reason };
  }
  return failed ? { failed, error: reason } : { error: reason };
}

/** The mutation runner the Schedules, Webhooks and Workflows panels share:
 *  one capability at a time, settled through the host-scoped cache completion
 *  (which never re-adopts a host the app already left), failures reported
 *  inline or as a toast under the panel's own scope. Resolves `undefined` on
 *  failure so callers can keep their editor open. */
export function useSidebarCapabilityRunner({
  api,
  completeMutation,
  toastScope,
  onSuccess,
}: {
  api: Partial<Pick<DesktopApi, 'invokeCapability'>> | undefined;
  completeMutation(mutation: string): Promise<void>;
  toastScope: string;
  onSuccess?(): void;
}) {
  const [pending, setPending] = useState('');
  const inFlight = useRef(false);
  const [error, setError] = useState<ScreenNotice>('');
  const run = async (
    capability: DesktopCapability,
    args: unknown[] = [],
    settlement: 'inline' | 'toast' | SaveSettlement = 'inline'
  ): Promise<unknown> => {
    if (!api?.invokeCapability || inFlight.current) return undefined;
    inFlight.current = true;
    setPending(capability);
    setError('');
    const save = typeof settlement === 'object' ? settlement : undefined;
    let result: Awaited<ReturnType<DesktopApi['invokeCapability']>>;
    try {
      result = await api.invokeCapability({ capability, args });
      if (!save?.onSaved) {
        await completeMutation(capability);
        onSuccess?.();
      }
    } catch (reason) {
      const notice = capabilityNotice(capability, reason, args);
      if (settlement === 'toast' || (save && !save.showErrorInline())) {
        const scope = `${toastScope}:${capability}`;
        if (typeof notice !== 'string' && !notice.summary) {
          showLocalizedErrorToast(reason, { scope, fallback: notice.failed });
        } else {
          showNoticeToast(notice, { scope });
        }
      } else {
        setError(notice);
      }
      return undefined;
    } finally {
      inFlight.current = false;
      setPending('');
    }
    if (save?.onSaved) {
      // The receipt is already a stored schedule. Reconciliation must not
      // hold the editor busy or turn an acknowledged write into a failed save.
      save.onSaved(result?.value);
      void completeMutation(capability).catch((reason) => {
        showErrorToast(
          t('Schedule saved, but the list could not be refreshed: {{error}}', { error: errorSummary(reason) }),
          reason,
          { scope: `${toastScope}:${capability}:refresh` }
        );
      });
      onSuccess?.();
    }
    return result?.value ?? true;
  };
  return { pending, error, setError, run };
}
