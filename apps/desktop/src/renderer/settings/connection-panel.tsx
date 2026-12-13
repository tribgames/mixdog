import { ExternalLink, Monitor, Plus, Server, Terminal, Wifi } from 'lucide-react';
import { type ReactNode, useCallback, useEffect, useRef, useState, useSyncExternalStore } from 'react';
import type {
  DesktopApi,
  DesktopRemoteAccessInfo,
  DesktopRemoteClientInfo,
  DesktopRemoteHost,
  DesktopSshHost,
} from '../../shared/contract';
import { remoteAccessInfoFromDescriptor } from '../../main/remote-access-window';
import { remoteDescriptor } from '../../shared/core-lanes/remote-reads';
import type { DesktopRemoteConnectionState } from '../../shared/contract-workspace';
import { nativeAppInfo } from '../../shared/native-app';
import { remoteClientKind } from '../../shared/remote-trust';
import { ErrorNotice } from '../ErrorNotice';
import { sshForgetHost, sshRenameHost } from '../connections-core-api';
import { t } from '../i18n';
import { deviceKindText, deviceTitle } from '../remote-client-kind-label';
import { sectionStoreFor } from '../section-store';
import { subscribeSetupChanges } from '../setup-change-refresh';
import { ActionButton, CompactSwitch, Group, ResourceRow } from './capability-controls';
import type { CapabilityApi } from './capability-data';
import { connectionInfoReady, getCachedConnectionInfo, setCachedConnectionInfo } from './connection-info';
import { ConfirmDialog, ConnectDeviceDialog, RenameDialog } from './connection-dialogs';
import {
  type ConnectionDialogRequest,
  type SshHostRequest,
  subscribeConnectionDialogRequests,
  takeConnectionDialogRequest,
  takeSshHostRequest,
} from './connection-intent';
import { ConnRow, KindIcon } from './connection-ui';
import { useRemoteAccessSettings } from './remote-access-settings';
import { OpenPcDialog, savedHostOnline, useRemoteHosts } from './remote-hosts-panel';
import { followSettingsReadConnection, startSettingsReadRecovery } from './read-recovery';
import { relativeWhen } from './relative-when';
import { SshConnectDialog } from './ssh-connect-dialog';
import { sshMessageText } from './ssh-message-text';
import { SshCleanupDialog, SshHostSettingsDialog } from './ssh-host-dialogs';
import { openSshHost, useSshHosts } from './ssh-hosts';
import { ReopenServerWindowsToggle } from './reopen-server-windows-toggle';
import { errorMessage } from '../editor-pane-session-errors';
import { emptyStateHost } from '../empty-state-host';
import { connectionTimeline, formatConnectionTimeline, type ConnectionTimeline } from '../remote-connection-timeline';
import { copyTextToClipboard } from '../text-format';

const CONNECTION_STALL_MS = 10_000;
const RELAY_CONNECTING_MESSAGE =
  'Connecting… This refreshes automatically. If it takes long, check this PC’s internet connection.';

function disconnectLabel(busy: boolean, confirming: boolean): string {
  if (busy) return t('Disconnecting…');
  return confirming ? t('Confirm disconnect') : t('Disconnect');
}

function connectionSection() {
  return sectionStoreFor(window.mixdogDesktop)?.get('remote');
}

function inlineConnection(entry: ReturnType<typeof connectionSection>): DesktopRemoteConnectionState | undefined {
  const value = entry?.value as DesktopRemoteConnectionState | null | undefined;
  return value && value.info !== undefined && Array.isArray(value.clients) && typeof value.disabled === 'boolean'
    ? value
    : undefined;
}

