import { ExternalLink, Plus, RefreshCw, Square } from 'lucide-react';
import { useCallback, useEffect, useState, type FormEvent } from 'react';

import { sshMessageText } from './settings/ssh-message-text';
import type { DesktopPortForward, DesktopServerPort, DesktopServerPortsView } from '../shared/contract-server-ports';
import { isConnectionDown, useConnectionLink } from './connection-link-store';
import {
  dismissServerPort,
  forwardServerPort,
  listServerPorts,
  openServerPortInBrowser,
  stopServerPortForward,
  subscribeServerPorts,
} from './connections-core-api';
import { desktopConnection } from './desktop-connection';
import { errorMessageText, errorSummary } from './ErrorNotice';
import { t } from './i18n';
import { SidebarPanelAction } from './session-sidebar-sections';
import { emptyStateHost } from './empty-state-host';
import { Field, FieldNote } from './ui/field';
import { TextField } from './ui/fields';
import { Group, Row } from './ui/group';
import { Button, IconButton } from './ui/primitives';
import './server-ports.css';

const EMPTY_VIEW: DesktopServerPortsView = { detected: null, forwards: [], suggested: [] };

/** The failure in the user's language; main leads its messages with a code. */
function serverPortErrorText(reason: unknown): string {
  const message = errorMessageText(reason).replace(/^\w*Error:\s*/, '');
  const code = message.match(/^([a-z-]+):\s*/)?.[1] ?? '';
  // The port the core names first in its sentence; none when no port on this PC was free at all.
  const port = message.match(/^[a-z-]+:\s*Port (\d{1,5})\b/)?.[1] ?? '';
  if (code === 'port-privileged') return t('Ports below 1024 on this PC are not used for forwarding.');
  if (code === 'port-busy') {
    return port ? t('Port {{port}} on this PC is already in use.', { port }) : t('No free port on this PC.');
  }
  if (code === 'port-invalid') return t('Enter a port between 1 and 65535.');
  if (code === 'port-not-active') return t('This port is not forwarded right now.');
  if (code === 'ssh-unsupported') return t('Port forwarding is only available in server windows.');
  return errorSummary(code ? message.slice(code.length + 1).trim() : reason);
}

function forwardStatusText(forward: DesktopPortForward): string {
  if (forward.status === 'active') return t('Forwarding');
  if (forward.status === 'starting') return t('Connecting…');
  return sshMessageText(forward.notice, forward.message || t('Forwarding stopped'));
}

function useServerPorts(active: boolean, down: boolean) {
  const [view, setView] = useState<DesktopServerPortsView>(EMPTY_VIEW);
  const [scanning, setScanning] = useState(false);
  useEffect(() => subscribeServerPorts((next) => setView(next)), []);
  useEffect(() => {
    void listServerPorts()
      .then(setView)
      .catch(() => undefined);
  }, []);
  // The core samples the server's listening ports only while a window views them and pushes the differences
  // (the `ports` section, 5 s sampler in the core); nothing here asks again.
  useEffect(() => {
    const sections = window.mixdogDesktop?.sections;
    if (!active || down || !sections) return undefined;
    void sections.call('system/ports/subscribe', {}).catch(() => undefined);
    return () => void sections.call('system/ports/unsubscribe', {}).catch(() => undefined);
  }, [active, down]);
  // "Check ports again": a fresh subscription makes the core sample once now.
  const scan = useCallback(async () => {
    const sections = window.mixdogDesktop?.sections;
    if (!sections) return;
    setScanning(true);
    try {
      await sections.call('system/ports/unsubscribe', {});
      await sections.call('system/ports/subscribe', {});
    } catch {
      /* the pushed list stays as it was */
    } finally {
      setScanning(false);
    }
  }, []);
  return { view, scan, scanning };
}

type PortError = { text: string; raw: string };

function serverPortError(reason: unknown): PortError {
  return { text: serverPortErrorText(reason), raw: errorMessageText(reason) };
}

