// Dreamina in the connector list: not an MCP server but its `dreamina-canvas` CLI on this computer.
// Connecting it (with the CLI's own sign-in when it holds none) lists the Dreamina models in Studio.
import { type ReactNode, useState } from 'react';
import { ConnectorIcon } from '../connector-icon';
import { ConnectorStep } from '../connector-step';
import type { ConnectorRowStatus, ConnectorRowView } from '../connectors-model';
import type { DreaminaConnector, DreaminaConnectorState } from '../dreamina-connector';
import { errorMessageText, errorSummary } from '../ErrorNotice';
import { t } from '../i18n';
import { RowOverflowMenu } from '../RowOverflowMenu';
import type { SidebarResourceTag } from '../sidebar-resource-row';
import { ConnectorRow } from './connector-rows';
import { openExternalUrl } from './desktop-bridge';
import { Dialog } from '../ui/dialog';
import { NumberField } from '../ui/fields';
import { Group, Row } from '../ui/group';
import { Button } from '../ui/primitives';
import {
  ExtensionBody,
  ExtensionItemList,
  ExtensionItemRow,
  ExtensionNote,
  ExtensionSection,
  ExtensionStatus,
  UseButton,
} from './extension-detail';

export const DREAMINA_NAME = 'Dreamina';
const ID = 'dreamina';
const SIGNING_IN: ConnectorRowView = {
  status: 'pending',
  step: 'browser',
  mode: 'connect',
  justConnected: false,
  error: '',
  reason: '',
  finished: false,
};

function creditsLine(status: DreaminaConnector | null): string {
  const credits = status?.account?.credits;
  if (credits === null || credits === undefined || credits === '') return '';
  const amount = Number(credits);
  return `${t('Credits')} ${Number.isFinite(amount) ? amount.toLocaleString() : String(credits)}`;
}

/** The account's balance, or why it could not be read. */
function balanceNote(status: DreaminaConnector | null): string {
  return creditsLine(status) || (status?.accountError ? errorSummary(status.accountError) : '');
}

function isLiveConnected(status: DreaminaConnector | null): boolean {
  return Boolean(status?.connected && status.installed && status.signedIn);
}

function needsReconnect(status: DreaminaConnector | null): boolean {
  if (!status) return false;
  if (status.needsReconnect === false) return false;
  if (status.needsReconnect) return true;
  return Boolean(status.connected && (!status.installed || !status.signedIn));
}

function rowStatus(status: DreaminaConnector | null, failure: string): ConnectorRowStatus {
  if (status?.signIn) return 'pending';
  if (isLiveConnected(status)) return 'connected';
  if (needsReconnect(status)) return 'failed';
  return failure ? 'failed' : 'idle';
}

export function DreaminaConnectorRow({
  state,
  locked,
  onOpen,
}: {
  state: DreaminaConnectorState;
  locked: boolean;
  onOpen(): void;
}) {
  const { status, busy, error, update } = state;
  const failure = error || status?.error || '';
  const view = rowStatus(status, failure);
  const reconnect = needsReconnect(status);
  let tag: SidebarResourceTag | null = null;
  let line = '';
  const connect = () => void update({ connected: true });
  let action = reconnect ? (
    <Button size="sm" disabled={busy || locked} onClick={connect}>
      {t('Reconnect')}
    </Button>
  ) : (
    <UseButton used={false} disabled={busy || locked || !status} onClick={connect} />
  );
  if (view === 'connected') {
    line = [status?.account?.name, balanceNote(status)].filter(Boolean).join(' · ');
    action = <UseButton used onClick={onOpen} />;
  } else if (view === 'pending') {
    action = (
      <Button size="sm" disabled={busy} onClick={() => void update({ connected: false })}>
        {t('Cancel')}
      </Button>
    );
  } else if (status && !status.installed) {
    tag = { label: t('CLI not installed'), tone: 'muted' };
    line = failure || (reconnect ? t('Install Dreamina CLI to reconnect.') : '');
    // Connecting installs the CLI first, then signs in.
    action = (
      <Button size="sm" disabled={busy || locked} onClick={connect}>
        {busy ? t('Installing…') : t('Install')}
      </Button>
    );
  } else if (reconnect) {
    tag = { label: t('Reconnect required'), tone: 'danger' };
    line = failure || t('Sign in to Dreamina again.');
  } else if (failure) {
    tag = { label: t('Failed'), tone: 'danger' };
    line = failure;
    if (status?.connected) {
      action = (
        <Button size="sm" disabled={busy || locked} onClick={() => void state.refresh()}>
          {t('Retry')}
        </Button>
      );
    }
  }
  return (
    <ConnectorRow
      id={ID}
      icon={<ConnectorIcon id={ID} name={DREAMINA_NAME} />}
      title={DREAMINA_NAME}
      tag={tag}
      line={line}
      step={view === 'pending' ? <ConnectorStep view={SIGNING_IN} compact /> : undefined}
      action={action}
      status={view}
      onOpen={onOpen}
    />
  );
}