/** The roster and switch come from the section independently of the rendered QR. */
function useConnectionInfo(api: CapabilityApi) {
  const [info, setInfo] = useState<DesktopRemoteAccessInfo | null | undefined>(() => getCachedConnectionInfo(api));
  const [remote, setRemote] = useState(() => inlineConnection(connectionSection()));
  const reread = useRef<(() => void) | null>(null);
  const applyInfo = useCallback(
    (next: DesktopRemoteAccessInfo | null) => {
      setCachedConnectionInfo(api, next);
      setInfo(next);
    },
    [api]
  );

  useEffect(() => {
    const read = api.getRemoteAccessInfo;
    if (!read) return undefined;
    let live = true;
    const sections = sectionStoreFor(window.mixdogDesktop);
    const readState = api.getRemoteConnectionState;
    let generation = 0;
    let activated = false;
    let activation: Promise<void> | null = null;
    const acceptState = async (
      next: DesktopRemoteConnectionState,
      request: number,
      signal?: AbortSignal
    ): Promise<void> => {
      if (!live || signal?.aborted || generation !== request) return;
      setRemote(next);
      const value = await remoteAccessInfoFromDescriptor(remoteDescriptor({ ...next }));
      if (live && !signal?.aborted && generation === request) applyInfo(value);
    };
    const activate = (): Promise<void> => {
      if (activated) return Promise.resolve();
      if (activation) return activation;
      // Opening the page may activate once. Recovery after that is strictly read-only.
      if (inlineConnection(sections?.get('remote'))?.disabled === true) {
        activated = true;
        return Promise.resolve();
      }
      const request = generation;
      activation = read({ activate: true })
        .then((value) => {
          activated = true;
          if (live && !readState && request === generation) applyInfo(value ?? null);
        })
        .finally(() => {
          activation = null;
        });
      return activation;
    };
    const readFresh = async (signal: AbortSignal): Promise<void> => {
      if (signal.aborted || !live) return;
      void activate().catch(() => undefined);
      const request = ++generation;
      if (readState) {
        const state = await readState();
        await acceptState(state, request, signal);
      } else {
        const value = await read({ activate: false });
        if (!signal.aborted && live && request === generation) applyInfo(value ?? null);
      }
    };
    // Activation is independent of the roster. A held inline roster needs no
    // page on entry, but a missed push still needs a direct read on the clock.
    const recovery = startSettingsReadRecovery(readFresh, CONNECTION_STALL_MS, false, true);
    const stopLink = followSettingsReadConnection(window.mixdogDesktop, recovery);
    const refresh = (): void => {
      generation += 1;
      recovery.replace();
    };
    reread.current = refresh;
    const takeRemote = (): void => {
      const next = inlineConnection(sections?.get('remote'));
      if (next) {
        void acceptState(next, ++generation).catch(() => undefined);
      } else {
        // A new stub supersedes an outstanding page, not the other way around.
        refresh();
      }
    };
    const unfollow = sections?.subscribe('remote', takeRemote);
    void activate().catch(() => undefined);
    if (sections) {
      // Prefer the initial snapshot, but do not wait for activation to page
      // the roster: a relay that cannot start can still have paired devices.
      void sections.ready().then(() => {
        if (live && generation === 0 && (sections.get('remote') || readState)) takeRemote();
      });
    } else if (readState) takeRemote();
    const unsubscribe = subscribeSetupChanges(refresh);
    window.addEventListener('focus', refresh);
    return () => {
      live = false;
      reread.current = null;
      recovery.stop();
      stopLink?.();
      unfollow?.();
      unsubscribe();
      window.removeEventListener('focus', refresh);
    };
  }, [api, applyInfo]);

  const applyResult = (next: DesktopRemoteAccessInfo | null): void => {
    if (next && !api.getRemoteConnectionState) applyInfo(next);
    reread.current?.();
  };
  return { info, remote, applyResult, refresh: () => reread.current?.() };
}

// Both unpair flows answer with the refreshed list; a failed call keeps the
// list the user is looking at.
function applyConnectionResult(
  pending: Promise<DesktopRemoteAccessInfo | null | undefined>,
  applyInfo: (next: DesktopRemoteAccessInfo | null) => void,
  done: () => void,
  onError: (reason: unknown) => void
): void {
  void pending
    .then((value) => applyInfo(value ?? null))
    .catch(onError)
    .finally(done);
}

function renderConnectionNote(message: string) {
  return (
    <Group title={nativeAppInfo() ? t('App') : t('Web app')}>
      <p className="settings-connection-note">{message}</p>
    </Group>
  );
}

