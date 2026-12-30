import { emptyStateHost } from '../empty-state-host';
import { Globe, KeyRound, MoreHorizontal } from 'lucide-react';
import { useCallback, useEffect, useRef, useState } from 'react';

import type {
  DesktopApi,
  DesktopBrowserSignedInSite,
  DesktopLinkedSignIn,
  DesktopVaultLogin,
} from '../../shared/contract';
import { ErrorNotice } from '../ErrorNotice';
import { t } from '../i18n';
import { ScmContextMenu, type ScmContextMenuState } from '../ScmContextMenu';
import { BrowserImportDialog } from '../BrowserImportDialog';
import { Button, IconButton } from '../ui/primitives';
import { SettingsConfirmDialog, ToggleRow } from './capability-controls';
import { BrowserPermissionsGroup } from './browser-permissions';
import { CookieAutoImportGroup } from './cookie-auto-import';
import { type AuthFilter, type AuthRow, authCounts, filterAuthRows, mergeAuthRows } from './auth-rows';
import { loginSavePayload } from './auth-login-draft';
import { writeDesktopStatus } from './desktop-status-cache';
import { useDesktopStatus } from './use-desktop-status';
import { watchSettingsRead } from './read-recovery';
import { Chip } from '../ui/chip';
import { Dialog } from '../ui/dialog';
import { PasswordField, SearchField, TextField } from '../ui/fields';
import { Group, Row } from '../ui/group';
import { Segmented } from '../ui/segments';

type AuthApi = Partial<DesktopApi>;

/** How a row's login got here (mockup source line); a cookie-only site "stays
 *  signed in", a remembered "Continue with Google/GitHub" is a linked sign-in. */
function sourceText(row: AuthRow): string {
  if (row.linked) return t('Linked sign-in');
  if (!row.hasPassword) return t('Stays signed in');
  switch (row.source) {
    case 'csv':
      return t('From CSV');
    case 'chat':
      return t('Saved from chat');
    case 'manual':
      return t('Added manually');
    default:
      return t('Imported from Chrome');
  }
}

const INITIAL_ROWS = 8;

interface LoginDialogState {
  login: DesktopVaultLogin | null;
}

/** The vault logins, signed-in sites and linked sign-ins, re-read every time the page is shown (the panel stays
 *  mounted while hidden, so a mount-only load would keep a stale list). */
function useAuthLists(api: AuthApi, active: boolean) {
  const [logins, setLogins] = useState<DesktopVaultLogin[] | null>(null);
  const [sites, setSites] = useState<DesktopBrowserSignedInSite[]>([]);
  const [linked, setLinked] = useState<DesktopLinkedSignIn[]>([]);
  const [readError, setReadError] = useState('');
  // Only the newest read lands: an older one answering late never restores
  // a stale list or clears a newer error.
  const listRead = useRef(0);
  const refreshList = useRef<(() => void) | null>(null);
  const reload = useCallback(
    async (signal: AbortSignal) => {
      const read = ++listRead.current;
      try {
        const [vaultLogins, signedIn, linkedSignIns] = await Promise.all([
          Promise.resolve(api.browserVaultLogins?.()).then((value) => value ?? []),
          Promise.resolve(api.browserSignedInSites?.()).then((value) => value ?? []),
          Promise.resolve(api.browserLinkedSignIns?.()).then((value) => value ?? []),
        ]);
        if (signal.aborted || read !== listRead.current) return;
        setLogins(vaultLogins);
        setSites(signedIn);
        setLinked(linkedSignIns);
        setReadError('');
      } catch (reason) {
        if (signal.aborted || read !== listRead.current) return;
        setReadError(reason instanceof Error ? reason.message : String(reason));
      }
    },
    [api]
  );
  useEffect(() => {
    if (!active) return;
    const watch = watchSettingsRead(api, reload, 10_000);
    refreshList.current = watch.replace;
    return () => {
      listRead.current += 1;
      refreshList.current = null;
      watch.stop();
    };
  }, [active, api, reload]);
  return { logins, sites, linked, readError, listRead, refreshList };
}

