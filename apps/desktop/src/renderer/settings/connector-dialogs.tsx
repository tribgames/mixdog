import { Blocks, Plug } from 'lucide-react';
import { useEffect, useRef, useState } from 'react';
import {
  type ConnectorCatalogEntry,
  GMAIL_APP_PASSWORD,
} from '../../shared/core-src/runtime/shared/connector-catalog.mjs';
import {
  announceConnectorsChanged,
  connectCatalogConnector,
  gmailAppPasswordErrorText,
  invoke as invokeCapability,
  readMcpServers,
  startConnectorLogin,
} from '../connector-connect';
import { ConnectorIcon } from '../connector-icon';
import { type ConnectorSourceKind, detectConnectorSource, uniqueServerName } from '../connectors-model';
import { errorMessage } from '../editor-pane-session-errors';
import { applyGoogleOwnKey, parseGoogleClientJson, revertGoogleOwnKey } from '../google-own-key';
import { caughtNotice, rawNotice, type ScreenNotice, WordedError } from '../ErrorNotice';
import { t } from '../i18n';
import { showDesktopToast, showErrorToast, showNoticeToast } from '../notifications';
import { record } from '../record-utils';
import { Dialog } from '../ui/dialog';
import { FieldNote } from '../ui/field';
import { PasswordField, TextArea, TextField } from '../ui/fields';
import { Group, Row as FieldRow } from '../ui/group';
import { Button } from '../ui/primitives';
import { Segmented } from '../ui/segments';
import { Switch } from '../ui/switch';
import {
  ExtensionBody,
  ExtensionItemList,
  ExtensionItemRow,
  ExtensionNote,
  ExtensionSection,
} from './extension-detail';
import { MCP_PROBE_NO_OAUTH, MCP_PROBE_UNREACHABLE } from '../../shared/mcp-error-codes';
import { mcpErrorWording, mcpRowDescription, mcpStatus, probeMcpAuth } from './mcp-editor-dialog';
import { PluginInfo } from './plugin-info';
import { label, text, type PanelContext, type RecordValue as Row } from './capability-data';
import { mcpReason } from './connector-rows';
import { openExternalUrl } from './desktop-bridge';

/** "내 Google 키 사용": the user's own Google OAuth client; with it Google
 *  Calendar and Drive appear in the list. The downloaded client_secret_*.json
 *  is picked or pasted. */