function ConnectionTimingsGroup({ timeline }: { timeline: ConnectionTimeline }) {
  const timelines = useSyncExternalStore(timeline.subscribe, timeline.records, timeline.records);
  const [copiedId, setCopiedId] = useState<number | null>(null);
  useEffect(() => {
    if (copiedId === null) return undefined;
    const timer = window.setTimeout(() => setCopiedId(null), 1_500);
    return () => window.clearTimeout(timer);
  }, [copiedId]);
  const copy = (id: number, text: string): void => {
    void copyTextToClipboard(text)
      .then(() => setCopiedId(id))
      .catch(() => setCopiedId(null));
  };
  return (
    <Group
      title={t('Connection timings')}
      description={t('Recent startup and reconnect phase timings on this device.')}
    >
      {timelines.length === 0 ? (
        <p className="conn-timelines-empty">{t('No connection timings recorded yet.')}</p>
      ) : (
        <div className="conn-timelines">
          {timelines.map((entry) => {
            const text = formatConnectionTimeline(entry);
            return (
              <div className="conn-timeline-item" key={entry.id}>
                <pre className="conn-timeline-block">{text}</pre>
                <ActionButton onClick={() => copy(entry.id, text)}>
                  {copiedId === entry.id ? t('Copied') : t('Copy')}
                </ActionButton>
              </div>
            );
          })}
        </div>
      )}
    </Group>
  );
}

type Dialog =
  | { kind: 'connect' }
  | { kind: 'open-pc' }
  | { kind: 'rename-self' }
  | { kind: 'rename-host'; host: DesktopRemoteHost }
  | { kind: 'rename-client'; client: DesktopRemoteClientInfo }
  | { kind: 'disconnect-all' }
  | { kind: 'forget'; host: DesktopRemoteHost }
  | { kind: 'ssh'; host: SshHostRequest | null }
  | { kind: 'rename-ssh'; host: DesktopSshHost }
  | { kind: 'settings-ssh'; host: DesktopSshHost }
  | { kind: 'cleanup-ssh'; host: DesktopSshHost }
  | { kind: 'forget-ssh'; host: DesktopSshHost };

/** The dialog a request from outside (title-bar menu, notice) asks for. */
function dialogForRequest(requested: ConnectionDialogRequest): Dialog {
  if (requested === 'ssh' || requested === 'ssh-host') return { kind: 'ssh', host: takeSshHostRequest() };
  return { kind: requested };
}

type OpenDialog = (dialog: Dialog) => void;

function SmallButton({ disabled, onClick, children }: { disabled?: boolean; onClick(): void; children: ReactNode }) {
  return (
    <button type="button" className="conn-btn conn-btn--sm" disabled={disabled} onClick={onClick}>
      {children}
    </button>
  );
}

/** What this PC takes as the device: secured by its device key (and since
 *  when), or still open to any phone that holds the pairing secret; and when
 *  another device's key was refused as it. Empty from a core that says none. */
function deviceKeyText(client: DesktopRemoteClientInfo): string {
  const key = client.deviceKey;
  if (!key) return '';
  const state =
    key.state === 'secured'
      ? key.securedAt
        ? t('Secured {{when}}', { when: relativeWhen(key.securedAt) })
        : t('Secured')
      : t('Not secured yet: secured when it next connects');
  return key.refusedAt
    ? `${state} · ${t('Another device was refused as this one {{when}}', { when: relativeWhen(key.refusedAt) })}`
    : state;
}