/** The filterable, searchable list of login rows; owns the filter, query and paging state. */
function LoginList({
  rows,
  loaded,
  noLogins,
  busy,
  onOpenMenu,
}: {
  rows: AuthRow[];
  loaded: boolean;
  noLogins: boolean;
  busy: boolean;
  onOpenMenu(row: AuthRow, point: { x: number; y: number }): void;
}) {
  const [query, setQuery] = useState('');
  const [filter, setFilter] = useState<AuthFilter | null>(null);
  const [visible, setVisible] = useState(INITIAL_ROWS);
  const counts = authCounts(rows);
  // Until the user picks one, the switch opens on the side that has logins.
  // The cookie-only option (which also holds the linked sign-ins) disappears
  // at zero; its filter then falls back.
  const preferred: AuthFilter = filter ?? (counts.password === 0 && counts.cookies > 0 ? 'cookies' : 'password');
  const activeFilter: AuthFilter = preferred === 'cookies' && counts.cookies === 0 ? 'password' : preferred;
  const shown = filterAuthRows(rows, activeFilter, query);
  const filters: Array<{ value: AuthFilter; label: string; count: number }> = [
    { value: 'password', label: t('Saved password'), count: counts.password },
  ];
  if (counts.cookies > 0) filters.push({ value: 'cookies', label: t('Stay signed in only'), count: counts.cookies });
  let emptyMessage: string | null = null;
  if (!loaded) emptyMessage = t('Loading…');
  else if (noLogins) emptyMessage = t('No logins yet. Import from Chrome for agent sign-in (1 approval).');
  else if (shown.length === 0) emptyMessage = query.trim() ? t('No results found.') : t('No saved logins yet.');
  return (
    <>
      {loaded && !noLogins && (
        <div className="auth-filter">
          <Segmented
            label={t('Logins')}
            value={activeFilter}
            options={filters}
            onChange={(value) => {
              setFilter(value);
              setVisible(INITIAL_ROWS);
            }}
          />
          <SearchField
            value={query}
            placeholder={t('Search sites and usernames')}
            label={t('Search sites and usernames')}
            onChange={(value) => {
              setQuery(value);
              setVisible(INITIAL_ROWS);
            }}
          />
        </div>
      )}
      {emptyMessage !== null ? (
        <p className="settings-empty mx-empty-state" ref={emptyStateHost}>
          {emptyMessage}
        </p>
      ) : (
        <ul className="auth-list">
          {shown.slice(0, visible).map((row) => (
            <li key={row.key} className="auth-row">
              <span className="auth-row-icon" aria-hidden="true">
                <Globe size={16} />
              </span>
              <span className="auth-row-copy">
                <b>{row.host}</b>
                <small>
                  {row.linked && <Chip tone="key">{row.linked.provider}</Chip>}
                  {row.username ? <span className="auth-user">{row.username}</span> : null}
                  {row.hasPassword && (
                    <Chip tone="ok">
                      <KeyRound size={12} aria-hidden="true" /> {t('Password')}
                    </Chip>
                  )}
                  {row.hasTotp && <Chip tone="key">{t('Authenticator key')}</Chip>}
                  {row.cookies > 0 && <Chip>{t('Cookies {{count}}', { count: row.cookies })}</Chip>}
                  {row.loggedOut && <Chip tone="warn">{t('Signed out')}</Chip>}
                  <span className="auth-source">· {sourceText(row)}</span>
                </small>
              </span>
              <IconButton
                icon={<MoreHorizontal size={16} aria-hidden="true" />}
                label={t('Edit login')}
                disabled={busy}
                onClick={(event) => {
                  const rect = event.currentTarget.getBoundingClientRect();
                  onOpenMenu(row, { x: rect.right, y: rect.bottom });
                }}
              />
            </li>
          ))}
          {shown.length > visible && (
            <li>
              <Button variant="quiet" onClick={() => setVisible((count) => count + INITIAL_ROWS)}>
                {t('Show {{count}} more', { count: shown.length - visible })}
              </Button>
            </li>
          )}
        </ul>
      )}
    </>
  );
}

