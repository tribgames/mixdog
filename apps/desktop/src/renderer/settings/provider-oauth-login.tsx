import { ExternalLink } from 'lucide-react';

import { isSshConnectionWindow } from '../desktop-connection';
import { verificationUrlOf } from '../ErrorNotice';
import { t } from '../i18n';
import { record } from '../record-utils';
import { invalidateSidebarReferenceForMutation } from '../sidebar-reference-cache';
import { Group, Row } from '../ui/group';
import { Button } from '../ui/primitives';
import { PROVIDER_ACCOUNTS_CHANGED } from '../usage-account-pools';
import type { PanelContext, RecordValue } from './capability-data';
import { openExternalUrl } from './desktop-bridge';
import { OAuthLoginDialog, pasteErrorNotice, useOAuthLoginFlow } from './oauth-login-flow';
import { useOAuthUsageRefresh } from './use-oauth-usage-refresh';

/** A provider's sign-in for whatever button starts it: `start`, why it could not start, and the dialog it then waits in. */
export function useProviderOAuthLogin({
  api,
  providerId,
  disabled,
  run,
  onComplete,
  addAccount = false,
  accountId,
}: {
  api: PanelContext['api'];
  providerId: string;
  disabled: boolean;
  run: PanelContext['run'];
  onComplete?: () => void;
  addAccount?: boolean;
  accountId?: string;
}) {
  const isAntigravityAcp = providerId === 'acp-antigravity';
  const {
    flow,
    mergeFlow,
    error,
    pasteError,
    setPasteError,
    remote,
    start: beginFlow,
    close,
  } = useOAuthLoginFlow({
    run,
    keyId: providerId,
    deferredPage: isAntigravityAcp,
    cancelCapability: 'cancelOAuthProviderLogin',
    statusCapability: 'getOAuthProviderLoginStatus',
    // The callback belongs to the daemon handling the capability, not this window's PC.
    remote: isSshConnectionWindow() || undefined,
    statusError:
      providerId === 'cursor-oauth'
        ? t('Cursor OAuth status could not be checked.')
        : t('OAuth status could not be checked.'),
    refresh: async () => {
      invalidateSidebarReferenceForMutation('completeOAuthProviderLogin');
      const next = await run<RecordValue>(
        'getProviderSetup',
        [{ force: true }],
        `oauth-refresh-${providerId}`,
        true,
        true
      );
      return next ? undefined : t('Connected, but provider status could not be refreshed.');
    },
    onDone: () => {
      window.dispatchEvent(new window.Event(PROVIDER_ACCOUNTS_CHANGED));
      onComplete?.();
    },
  });
  const flowId = String(flow?.flowId || '');
  const flowState = String(flow?.state || '');
  useOAuthUsageRefresh(api, flowId, flowState);
  // A remote client signs in on its own machine, so every provider that can
  // take the final redirect (or code) back gets a paste step.
  const manualCodeFlow =
    providerId === 'anthropic-oauth' ||
    providerId === 'mimo-oauth' ||
    providerId === 'command-code-oauth' ||
    isAntigravityAcp ||
    remote;
  const pasteLabels =
    providerId === 'anthropic-oauth' && !remote
      ? {
          title: t('Anthropic authorization code'),
          placeholder: t('Authorization code or code#state'),
        }
      : {
          title: t('Sign-in redirect URL or code'),
          placeholder: t('Paste the final redirect URL or code'),
        };
  const start = () =>
    beginFlow((isRemote) => {
      // The host must not open a browser nobody is sitting at for a remote client.
      const hostBrowser = isRemote ? { openBrowser: false } : {};
      let loginArgs: unknown[] = isRemote ? [providerId, hostBrowser] : [providerId];
      if (addAccount) loginArgs = [providerId, { addAccount: true, ...hostBrowser }];
      else if (accountId) loginArgs = [providerId, { accountId, ...hostBrowser }];
      return run<RecordValue>('beginOAuthProviderLogin', loginArgs, `oauth-begin-${providerId}`, false, false, 'throw');
    });
  // Google can end the sign-in with an account check of its own: a one-time
  // verification link, after which the login has to be started over.
  const verificationUrl = flow ? verificationUrlOf(flow.error) : '';
  const dialog = flow && (
    <OAuthLoginDialog
      closeLabel={t(providerId === 'cursor-oauth' ? 'Close Cursor OAuth' : 'Close OAuth login')}
      flow={flow}
      error={error}
      {...(isAntigravityAcp
        ? {
            startingLabel: t('Starting the agent and waiting for the sign-in page…'),
            waitingLabel: t('Finish signing in in your browser.'),
            settlingLabel: t('Signed in. Reading the models…'),
            showFailureReason: true,
          }
        : {})}
      paste={
        manualCodeFlow && flow.manualCodeSupported
          ? {
              title: pasteLabels.title,
              placeholder: pasteLabels.placeholder,
              error: pasteError,
              onSubmit: (code, form) => {
                form.reset();
                setPasteError('');
                void run<RecordValue>(
                  'completeOAuthProviderLogin',
                  [flow.flowId, code],
                  `oauth-complete-${providerId}`,
                  false,
                  false,
                  'throw'
                )
                  .then((next) => {
                    if (next) mergeFlow(record(next));
                    else if (form.isConnected) {
                      setPasteError(t('Sign-in could not be completed with this authorization code.'));
                    }
                  })
                  .catch((reason) => {
                    if (form.isConnected) setPasteError(pasteErrorNotice(reason));
                  });
              },
            }
          : undefined
      }
      disabled={disabled}
      onClose={close}
    >
      {verificationUrl && (
        <div role="alert">
          <Group>
            <Row
              title={t('Additional verification required')}
              description={t(
                'Google asks for an extra check on this account before Antigravity can be used. Open the verification page, finish the steps there, then sign in again.'
              )}
              layout="wide"
            >
              <Button
                icon={<ExternalLink size={14} aria-hidden="true" />}
                onClick={() => openExternalUrl(verificationUrl)}
              >
                {t('Open verification page')}
              </Button>
              <Button variant="quiet" disabled={disabled} onClick={() => void start()}>
                {t('Sign in again')}
              </Button>
            </Row>
          </Group>
        </div>
      )}
    </OAuthLoginDialog>
  );
  return { start, error: flow ? '' : error, dialog };
}