/** The devices connected to this PC, each with rename/disconnect actions. */
function ConnectedDevicesGroup({
  clients,
  enabled,
  rotating,
  revokingClient,
  confirmClient,
  canRename,
  setConfirmClient,
  revokeClient,
  setDialog,
}: {
  clients: DesktopRemoteClientInfo[];
  enabled: boolean;
  rotating: boolean;
  revokingClient: string;
  confirmClient: string;
  canRename: boolean;
  setConfirmClient(id: string): void;
  revokeClient(id: string): void;
  setDialog: OpenDialog;
}) {
  return (
    <section className={`conn-group${enabled ? '' : ' is-dimmed'}`}>
      <div className="conn-group-head">
        <h4>
          {t('Devices connected to this PC')}
          <span>{clients.length}</span>
        </h4>
        {clients.length > 1 && (
          <button
            type="button"
            className="conn-link conn-link--danger"
            disabled={rotating}
            onClick={() => setDialog({ kind: 'disconnect-all' })}
          >
            {t('Disconnect all')}
          </button>
        )}
      </div>
      {clients.length === 0 && (
        <p className="conn-empty mx-empty-state" ref={emptyStateHost}>
          {t('No connected devices.')}
        </p>
      )}
      {clients.length > 0 && (
        <div className="conn-list">
          {clients.map((client) => {
            const kind = remoteClientKind(client.browser);
            const lastSeen = client.lastSeenAt ? relativeWhen(client.lastSeenAt) : t('Not used yet');
            let status = t('Off');
            if (client.pendingRemoval) status = t('Removing…');
            else if (enabled) status = client.online ? t('Online') : t('Offline');
            const defaultTitle = deviceTitle(client, kind);
            const baseMeta = [deviceKindText(client, kind), lastSeen, deviceKeyText(client)].filter(Boolean).join(' · ');
            return (
              <ConnRow
                key={client.id}
                icon={<KindIcon kind={kind} />}
                title={client.alias || defaultTitle}
                status={status}
                statusTone={enabled && client.online && !client.pendingRemoval ? 'on' : 'off'}
                meta={client.alias ? `${defaultTitle} · ${baseMeta}` : baseMeta}
                actions={
                  <>
                    {canRename && (
                      <SmallButton
                        disabled={Boolean(client.pendingRemoval)}
                        onClick={() => setDialog({ kind: 'rename-client', client })}
                      >
                        {t('Rename')}
                      </SmallButton>
                    )}
                    <SmallButton
                      disabled={Boolean(revokingClient) || Boolean(client.pendingRemoval)}
                      onClick={() =>
                        confirmClient === client.id ? revokeClient(client.id) : setConfirmClient(client.id)
                      }
                    >
                      {client.pendingRemoval
                        ? t('Removing…')
                        : disconnectLabel(revokingClient === client.id, confirmClient === client.id)}
                    </SmallButton>
                  </>
                }
              />
            );
          })}
        </div>
      )}
    </section>
  );
}

/** The PCs this one has opened before. */
function SavedHostsGroup({
  hosts,
  busy,
  error,
  onOpen,
  setDialog,
}: {
  hosts: DesktopRemoteHost[];
  busy: boolean;
  error: string;
  onOpen(host: DesktopRemoteHost): void;
  setDialog: OpenDialog;
}) {
  return (
    <section className="conn-group">
      <div className="conn-group-head">
        <h4>
          {t('PCs I opened')}
          <span>{hosts.length}</span>
        </h4>
      </div>
      <div className="conn-list">
        {hosts.map((host) => {
          const online = savedHostOnline(host);
          let status: string | undefined;
          if (online !== undefined) status = online ? t('Online') : t('Offline');
          return (
            <ConnRow
              key={host.id}
              icon={<Monitor size={16} aria-hidden="true" />}
              title={host.name}
              status={status}
              statusTone={online ? 'on' : 'off'}
              meta={
                host.lastConnectedAt
                  ? t('Last connected {{lastSeen}}', { lastSeen: relativeWhen(host.lastConnectedAt) })
                  : t('Not connected yet')
              }
              actions={
                <>
                  <SmallButton disabled={busy} onClick={() => onOpen(host)}>
                    {t('Open')}
                  </SmallButton>
                  <SmallButton disabled={busy} onClick={() => setDialog({ kind: 'rename-host', host })}>
                    {t('Rename')}
                  </SmallButton>
                  <SmallButton disabled={busy} onClick={() => setDialog({ kind: 'forget', host })}>
                    {t('Forget')}
                  </SmallButton>
                </>
              }
            />
          );
        })}
      </div>
      {error && <ErrorNotice error={error} />}
    </section>
  );
}