/** The browser sign-in switches; each stays hidden until the settings are known. */
function BrowserSettingToggles({
  api,
  active,
  onError,
}: {
  api: AuthApi;
  active: boolean;
  onError(message: string): void;
}) {
  const settings = useDesktopStatus(api, 'settings', active, 10_000);
  const autoSignIn = settings ? settings.browserAutoSignIn !== false : null;
  const saveChatLogins = settings ? settings.saveChatLogins !== false : null;
  const hidDevices = settings ? settings.browserHidDevices === true : null;
  const toggleSetting = (key: 'browserAutoSignIn' | 'saveChatLogins' | 'browserHidDevices', next: boolean) => {
    // The choice shows while the write is in flight.
    void writeDesktopStatus(api, 'settings', () => api.updateSetting?.(key, next), { [key]: next }).catch((reason) =>
      onError(reason instanceof Error ? reason.message : String(reason))
    );
  };
  return (
    <Group>
      {autoSignIn !== null && (
        <ToggleRow
          title={t('Auto login')}
          description={t('The agent signs in by itself with saved logins.')}
          showDescription
          checked={autoSignIn}
          onChange={(next) => toggleSetting('browserAutoSignIn', next)}
        />
      )}
      {saveChatLogins !== null && (
        <ToggleRow
          title={t('Save logins entered in chat')}
          description={t('Save logins you enter in chat.')}
          showDescription
          checked={saveChatLogins}
          onChange={(next) => toggleSetting('saveChatLogins', next)}
        />
      )}
      {hidDevices !== null && (
        <ToggleRow
          title={t('HID device connections')}
          description={t('Lets browser sites request a HID device you choose.')}
          showDescription
          checked={hidDevices}
          onChange={(next) => toggleSetting('browserHidDevices', next)}
        />
      )}
    </Group>
  );
}

export function AuthPanel({ api = window.mixdogDesktop, active = true }: { api?: AuthApi; active?: boolean } = {}) {
  const { logins, sites, linked, readError, listRead, refreshList } = useAuthLists(api, active);
  const [menu, setMenu] = useState<ScmContextMenuState | null>(null);
  const [dialog, setDialog] = useState<LoginDialogState | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [importRevision, setImportRevision] = useState(0);
  const [confirmClear, setConfirmClear] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');

  const run = async (work: () => Promise<unknown>) => {
    listRead.current += 1;
    setBusy(true);
    setError('');
    try {
      await work();
      refreshList.current?.();
    } catch (reason) {
      setError(reason instanceof Error ? reason.message : String(reason));
    } finally {
      setBusy(false);
    }
  };

  const rows = mergeAuthRows(logins ?? [], sites, linked);
  const noLogins = logins !== null && rows.length === 0;

  const openMenu = (row: AuthRow, point: { x: number; y: number }) => {
    const items = [];
    if (row.loginId) {
      items.push({
        id: 'edit',
        label: t('Edit login'),
        onSelect: () => {
          const login = (logins ?? []).find((entry) => entry.id === row.loginId) ?? null;
          window.setTimeout(() => setDialog({ login }), 0);
        },
      });
    }
    if (row.cookies > 0) {
      items.push({
        id: 'signout',
        label: t('Sign out'),
        onSelect: () => void run(() => api.browserSignOutSite?.(row.host) ?? Promise.resolve()),
      });
    }
    if (row.loginId) {
      items.push({
        id: 'delete',
        label: t('Delete login'),
        danger: true,
        separatorBefore: items.length > 0,
        onSelect: () => void run(() => api.browserVaultDelete?.(row.loginId as string) ?? Promise.resolve()),
      });
    }
    const link = row.linked;
    if (link) {
      items.push({
        id: 'delete',
        label: t('Delete'),
        danger: true,
        onSelect: () => void run(() => api.browserLinkedSignInDelete?.(link.id) ?? Promise.resolve()),
      });
    }
    if (items.length) setMenu({ label: row.host, ...point, items });
  };

  return (
    <>
      <CookieAutoImportGroup api={api} active={active} revision={importRevision} />

      <Group
        title={t('Logins')}
        actions={
          <div className="auth-tools">
            <Button
              variant={noLogins ? 'primary' : 'secondary'}
              disabled={!api.browserProfileImportSources}
              onClick={() => setImportOpen(true)}
            >
              {t('Import')}
            </Button>
            <IconButton size="sm" icon="plus" label={t('Add login')} onClick={() => setDialog({ login: null })} />
          </div>
        }
      >
        <LoginList rows={rows} loaded={logins !== null} noLogins={noLogins} busy={busy} onOpenMenu={openMenu} />
        {error ? (
          <ErrorNotice error={error} />
        ) : (
          readError && <ErrorNotice failed={t("Couldn't load saved sign-ins.")} error={readError} />
        )}
      </Group>

      <BrowserSettingToggles api={api} active={active} onError={setError} />

      <BrowserPermissionsGroup api={api} active={active} />

      {!noLogins && logins !== null && (
        <div>
          <Button
            variant="quiet-danger"
            disabled={busy || !api.browserClearSignIns}
            onClick={() => setConfirmClear(true)}
          >
            {t('Clear all saved logins')}
          </Button>
        </div>
      )}

      <ScmContextMenu state={menu} onClose={() => setMenu(null)} />
      {dialog && (
        <LoginDialog
          login={dialog.login}
          busy={busy}
          onClose={() => setDialog(null)}
          onSave={(input) =>
            run(async () => {
              await api.browserVaultSave?.(input);
              setDialog(null);
            })
          }
        />
      )}
      <BrowserImportDialog
        layer="settings"
        open={importOpen}
        onClose={() => {
          setImportOpen(false);
          setImportRevision((count) => count + 1);
          refreshList.current?.();
        }}
      />
      {confirmClear && (
        <SettingsConfirmDialog
          options={{
            title: t('Clear all saved logins?'),
            description: t(
              'Every site is signed out and the passwords, cookies and history imported from Chrome are deleted.'
            ),
            danger: true,
            confirmLabel: t('Clear all'),
            onConfirm: () => void run(() => api.browserClearSignIns?.() ?? Promise.resolve()),
          }}
          onClose={() => setConfirmClear(false)}
        />
      )}
    </>
  );
}