export function GoogleOwnKeyDialog({
  active,
  newAccountOf,
  onClose,
}: {
  active: boolean;
  /** Also adds one more account of this connector on the key, then signs it in. */
  newAccountOf: ConnectorCatalogEntry | null;
  onClose(): void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const [pasted, setPasted] = useState('');
  const file = useRef<HTMLInputElement>(null);
  const finish = (work: () => Promise<void>, done: string) => {
    setBusy(true);
    setError('');
    work()
      .then(() => {
        announceConnectorsChanged();
        showDesktopToast(done, 'success');
        onClose();
      })
      .catch((reason) => setError(caughtNotice(reason)))
      .finally(() => setBusy(false));
  };
  const apply = (source: string) =>
    finish(async () => {
      let parsed: ReturnType<typeof parseGoogleClientJson>;
      try {
        parsed = parseGoogleClientJson(source);
      } catch (reason) {
        throw new WordedError(t(errorMessage(reason)));
      }
      const added = await applyGoogleOwnKey(invokeCapability, parsed, newAccountOf?.id);
      // The new account's server runs on the key now: its sign-in may start.
      if (added && newAccountOf) {
        connectCatalogConnector(newAccountOf, '', null, { server: added }).catch((reason) =>
          showNoticeToast(caughtNotice(reason, t("Couldn't connect {{name}}.", { name: newAccountOf.name })))
        );
      }
    }, t('Your Google key is in use.'));
  return (
    <Dialog
      size="small"
      data-extension-dialog="connector-key"
      title={t('Use my Google key')}
      onClose={onClose}
      onSubmit={() => {
        if (pasted.trim()) apply(pasted);
      }}
      error={error}
      left={
        active && (
          <Button
            variant="quiet"
            disabled={busy}
            onClick={() => finish(() => revertGoogleOwnKey(invokeCapability), t('Back to the Mixdog key.'))}
          >
            {t('Switch back to the Mixdog key')}
          </Button>
        )
      }
      main={{ label: t('Apply'), disabled: busy || !pasted.trim() }}
    >
      <ol className="connectors-can-do">
        <li>{t('Create a Google Cloud project and enable the Calendar and Drive APIs.')}</li>
        <li>
          {t('Create an OAuth client of type "Desktop app".')}{' '}
          <button
            type="button"
            className="connectors-link"
            onClick={() => openExternalUrl('https://console.cloud.google.com/apis/credentials')}
          >
            {t('Open Credentials')} ↗
          </button>
        </li>
        <li>
          {t('Add yourself as a test user.')}{' '}
          <button
            type="button"
            className="connectors-link"
            onClick={() => openExternalUrl('https://console.cloud.google.com/auth/audience')}
          >
            {t('Open Audience')} ↗
          </button>
        </li>
        <li>
          {t(
            "Optional: to avoid signing in again every week, press 'Publish app' on the Audience page. It is only for you, so no review is needed; at sign-in, press Advanced → Continue on the 'unverified app' screen."
          )}{' '}
          <button
            type="button"
            className="connectors-link"
            onClick={() => openExternalUrl('https://console.cloud.google.com/auth/audience')}
          >
            {t('Open Audience')} ↗
          </button>
        </li>
        <li>{t('Pick the downloaded client_secret_*.json file.')}</li>
      </ol>
      <Group>
        <FieldRow title={t('Client file')} layout="auto">
          <Button disabled={busy} onClick={() => file.current?.click()}>
            {t('Browse')}
          </Button>
        </FieldRow>
        <FieldRow title={t('Or paste the JSON')} layout="wide">
          <TextArea mono value={pasted} onChange={setPasted} autoComplete="off" spellCheck={false} disabled={busy} />
        </FieldRow>
      </Group>
      <input
        ref={file}
        type="file"
        hidden
        aria-label={t('Client file')}
        accept=".json,application/json"
        disabled={busy}
        onChange={(event) => {
          const picked = event.currentTarget.files?.[0];
          event.currentTarget.value = '';
          if (picked) void picked.text().then(apply, (reason) => setError(rawNotice(reason)));
        }}
      />
    </Dialog>
  );
}

/** API-key services: one field and where to get the key. */
export function ConnectorKeySheet({
  entry,
  add = false,
  onClose,
}: {
  entry: ConnectorCatalogEntry;
  /** One more account of the connector, not a reconnect of its first. */
  add?: boolean;
  onClose(): void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const backend = entry.backend.kind === 'apiKey' ? entry.backend : null;
  const connectionString = Boolean(backend?.env?.includes('CONNECTION_STRING'));
  const KeyField = connectionString ? TextField : PasswordField;
  return (
    <Dialog
      size="small"
      data-extension-dialog="connector-key"
      icon={<ConnectorIcon id={entry.id} name={entry.name} />}
      title={t('Connect {{name}}', { name: entry.name })}
      onClose={onClose}
      onSubmit={(form) => {
        const key = String(new FormData(form).get('connector-key') || '').trim();
        if (!key) return;
        setBusy(true);
        setError('');
        connectCatalogConnector(entry, key, null, add ? { add: true } : {})
          .then(onClose)
          .catch((reason) => setError(caughtNotice(reason, t("Couldn't connect {{name}}.", { name: entry.name }))))
          .finally(() => setBusy(false));
      }}
      text={
        <>
          {t('This service needs a key instead of a sign-in.')}{' '}
          {backend?.keyUrl && (
            <button type="button" className="connectors-link" onClick={() => openExternalUrl(backend.keyUrl)}>
              {t('Where to get a key')} ↗
            </button>
          )}
        </>
      }
      error={error}
      main={{ label: t('Connect'), disabled: busy }}
    >
      <Group>
        <FieldRow title={connectionString ? t('Connection string') : t('API key')} layout="wide">
          <KeyField
            name="connector-key"
            mono
            placeholder={backend?.placeholder}
            autoComplete="off"
            spellCheck={false}
            required
            disabled={busy}
          />
        </FieldRow>
      </Group>
    </Dialog>
  );
}

export function GmailAppPasswordDialog({
  entry,
  account,
  target,
  onClose,
}: {
  entry: ConnectorCatalogEntry;
  account: string;
  /** The server to reconnect; `{ add: true }` makes one more account. */
  target: { server?: string; add?: boolean };
  onClose(): void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  // Opening the dialog opens Google's app-password page in the default browser.
  useEffect(() => {
    openExternalUrl(GMAIL_APP_PASSWORD.helpUrl);
  }, []);
  return (
    <Dialog
      size="small"
      data-extension-dialog="connector-key"
      icon={<ConnectorIcon id={entry.id} name={entry.name} />}
      title={t('Connect Gmail with an app password')}
      onClose={onClose}
      onSubmit={(form) => {
        const field = form.elements.namedItem('gmail-app-password') as HTMLInputElement | null;
        const email = (form.elements.namedItem('gmail-address') as HTMLInputElement | null)?.value ?? '';
        const password = field?.value ?? '';
        setBusy(true);
        setError('');
        connectCatalogConnector(entry, '', { email, password }, target)
          .then(onClose)
          .catch((reason) => {
            if (field) field.value = '';
            setError(gmailAppPasswordErrorText(reason));
          })
          .finally(() => setBusy(false));
      }}
      text={t('The Google app password page was opened in your browser.')}
      error={error}
      main={{ label: t('Connect'), disabled: busy }}
    >
      <ol className="connectors-steps">
        <li>
          <div className="connectors-step-body">
            <b>{t('Create an app password at Google')}</b>
            <p className="connectors-hint">
              {t('Enter "Mixdog" as the app name and press Create. 2-Step Verification must be on.')}
            </p>
            <Button onClick={() => openExternalUrl(GMAIL_APP_PASSWORD.helpUrl)}>
              {t('Open the app password page')} ↗
            </Button>
          </div>
        </li>
        <li>
          <div className="connectors-step-body">
            <b>{t('Paste the address and the 16 characters')}</b>
            <Group>
              <FieldRow title={t('Gmail address')} layout="wide">
                <TextField
                  name="gmail-address"
                  type="email"
                  defaultValue={account}
                  placeholder="name@gmail.com"
                  autoComplete="username"
                  spellCheck={false}
                  required
                  disabled={busy}
                />
              </FieldRow>
              <FieldRow title={t('App password')} layout="wide">
                <PasswordField
                  name="gmail-app-password"
                  mono
                  placeholder="xxxx xxxx xxxx xxxx"
                  required
                  disabled={busy}
                />
              </FieldRow>
            </Group>
          </div>
        </li>
      </ol>
    </Dialog>
  );
}

const KIND_LABEL: Record<ConnectorSourceKind, () => string> = {
  'mcp-url': () => t('Remote MCP server'),
  'mcp-command': () => t('Program on this computer'),
  plugin: () => t('Plugin'),
};

/** "커스텀 커넥터 추가": one field. The paste is detected (never run), a light
 *  choice settles an ambiguous one, and 고급 opens the structured editor. */
export function CustomConnectorDialog({
  taken,
  run,
  onAdvanced,
  onGoogleKey,
  onClose,
}: {
  taken: string[];
  run: PanelContext['run'];
  onAdvanced(): void;
  onGoogleKey(): void;
  onClose(): void;
}) {
  const [value, setValue] = useState('');
  const [choice, setChoice] = useState<ConnectorSourceKind | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const detected = detectConnectorSource(value);
  const options = detected ? [detected.kind, ...detected.alternatives] : [];
  const kind = detected ? (choice && options.includes(choice) ? choice : detected.kind) : null;
  const note =
    kind === 'mcp-url'
      ? t('A remote MCP server. If it needs a sign-in, you are guided right after.')
      : kind === 'mcp-command'
        ? t('An MCP server that runs on this computer.')
        : kind === 'plugin'
          ? t('A plugin. The app installs it and lists its connections.')
          : '';
  const submit = async () => {
    if (!detected || !kind) return;
    setBusy(true);
    setError('');
    try {
      if (kind === 'plugin') {
        await run('addPlugin', [detected.source ?? value.trim()], 'addPlugin', true, false, 'throw');
        onClose();
        return;
      }
      if (kind === 'mcp-url') {
        // An address that cannot be reached, or answers 401 with no OAuth sign-in, is told here, before it is added and a
        // sign-in it cannot finish is started. A server only slow to answer, or a host without the probe, is still added.
        const probe = record(await probeMcpAuth(run, { type: 'http', url: detected.url }));
        const code = typeof probe.errorCode === 'string' ? probe.errorCode : '';
        if (code === MCP_PROBE_UNREACHABLE || code === MCP_PROBE_NO_OAUTH) {
          const cause = { message: String(probe.error || ''), code };
          setError({ summary: mcpErrorWording(cause) || t('Connection failed'), error: cause });
          return;
        }
      }
      const name = uniqueServerName(detected.name, taken);
      const input =
        kind === 'mcp-url'
          ? { name, type: 'http', url: detected.url }
          : { name, type: 'stdio', command: detected.command, args: detected.args ?? [] };
      await run('addMcpServer', [input], 'addMcpServer', true, false, 'throw');
      onClose();
      const row = (await readMcpServers()).find((server) => server.name === name);
      announceConnectorsChanged();
      if (row?.authRequired === true) await startConnectorLogin(name, name);
      else if (row?.connected === true) showDesktopToast(t('Connected to {{name}}', { name }), 'success');
      else if (row?.error)
        showErrorToast(mcpErrorWording(row.error) || t("Couldn't connect {{name}}.", { name }), row.error);
    } catch (reason) {
      setError(
        caughtNotice(reason, kind === 'plugin' ? t("Couldn't add the plugin.") : t("Couldn't add the MCP server."))
      );
    } finally {
      setBusy(false);
    }
  };
  return (
    <Dialog
      size="small"
      data-extension-dialog="connector-add"
      icon={<Blocks size={16} aria-hidden="true" />}
      title={t('Add custom connector')}
      onClose={onClose}
      onSubmit={() => void submit()}
      error={error}
      left={
        <>
          <Button variant="quiet" disabled={busy} onClick={onAdvanced}>
            {t('Advanced')}
          </Button>
          <Button variant="quiet" disabled={busy} onClick={onGoogleKey}>
            {t('Use my Google key')}
          </Button>
        </>
      }
      main={{ label: t('Connect'), disabled: busy || !kind }}
    >
      <Group>
        <FieldRow title={t('Address or command')} layout="wide">
          <TextField
            name="connector-source"
            mono
            value={value}
            placeholder={t('Paste an address or a command')}
            spellCheck={false}
            autoComplete="off"
            disabled={busy}
            onChange={(next) => {
              setValue(next);
              setChoice(null);
            }}
          />
          <div data-connector-detected={kind ?? ''} role="status">
            <FieldNote>{note || t('MCP addresses, npx … commands and plugin links all work.')}</FieldNote>
          </div>
        </FieldRow>
        {options.length > 1 && kind && (
          <FieldRow title={t('What is this?')} layout="wide">
            <Segmented
              fill
              value={kind}
              disabled={busy}
              options={options.map((option) => ({ value: option, label: KIND_LABEL[option]() }))}
              onChange={(next) => setChoice(next)}
            />
          </FieldRow>
        )}
      </Group>
    </Dialog>
  );
}

/** "플러그인 삭제…": what goes with the plugin before anything is removed. */
export function PluginRemovalDialog({
  plugin,
  servers,
  busy,
  onConfirm,
  onClose,
}: {
  plugin: Row;
  servers: Row[];
  busy: boolean;
  onConfirm(): void;
  onClose(): void;
}) {
  const managed = plugin.managed !== false;
  const root = text(plugin.root);
  return (
    <Dialog
      size="small"
      title={t('Remove {{name}}?', { name: label(plugin) })}
      onClose={onClose}
      main={{ label: t('Remove plugin'), danger: true, disabled: busy, onClick: onConfirm }}
    >
      <ExtensionBody>
        <ExtensionSection title={t('What is removed')}>
          <ExtensionItemList>
            <ExtensionItemRow
              icon={<Plug size={16} aria-hidden="true" />}
              title={t('Connections')}
              description={servers.length ? servers.map((server) => String(server.name)).join(', ') : t('None')}
            />
            <ExtensionItemRow
              title={t('Hooks')}
              description={plugin.hooks === true ? t('Its hooks stop running.') : t('None')}
            />
            <ExtensionItemRow
              title={t('Files')}
              description={
                managed
                  ? t('The folder the app installed is deleted: {{path}}', { path: root })
                  : t('Your local folder stays as it is: {{path}}', { path: root })
              }
              tone={managed ? 'warn' : 'muted'}
            />
          </ExtensionItemList>
        </ExtensionSection>
      </ExtensionBody>
    </Dialog>
  );
}

/** A plugin that brings MCP: package management (on/off, update, remove with
 *  its impact) and its connections. */
export function ConnectorPluginDialog({
  plugin,
  servers,
  busy,
  locked,
  run,
  onOpenServer,
  onRemove,
  onClose,
}: {
  plugin: Row;
  servers: Row[];
  busy: boolean;
  locked: boolean;
  run: PanelContext['run'];
  onOpenServer(name: string): void;
  onRemove(): void;
  onClose(): void;
}) {
  const problems = (Array.isArray(plugin.mcpErrors) ? plugin.mcpErrors : []).map((error) => {
    const row = record(error);
    return [text(row.key), text(row.message)].filter(Boolean).join(': ');
  });
  return (
    <Dialog
      size="middle"
      data-extension-dialog="plugin"
      title={label(plugin)}
      icon={<Blocks size={16} aria-hidden="true" />}
      text={text(plugin.description) || [text(plugin.version), text(plugin.sourceType)].filter(Boolean).join(' · ')}
      tools={
        <Switch
          label={`${label(plugin)} · ${t('Enabled')}`}
          checked={plugin.enabled !== false}
          disabled={busy || locked}
          onChange={(next) => run('setPluginEnabled', [plugin, next])}
        />
      }
      left={
        <>
          <Button variant="quiet-danger" disabled={busy || locked} onClick={onRemove}>
            {t('Remove plugin…')}
          </Button>
          <Button disabled={busy || locked} onClick={() => void run('updatePlugin', [plugin])}>
            {plugin.sourceType === 'local' ? t('Update metadata') : t('Update plugin')}
          </Button>
        </>
      }
      cancel={t('Close')}
      onClose={onClose}
    >
      <ExtensionBody>
        {problems.map((problem) => (
          <ExtensionNote key={problem} tone="danger">
            {t('MCP problem: {{message}}', { message: problem })}
          </ExtensionNote>
        ))}
        <ExtensionSection title={t('Connections')} count={servers.length}>
          {plugin.enabled === false && servers.length > 0 && (
            <ExtensionNote>{t('Turn the plugin on to connect its MCP servers.')}</ExtensionNote>
          )}
          <ExtensionItemList>
            {servers.map((server) => {
              const status = mcpStatus(server);
              return (
                <ExtensionItemRow
                  key={String(server.name)}
                  icon={<Plug size={16} aria-hidden="true" />}
                  title={String(server.name)}
                  description={mcpReason(server) || mcpRowDescription(server)}
                  status={status.label}
                  tone={status.tone}
                  control={<Button onClick={() => onOpenServer(String(server.name))}>{t('Details')}</Button>}
                />
              );
            })}
          </ExtensionItemList>
        </ExtensionSection>
        <PluginInfo plugin={plugin} />
      </ExtensionBody>
    </Dialog>
  );
}