/** The SSH servers this PC has connected to. `error` is the host failure shown here when no saved-PC group shows it. */
function SshHostsGroup({
  hosts,
  busy,
  error,
  setDialog,
}: {
  hosts: DesktopSshHost[];
  busy: boolean;
  error: string;
  setDialog: OpenDialog;
}) {
  return (
    <section className="conn-group">
      <div className="conn-group-head">
        <h4>
          {t('SSH servers')}
          <span>{hosts.length}</span>
        </h4>
      </div>
      <div className="conn-list">
        {hosts.map((host) => (
          <ConnRow
            key={host.id}
            icon={<Server size={16} aria-hidden="true" />}
            title={host.name}
            status={host.open ? t('Online') : undefined}
            statusTone="on"
            meta={`${host.target} · ${
              host.lastConnectedAt
                ? t('Last connected {{lastSeen}}', { lastSeen: relativeWhen(host.lastConnectedAt) })
                : t('Not connected yet')
            }`}
            actions={
              <>
                <SmallButton
                  disabled={busy}
                  onClick={() =>
                    void openSshHost(host, () =>
                      setDialog({ kind: 'ssh', host: { id: host.id, name: host.name, target: host.target } })
                    )
                  }
                >
                  {t('Open')}
                </SmallButton>
                <SmallButton disabled={busy} onClick={() => setDialog({ kind: 'rename-ssh', host })}>
                  {t('Rename')}
                </SmallButton>
                <SmallButton disabled={busy} onClick={() => setDialog({ kind: 'settings-ssh', host })}>
                  {t('Settings')}
                </SmallButton>
                <SmallButton disabled={busy} onClick={() => setDialog({ kind: 'cleanup-ssh', host })}>
                  {t('Clean up the server…')}
                </SmallButton>
                <SmallButton disabled={busy} onClick={() => setDialog({ kind: 'forget-ssh', host })}>
                  {t('Forget')}
                </SmallButton>
              </>
            }
          />
        ))}
      </div>
      <ReopenServerWindowsToggle />
      {error && <ErrorNotice error={error} />}
    </section>
  );
}