/** 로그인 추가 / 로그인 수정: the only place a password or authenticator key is
 *  entered. A blank password on edit keeps the saved one. */
function LoginDialog({
  login,
  busy,
  onClose,
  onSave,
}: {
  login: DesktopVaultLogin | null;
  busy: boolean;
  onClose(): void;
  onSave(input: {
    id?: string;
    origin: string;
    username: string;
    password?: string;
    totpSecret?: string;
    note?: string;
  }): void;
}) {
  const [site, setSite] = useState(() => (login ? login.origin.replace(/^https?:\/\//, '') : ''));
  const [username, setUsername] = useState(login?.username ?? '');
  const [password, setPassword] = useState('');
  const [totpSecret, setTotpSecret] = useState('');
  const [totpCleared, setTotpCleared] = useState(false);
  const [note, setNote] = useState(login?.note ?? '');

  const submit = () => {
    onSave(
      loginSavePayload({
        ...(login ? { id: login.id } : {}),
        site,
        username,
        password,
        totpSecret,
        totpCleared,
        note,
      })
    );
  };

  return (
    <Dialog
      size="small"
      title={login ? t('Edit saved login') : t('Add login')}
      text={t('Use this login only on this site.')}
      locked={busy}
      onClose={onClose}
      onSubmit={submit}
      main={{ label: t('Save'), disabled: !site.trim() || !username.trim() || (!login && !password) }}
    >
      <Group>
        <Row title={t('Site')}>
          <TextField autoComplete="off" spellCheck={false} value={site} onChange={setSite} />
        </Row>
        <Row title={t('Username or email')}>
          <TextField autoComplete="off" spellCheck={false} value={username} onChange={setUsername} />
        </Row>
        <Row title={t('Password')} layout={login ? 'wide' : 'value'}>
          <PasswordField
            autoComplete="new-password"
            placeholder={login ? t('Leave blank to keep the saved password.') : ''}
            value={password}
            onChange={setPassword}
          />
        </Row>
        <Row title={t('Authenticator app key (optional)')} layout="wide">
          <TextField
            autoComplete="off"
            spellCheck={false}
            placeholder={t('Key under the QR code, or an otpauth:// address')}
            disabled={totpCleared}
            value={totpSecret}
            onChange={(value) => {
              setTotpSecret(value);
              setTotpCleared(false);
            }}
          />
          {/* Editing a login with a saved key: the field is blank (the key
              is never shown), so an unchanged edit must not wipe it. An
              explicit removal is the only way to clear it here. */}
          {login?.hasTotp && (
            <div className="auth-field-note">
              {totpCleared && <span>{t('The authenticator key will be removed when you save.')}</span>}
              <Button
                size="sm"
                variant={totpCleared ? 'quiet' : 'quiet-danger'}
                onClick={() => {
                  setTotpCleared(!totpCleared);
                  if (!totpCleared) setTotpSecret('');
                }}
              >
                {totpCleared ? t('Undo') : t('Remove authenticator key')}
              </Button>
            </div>
          )}
        </Row>
        <Row title={t('Note (optional)')}>
          <TextField autoComplete="off" value={note} onChange={setNote} />
        </Row>
      </Group>
      <div className="auth-dialog-help">
        <KeyRound size={12} aria-hidden="true" />
        {t('Encrypted and never shown to the agent.')}
      </div>
    </Dialog>
  );
}