/** The sentence of a failure, its raw cause on hover. */
function PortErrorNote({ error }: { error: PortError }) {
  return (
    <FieldNote error>
      <span title={error.raw && error.raw !== error.text ? error.raw : undefined}>{error.text}</span>
    </FieldNote>
  );
}

function ForwardRow({ forward, onError }: { forward: DesktopPortForward; onError(error: PortError): void }) {
  const act = (run: () => Promise<unknown> | undefined) => {
    void Promise.resolve(run()).catch((reason: unknown) => onError(serverPortError(reason)));
  };
  const status = forwardStatusText(forward);
  return (
    <Row
      size="sm"
      layout="auto"
      // Server port → port on this PC (127.0.0.1).
      title={`${forward.remotePort} → ${forward.localPort || '…'}`}
      description={
        <span className="server-port-status" data-status={forward.status} title={status}>
          {status}
        </span>
      }
    >
      <IconButton
        size="sm"
        icon={<ExternalLink size={14} aria-hidden="true" />}
        label={t('Open in browser')}
        disabled={forward.status !== 'active'}
        onClick={() => act(() => openServerPortInBrowser(forward.remotePort))}
      />
      <IconButton
        size="sm"
        icon={<Square size={12} aria-hidden="true" />}
        label={t('Stop forwarding')}
        onClick={() => act(() => stopServerPortForward(forward.remotePort))}
      />
    </Row>
  );
}

function DetectedRow({
  port,
  forwarded,
  onForward,
}: {
  port: DesktopServerPort;
  forwarded: boolean;
  onForward(port: number): void;
}) {
  return (
    <Row
      size="sm"
      layout="auto"
      leading={
        <span className="server-port-number" aria-hidden="true">
          {port.port}
        </span>
      }
      title={port.process || t('Port {{port}}', { port: port.port })}
      description={port.addresses.join(', ')}
    >
      <Button size="sm" disabled={forwarded} onClick={() => onForward(port.port)}>
        {forwarded ? t('Forwarded') : t('Forward port')}
      </Button>
    </Row>
  );
}

function SuggestedRow({
  port,
  serverName,
  onForward,
  onDismiss,
}: {
  port: number;
  serverName: string;
  onForward(port: number): void;
  onDismiss(port: number): void;
}) {
  return (
    <Row
      size="sm"
      layout="auto"
      leading={
        <span className="server-port-number" aria-hidden="true">
          {port}
        </span>
      }
      title={t('New port on {{name}}', { name: serverName })}
      description={t('Forward it to open it on this PC.')}
    >
      <Button variant="quiet" size="sm" onClick={() => onDismiss(port)}>
        {t('Ignore')}
      </Button>
      <Button variant="primary" size="sm" onClick={() => onForward(port)}>
        {t('Forward port')}
      </Button>
    </Row>
  );
}

function DetectedList({
  view,
  forwarded,
  onForward,
}: {
  view: DesktopServerPortsView;
  forwarded: Set<number>;
  onForward(port: number): void;
}) {
  if (view.scanError)
    return <PortErrorNote error={{ text: errorSummary(view.scanError), raw: errorMessageText(view.scanError) }} />;
  if (!view.detected)
    return (
      <p className="server-ports-empty mx-empty-state" ref={emptyStateHost}>
        {t('Checking the server’s ports…')}
      </p>
    );
  if (view.detected.length === 0)
    return (
      <p className="server-ports-empty mx-empty-state" ref={emptyStateHost}>
        {t('Nothing is listening on the server.')}
      </p>
    );
  return view.detected.map((port) => (
    <DetectedRow key={port.port} port={port} forwarded={forwarded.has(port.port)} onForward={onForward} />
  ));
}