/** The one dialog the page has open, if any. */
function ConnectionDialogs({
  api,
  dialog,
  info,
  settings,
  clients,
  setSettings,
  refreshConnection,
  applyInfo,
  runHost,
  refreshHosts,
  refreshSshHosts,
  setRotating,
  setRemoteError,
  closeDialog,
}: {
  api: CapabilityApi;
  dialog: Dialog | null;
  info: DesktopRemoteAccessInfo | null | undefined;
  settings: ReturnType<typeof useRemoteAccessSettings>[0];
  clients: DesktopRemoteClientInfo[];
  setSettings: ReturnType<typeof useRemoteAccessSettings>[1];
  refreshConnection(): void;
  applyInfo(next: DesktopRemoteAccessInfo | null): void;
  runHost(key: string, action: () => Promise<unknown> | undefined): void;
  refreshHosts: ReturnType<typeof useRemoteHosts>['refresh'];
  refreshSshHosts: ReturnType<typeof useSshHosts>['refresh'];
  setRotating(rotating: boolean): void;
  setRemoteError(error: string): void;
  closeDialog(): void;
}) {
  return (
    <>
      {dialog?.kind === 'connect' && <ConnectDeviceDialog api={api} info={info} onClose={closeDialog} />}
      {dialog?.kind === 'ssh' && (
        <SshConnectDialog api={api} host={dialog.host} onConnected={refreshSshHosts} onClose={closeDialog} />
      )}
      {dialog?.kind === 'rename-ssh' && (
        <RenameDialog
          title={t('Rename server')}
          description={t('Only this computer shows the new name.')}
          initial={dialog.host.name}
          allowEmpty={false}
          onSave={(name) => Promise.resolve(sshRenameHost(dialog.host.id, name)).then(refreshSshHosts)}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'settings-ssh' && (
        <SshHostSettingsDialog api={api} host={dialog.host} onSaved={refreshSshHosts} onClose={closeDialog} />
      )}
      {dialog?.kind === 'cleanup-ssh' && (
        <SshCleanupDialog host={dialog.host} onDone={refreshSshHosts} onClose={closeDialog} />
      )}
      {dialog?.kind === 'forget-ssh' && (
        <ConfirmDialog
          title={t('Forget {{name}}', { name: dialog.host.name })}
          description={t('Only the saved entry for {{name}} is removed. The server itself is not changed.', {
            name: dialog.host.name,
          })}
          confirmLabel={t('Forget')}
          onConfirm={() =>
            runHost(`forget-ssh:${dialog.host.id}`, () =>
              sshForgetHost(dialog.host.id).then((result) => {
                if (!result.ok) {
                  // The server stays saved: the reason by code, then what to do.
                  throw new Error(
                    `${sshMessageText(result.notice, result.message)} ${t('The server is still in the list. Click Forget to try again.')}`
                  );
                }
                refreshSshHosts();
              })
            )
          }
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'open-pc' && <OpenPcDialog api={api} onConnected={refreshHosts} onClose={closeDialog} />}
      {dialog?.kind === 'rename-self' && settings && (
        <RenameDialog
          title={t('This PC’s name')}
          description={t('Phones, browsers and other PCs show this name.')}
          helper={t('Leave empty to go back to the default name ({{defaultName}}).', {
            defaultName: settings.defaultName,
          })}
          initial={settings.name}
          allowEmpty
          onSave={async (name) => {
            const value = await api.setRemotePcName?.(name);
            if (value) setSettings(value);
            refreshConnection();
          }}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'rename-host' && (
        <RenameDialog
          title={t('Rename PC')}
          description={t('Only this computer shows the new name.')}
          initial={dialog.host.name}
          allowEmpty={false}
          onSave={(name) => Promise.resolve(api.renameRemoteHost?.(dialog.host.id, name)).then(refreshHosts)}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'rename-client' && (
        <RenameDialog
          title={t('Rename device')}
          description={t('Only this computer shows the new name.')}
          helper={t('Leave empty to go back to the device’s own name.')}
          initial={dialog.client.alias || deviceTitle(dialog.client, remoteClientKind(dialog.client.browser))}
          allowEmpty
          onSave={async (name) => {
            await api.setRemoteClientAlias?.(dialog.client.id, name);
            refreshConnection();
          }}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'disconnect-all' && (
        <ConfirmDialog
          title={t('Disconnect all devices')}
          description={t(
            'Phones, browsers and other PCs ({{total}} devices) will be disconnected. To use them again, connect them again.',
            { total: clients.length }
          )}
          confirmLabel={t('Disconnect {{total}}', { total: clients.length })}
          onConfirm={() => {
            if (!api.rotateRemoteAccess) return;
            setRotating(true);
            setRemoteError('');
            applyConnectionResult(
              api.rotateRemoteAccess(),
              applyInfo,
              () => setRotating(false),
              (reason) => {
                setRemoteError(errorMessage(reason));
                refreshConnection();
              }
            );
          }}
          onClose={closeDialog}
        />
      )}
      {dialog?.kind === 'forget' && (
        <ConfirmDialog
          title={t('Forget {{name}}', { name: dialog.host.name })}
          description={t('The saved connection to {{name}} is removed. To open it again you need its code.', {
            name: dialog.host.name,
          })}
          confirmLabel={t('Forget')}
          onConfirm={() => runHost(`forget:${dialog.host.id}`, () => api.forgetRemoteHost?.(dialog.host.id))}
          onClose={closeDialog}
        />
      )}
    </>
  );
}

type ConnectionPanelApi = CapabilityApi & Partial<Pick<DesktopApi, 'sshConnect'>>;

export function ConnectionPanel({ api, active = true }: { api: ConnectionPanelApi; active?: boolean }) {
  // The settings shell stays mounted on close, but Connection owns live reads
  // and nested dialogs only while open.
  return active ? <ActiveConnectionPanel api={api} /> : null;
}

function ActiveConnectionPanel({ api }: { api: ConnectionPanelApi }) {
  const { info, remote, applyResult: applyInfo, refresh: refreshConnection } = useConnectionInfo(api);
  const [rotating, setRotating] = useState(false);
  const [revokingClient, setRevokingClient] = useState('');
  const [confirmClient, setConfirmClient] = useState('');
  const [stalled, setStalled] = useState(false);
  const [toggling, setToggling] = useState(false);
  const [hostBusy, setHostBusy] = useState('');
  const [hostError, setHostError] = useState('');
  const [remoteError, setRemoteError] = useState('');
  const [dialog, setDialog] = useState<Dialog | null>(() => {
    const requested = takeConnectionDialogRequest();
    return requested ? dialogForRequest(requested) : null;
  });
  const [readSettings, setSettings, settingsSettled] = useRemoteAccessSettings(api);
  const { hosts, refresh: refreshHosts } = useRemoteHosts(api);
  const { hosts: sshHosts, refresh: refreshSshHosts } = useSshHosts(Boolean(api.sshConnect));
  const settings = remote?.settings ?? readSettings;
  const explicitlyOff = remote?.disabled ?? info?.enabled === false;
  const enabled = !explicitlyOff && (settings?.enabled ?? true);
  const enabledRef = useRef(enabled);
  enabledRef.current = enabled;
  useEffect(
    () =>
      subscribeConnectionDialogRequests(() => {
        const requested = takeConnectionDialogRequest();
        if (requested && (requested !== 'connect' || enabledRef.current)) setDialog(dialogForRequest(requested));
      }),
    []
  );
  useEffect(() => {
    if (explicitlyOff) setDialog((current) => (current?.kind === 'connect' ? null : current));
  }, [explicitlyOff]);
  const qrReady = connectionInfoReady(info);
  useEffect(() => {
    setStalled(false);
    if (!api.getRemoteAccessInfo || !enabled || qrReady) return undefined;
    const timer = window.setTimeout(() => setStalled(true), CONNECTION_STALL_MS);
    return () => window.clearTimeout(timer);
  }, [api, enabled, qrReady]);

  if (!api.getRemoteAccessInfo) {
    const remoteServer = (window as unknown as { mixdogRemoteServer?: string }).mixdogRemoteServer;
    const note = renderConnectionNote(
      remoteServer
        ? t('Connected through {{server}}. To add devices, go to Settings → Connection on your PC.', {
            server: remoteServer,
          })
        : t(RELAY_CONNECTING_MESSAGE)
    );
    const native = nativeAppInfo();
    const timeline = connectionTimeline();
    if (!native?.call && !timeline) return note;
    // The phone app keeps its list of PCs on its own start screen.
    return (
      <>
        {note}
        {native?.call && (
          <Group title={t('Switch PC')}>
            <ResourceRow
              title={t('Switch or add a PC')}
              description={t('Pick another PC or add one from the app’s start screen.')}
              actions={
                <ActionButton onClick={() => void native.call?.('openHostPicker').catch(() => undefined)}>
                  {t('Switch PC')}
                </ActionButton>
              }
            />
          </Group>
        )}
        {timeline && <ConnectionTimingsGroup timeline={timeline} />}
      </>
    );
  }

  const closeDialog = () => setDialog(null);
  const toggle = (next: boolean): void => {
    setToggling(true);
    setRemoteError('');
    void Promise.resolve(api.setRemoteAccessEnabled?.(next))
      .then((value) => {
        if (value) setSettings(value);
      })
      .catch((reason) => setRemoteError(errorMessage(reason)))
      .finally(() => {
        refreshConnection();
        setToggling(false);
      });
  };
  const runHost = (key: string, action: () => Promise<unknown> | undefined): void => {
    setHostBusy(key);
    setHostError('');
    void Promise.resolve()
      .then(action)
      .then(refreshHosts)
      .catch((reason) => setHostError(errorMessage(reason)))
      .finally(() => setHostBusy(''));
  };

  const clients = remote?.clients ?? info?.clients;
  const revokeClient = (id: string): void => {
    if (!api.revokeRemoteAccessClient) return;
    setConfirmClient('');
    setRevokingClient(id);
    setRemoteError('');
    applyConnectionResult(
      api.revokeRemoteAccessClient(id),
      applyInfo,
      () => setRevokingClient(''),
      (reason) => {
        setRemoteError(errorMessage(reason));
        refreshConnection();
      }
    );
  };

  // Until the host answers, the card's two 56px rows are held empty so the
  // toolbar and lists below do not jump down when it arrives.
  const identityPending = !settings && !settingsSettled && Boolean(api.getRemoteAccessSettings);
  let identity: ReactNode = null;
  if (identityPending) {
    identity = (
      <div className="conn-card" aria-hidden="true">
        <div className="conn-row" />
        <div className="conn-row" />
      </div>
    );
  } else if (settings) {
    identity = (
      <div className="conn-card">
        <ConnRow
          icon={<Monitor size={16} aria-hidden="true" />}
          title={settings.name}
          meta={
            settings.name === settings.defaultName
              ? t('This PC · Default name (computer name)')
              : t('This PC · Computer name {{name}}', { name: settings.defaultName })
          }
          actions={
            <button type="button" className="conn-btn conn-btn--sm" onClick={() => setDialog({ kind: 'rename-self' })}>
              {t('Rename')}
            </button>
          }
        />
        <div className="conn-row">
          <span className="conn-tile">
            <Wifi size={16} aria-hidden="true" />
          </span>
          <div className="conn-row-text">
            <div className="conn-row-title">
              <span>{t('Use this PC from other devices')}</span>
            </div>
            <div className="conn-row-meta">
              {enabled
                ? t('Phones, browsers and other PCs can connect.')
                : t('Off. Connected devices can’t use this PC for now.')}
            </div>
          </div>
          <CompactSwitch
            label={t('Use this PC from other devices')}
            checked={enabled}
            disabled={toggling}
            optimistic={false}
            onChange={toggle}
          />
        </div>
      </div>
    );
  }

  return (
    <div className="conn-page">
      {identity}
      {remoteError && <ErrorNotice error={remoteError} />}
      <div className="conn-toolbar">
        {api.connectRemoteHostByCode && (
          <button type="button" className="conn-btn" onClick={() => setDialog({ kind: 'open-pc' })}>
            <ExternalLink size={16} aria-hidden="true" />
            {t('Open another PC')}
          </button>
        )}
        {api.sshConnect && (
          <button type="button" className="conn-btn" onClick={() => setDialog({ kind: 'ssh', host: null })}>
            <Terminal size={16} aria-hidden="true" />
            {t('Connect SSH server')}
          </button>
        )}
        <button
          type="button"
          className="conn-btn conn-btn--primary conn-connect-device"
          disabled={!enabled}
          onClick={() => setDialog({ kind: 'connect' })}
        >
          <Plus size={16} aria-hidden="true" />
          {t('Connect a device')}
        </button>
      </div>
      {enabled && !qrReady && stalled && renderConnectionNote(t(RELAY_CONNECTING_MESSAGE))}
      {clients && (
        <ConnectedDevicesGroup
          clients={clients}
          enabled={enabled}
          rotating={rotating}
          revokingClient={revokingClient}
          confirmClient={confirmClient}
          canRename={Boolean(api.setRemoteClientAlias)}
          setConfirmClient={setConfirmClient}
          revokeClient={revokeClient}
          setDialog={setDialog}
        />
      )}
      {hosts.length > 0 && (
        <SavedHostsGroup
          hosts={hosts}
          busy={Boolean(hostBusy)}
          error={hostError}
          onOpen={(host) => runHost(`open:${host.id}`, () => api.openRemoteHost?.(host.id))}
          setDialog={setDialog}
        />
      )}
      {sshHosts.length > 0 && (
        <SshHostsGroup
          hosts={sshHosts}
          busy={Boolean(hostBusy)}
          error={hosts.length > 0 ? '' : hostError}
          setDialog={setDialog}
        />
      )}
      <ConnectionDialogs
        api={api}
        dialog={dialog?.kind === 'connect' && !enabled ? null : dialog}
        info={info}
        settings={settings}
        clients={clients ?? []}
        setSettings={setSettings}
        refreshConnection={refreshConnection}
        applyInfo={applyInfo}
        runHost={runHost}
        refreshHosts={refreshHosts}
        refreshSshHosts={refreshSshHosts}
        setRotating={setRotating}
        setRemoteError={setRemoteError}
        closeDialog={closeDialog}
      />
    </div>
  );
}