function CreditLimit({ state, locked }: { state: DreaminaConnectorState; locked: boolean }) {
  const saved = state.status?.creditLimit ?? 0;
  const [draft, setDraft] = useState(String(saved));
  const value = Number(draft);
  const valid = Number.isInteger(value) && value > 0;
  return (
    <form
      onSubmit={(event) => {
        event.preventDefault();
        if (valid) void state.update({ creditLimit: value });
      }}
    >
      <Group>
        <Row
          title={t('Credit limit per run')}
          description={t("Runs over this limit won't start and spend no credits.")}
          layout="auto"
        >
          <NumberField
            width={104}
            min={1}
            step={1}
            inputMode="numeric"
            value={draft}
            disabled={state.busy || locked}
            onChange={setDraft}
          />
          <Button type="submit" disabled={state.busy || locked || !valid || value === saved}>
            {t('Save')}
          </Button>
        </Row>
      </Group>
    </form>
  );
}

function detailTitleStatus(view: ConnectorRowStatus, installed: boolean, reconnect: boolean) {
  if (view === 'connected') return { label: t('Connected'), tone: 'ok' as const };
  if (!installed) return { label: t('CLI not installed'), tone: 'muted' as const };
  if (reconnect) return { label: t('Reconnect required'), tone: 'danger' as const };
  if (view === 'failed') return { label: t("Couldn't connect"), tone: 'danger' as const };
  if (view === 'pending') return undefined;
  return { label: t('Not connected yet'), tone: 'muted' as const };
}