function ManualForwardForm({ onDone }: { onDone(): void }) {
  const [remote, setRemote] = useState('');
  const [local, setLocal] = useState('');
  const [error, setError] = useState<PortError | null>(null);
  const [busy, setBusy] = useState(false);
  const submit = (event: FormEvent) => {
    event.preventDefault();
    const remotePort = Number(remote);
    const localPort = local.trim() ? Number(local) : null;
    setBusy(true);
    setError(null);
    void Promise.resolve(forwardServerPort(remotePort, localPort))
      .then(() => onDone())
      .catch((reason: unknown) => setError(serverPortError(reason)))
      .finally(() => setBusy(false));
  };
  const digits = (value: string) => value.replace(/\D/g, '').slice(0, 5);
  return (
    <form className="server-port-form" onSubmit={submit}>
      <Field label={t('Server port')}>
        <TextField
          size="sm"
          inputMode="numeric"
          value={remote}
          onChange={(value) => setRemote(digits(value))}
          placeholder="3000"
          autoFocus
        />
      </Field>
      <Field label={t('Port on this PC (optional)')}>
        <TextField
          size="sm"
          inputMode="numeric"
          value={local}
          onChange={(value) => setLocal(digits(value))}
          placeholder={remote || t('Same as the server')}
        />
      </Field>
      {error && <PortErrorNote error={error} />}
      <div className="server-port-form-actions">
        <Button variant="quiet" size="sm" onClick={onDone}>
          {t('Cancel')}
        </Button>
        <Button variant="primary" size="sm" type="submit" disabled={busy || !remote}>
          {t('Forward port')}
        </Button>
      </div>
    </form>
  );
}

export function ServerPortsPanel({ active }: { active: boolean }) {
  const link = useConnectionLink();
  const down = isConnectionDown(link);
  const { view, scan, scanning } = useServerPorts(active, down);
  const [error, setError] = useState<PortError | null>(null);
  const [adding, setAdding] = useState(false);
  const serverName = desktopConnection()?.name ?? '';
  const forwarded = new Set(view.forwards.map((forward) => forward.remotePort));
  const forward = (port: number) => {
    setError(null);
    void Promise.resolve(forwardServerPort(port)).catch((reason: unknown) => setError(serverPortError(reason)));
  };
  const dismiss = (port: number) => {
    setError(null);
    void Promise.resolve(dismissServerPort(port)).catch((reason: unknown) => setError(serverPortError(reason)));
  };
  const detected = view.detected ?? [];
  return (
    <div className="server-ports" data-down={down ? 'true' : undefined}>
      <SidebarPanelAction active={active} label={t('Forward a port')} icon={Plus} onClick={() => setAdding(true)} />
      <SidebarPanelAction
        active={active}
        label={t('Check ports again')}
        icon={RefreshCw}
        className={scanning ? 'is-busy' : ''}
        disabled={down}
        onClick={() => void scan()}
      />
      {down && <FieldNote>{t('Ports are checked again once the server is connected.')}</FieldNote>}
      {adding && <ManualForwardForm onDone={() => setAdding(false)} />}
      {error && <PortErrorNote error={error} />}
      {view.suggested.length > 0 && (
        <div className="server-port-suggestions" role="status">
          <Group>
            {view.suggested.map((port) => (
              <SuggestedRow key={port} port={port} serverName={serverName} onForward={forward} onDismiss={dismiss} />
            ))}
          </Group>
        </div>
      )}
      <Group title={`${t('Forwarded to this PC')} ${view.forwards.length}`}>
        {view.forwards.length ? (
          view.forwards.map((entry) => <ForwardRow key={entry.remotePort} forward={entry} onError={setError} />)
        ) : (
          <p className="server-ports-empty mx-empty-state" ref={emptyStateHost}>
            {t('No ports are forwarded. Forward one to open it at 127.0.0.1 on this PC.')}
          </p>
        )}
      </Group>
      <Group title={`${t('Listening on {{name}}', { name: serverName })} ${detected.length}`}>
        <DetectedList view={view} forwarded={forwarded} onForward={forward} />
      </Group>
    </div>
  );
}