export function DreaminaConnectorDetail({
  state,
  locked,
  onClose,
}: {
  state: DreaminaConnectorState;
  locked: boolean;
  onClose(): void;
}) {
  const { status, busy, error, update } = state;
  const failure = error || status?.error || '';
  const view = rowStatus(status, failure);
  const connected = view === 'connected';
  const reconnect = needsReconnect(status);
  const installed = status?.installed !== false;
  const titleStatus = detailTitleStatus(view, installed, reconnect);
  let headerControl: ReactNode = null;
  if (view === 'pending') {
    headerControl = (
      <Button disabled={busy} onClick={() => void update({ connected: false })}>
        {t('Cancel')}
      </Button>
    );
  } else if (!connected && !installed) {
    headerControl = (
      <Button disabled={busy || locked} onClick={() => void update({ connected: true })}>
        {busy ? t('Installing…') : t('Install')}
      </Button>
    );
  } else if (!connected) {
    headerControl = (
      <Button disabled={busy || locked || !status} onClick={() => void update({ connected: true })}>
        {reconnect ? t('Reconnect') : view === 'failed' ? t('Try again') : t('Connect')}
      </Button>
    );
  }
  const signIn = status?.signIn;
  const accountName = status?.account?.name || t("Account information isn't available");
  // The CLI holds the sign-in: signing out clears it on this computer and ends the connection with it.
  const accountItems = [
    ...(status?.signedIn
      ? [
          { id: 'switch', label: t('Switch account'), onSelect: () => void update({ signOut: true, connected: true }) },
          { id: 'sign-out', label: t('Sign out'), onSelect: () => void update({ signOut: true }) },
        ]
      : []),
    { id: 'disconnect', label: t('Disconnect'), danger: true, onSelect: () => void update({ connected: false }) },
  ].map((item) => ({ ...item, disabled: busy || locked }));
  return (
    <Dialog
      size={connected ? 'middle' : 'small'}
      data-extension-dialog="connector"
      icon={<ConnectorIcon id={ID} name={DREAMINA_NAME} />}
      title={DREAMINA_NAME}
      badge={<ExtensionStatus status={titleStatus} />}
      tools={headerControl}
      onClose={onClose}
    >
      <ExtensionBody>
        {!installed && (
          <ExtensionNote tone="danger">
            {t('{{name}} is not installed.', { name: 'Dreamina CLI (dreamina-canvas)' })}
          </ExtensionNote>
        )}
        {signIn && (
          <ExtensionNote role="status">
            <ConnectorStep view={SIGNING_IN} />
            <span className="dreamina-sign-in">
              <span>{t('Enter this code on the sign-in page')}</span>
              <b>{signIn.code}</b>
              <button type="button" className="connectors-link" onClick={() => openExternalUrl(signIn.url)}>
                {t('Open sign-in page')} ↗
              </button>
            </span>
          </ExtensionNote>
        )}
        {failure && view !== 'pending' && (
          <ExtensionNote tone="danger">
            <span title={errorMessageText(failure) || undefined}>{errorSummary(failure)}</span>
          </ExtensionNote>
        )}
        {connected && status?.accountError && (
          <ExtensionNote tone="danger">
            <span title={errorMessageText(status.accountError) || undefined}>{errorSummary(status.accountError)}</span>
          </ExtensionNote>
        )}
        {/* A newer CLI the installed one announced: installed with Dreamina's known command for this system. */}
        {status?.update && (
          <ExtensionNote role="status">
            <span className="dreamina-update">
              <span>
                {status.update.version
                  ? t('Dreamina CLI {{version}} available', { version: status.update.version })
                  : t('Dreamina CLI update available')}
                {status.update.summary ? ` ${status.update.summary}` : ''}
              </span>
              {status.update.installable && (
                <Button disabled={busy || locked} onClick={() => void update({ update: true })}>
                  {t('Update')}
                </Button>
              )}
            </span>
          </ExtensionNote>
        )}
        {connected && (
          <ExtensionSection title={t('Account')}>
            <ExtensionItemList>
              <ExtensionItemRow
                icon={<ConnectorIcon id={ID} name={DREAMINA_NAME} />}
                title={accountName}
                description={[balanceNote(status), status?.version ? `CLI ${status.version}` : '']
                  .filter(Boolean)
                  .join(' · ')}
                tone="ok"
                control={<RowOverflowMenu label={accountName} items={accountItems} />}
              />
            </ExtensionItemList>
            <CreditLimit key={status?.creditLimit} state={state} locked={locked} />
          </ExtensionSection>
        )}
        {!connected && reconnect && (
          <ExtensionSection title={t('Connection')}>
            <Button
              variant="quiet-danger"
              size="sm"
              disabled={busy || locked}
              onClick={() => void update({ connected: false })}
            >
              {t('Disconnect')}
            </Button>
          </ExtensionSection>
        )}
        <ExtensionSection title={t('What it can do')}>
          <ul className="connectors-can-do">
            <li>{t('Generate images, videos, and audio in Studio with Dreamina.')}</li>
            <li>{t('Uses Dreamina credits per run.')}</li>
          </ul>
        </ExtensionSection>
      </ExtensionBody>
    </Dialog>
  );
}
