import { Fragment, useState } from 'react';

import type { DesktopApi } from '../../shared/contract';
import { PANE_SPLIT_SHORTCUT, WORKSPACE_SHORTCUT_SPECS, type WorkspaceShortcutGroup } from '../app-workspace-shortcuts';
import { DoctorDialog, type DoctorPage, isAppView } from '../command-surface-doctor';
import { t } from '../i18n';
import { customProviderDisplayNames, resolveProviderDisplayName } from '../model-catalog';
import { record } from '../record-utils';
import { isSshConnectionWindow } from '../desktop-connection';
import { isRemoteHostRenderer } from '../remote-ui-projection';
import { useSessionTabMode } from '../session-tab-mode';
import { updaterBusyNotice } from '../use-desktop-updater';
import { AboutPanel } from './about-panel';
import { AuthPanel } from './auth-panel';
import { BuiltInFeaturesPanel } from './built-in-features-panel';
import { ComposerStudioPanel } from './composer-studio';
import { ConnectionPanel } from './connection-panel';
import { DeveloperPanel } from './developer-panel';
import { CreditsPanel } from './credits-panel';
import { writeDesktopStatus } from './desktop-status-cache';
import { useDesktopStatus } from './use-desktop-status';
import { DisplayPanel, GeneralPanel, WorkPanel } from './general-panel';
import { HarnessModelPanel } from './harness-model-panel';
import { HarnessRolesPanel } from './harness-roles-panel';
import { HarnessDelegationPanel, HarnessOutputStylePanel } from './harness-style-mode-panels';
import { HarnessSystemPanel } from './harness-system-panel';
import { HarnessToolsPanel } from './harness-tools-panel';
import { categoryForSettingsItem } from './settings-items';
import { SkinPanel } from './skin-panel';
import { StoragePanel } from './storage-panel';
import { BotsPanel } from './desktop-pet-toggle';
import { NotificationsPanel } from './notification-panel';
import { NetworkProxyGroup } from './network-proxy-settings';
import { WorktreesPanel } from './worktrees-panel';

import { AutoSaveRow, ResourceRow, SelectRow, ToggleRow } from './capability-controls';
import { setScrollJumpLogEnabled, useScrollJumpLogEnabled } from '../transcript-scroll-jump-log';
import { durationTextInput, rows, type CapabilityCategory, type PanelContext } from './capability-data';
import { formatElapsed } from '../text-format';
import { McpPanel, PluginExtensionsPanel, SkillsPanel } from './extension-panels';
import { ConnectorsPanel } from './connectors-panel';
import { PhoneUpdatePanel } from './phone-app-update-group';
import { ProvidersPanel } from './provider-panel';
import { ModelManagementPanel } from './model-management-panel';
import { desktopBridge } from './desktop-bridge';
import { Group } from '../ui/group';
import { Button } from '../ui/primitives';
import { Switch } from '../ui/switch';

export { OAuthControl } from './provider-panel';

export function CategoryPanel({ category, context }: { category: CapabilityCategory; context: PanelContext }) {
  if (category === 'builtins') return <BuiltInFeaturesPanel {...context} />;
  if (category === 'harness-system') return <HarnessSystemPanel {...context} />;
  if (category === 'harness-model') return <HarnessModelPanel {...context} />;
  if (category === 'harness-tools') return <HarnessToolsPanel {...context} />;
  if (category === 'output-style') return <HarnessOutputStylePanel {...context} />;
  if (category === 'delegation') return <HarnessDelegationPanel {...context} />;
  if (category === 'harness-roles') return <HarnessRolesPanel {...context} />;
  if (category === 'providers') return <ProvidersPanel {...context} />;
  if (category === 'models') return <ModelManagementPanel {...context} />;
  if (category === 'git') return <BuiltInFeaturesPanel {...context} initialFeature="git" />;
  if (category === 'mcp' || category === 'skills') return <McpPanel {...context} />;
  if (category === 'plugins') return <PluginExtensionsPanel {...context} />;
  if (category === 'connectors') return <ConnectorsPanel {...context} />;
  if (category === 'user-skills') return <SkillsPanel {...context} />;
  if (category === 'context') return <ContextPanel {...context} />;
  if (category === 'system') return <SystemPanel {...context} />;
  if (category === 'storage') return <StoragePanel active={context.active} />;
  if (category === 'shortcuts') return <ShortcutsPanel />;
  if (category === 'connection') return <ConnectionPanel api={context.api} active={context.active} />;
  if (category === 'auth') return <AuthPanel api={context.api} active={context.active} />;
  if (category === 'notifications') return <NotificationsPanel api={context.api} openCategory={context.openCategory} />;
  if (category === 'developer') return <DeveloperPanel {...context} />;
  if (category === 'credits') return <CreditsPanel />;
  if (category === 'about') return <AboutPanel active={context.active} />;
  if (category === 'display') return <DisplayPanel {...context} />;
  if (category === 'composer') return <ComposerStudioPanel {...context} />;
  if (category === 'skin') return <SkinPanel {...context} />;
  if (category === 'bots') return <BotsPanel {...context} />;
  if (category === 'work') return <WorkPanel {...context} />;
  if (category === 'worktrees') return <WorktreesPanel active={context.active} />;
  return <GeneralPanel {...context} />;
}

const workspaceShortcutRows = (
  group: WorkspaceShortcutGroup
): ReadonlyArray<readonly [ReadonlyArray<string>, string]> =>
  WORKSPACE_SHORTCUT_SPECS.filter((spec) => spec.group === group).map((spec) => [spec.keys, spec.label]);

// Read-only reference derived from the live workbench keymap plus surface-owned keys.
export const SHORTCUT_GROUPS: ReadonlyArray<
  readonly [string, ReadonlyArray<readonly [ReadonlyArray<string>, string]>]
> = [
  [
    'Tasks and tabs',
    [...workspaceShortcutRows('Tasks and tabs'), [['Ctrl+Shift+PageUp', 'Ctrl+Shift+PageDown'], 'Move tab']],
  ],
  ['Find and move', [...workspaceShortcutRows('Find and move'), [['Alt+↑', 'Alt+↓'], 'Move focused item in its list']]],
  [
    'Layout',
    [
      [PANE_SPLIT_SHORTCUT.keys, PANE_SPLIT_SHORTCUT.label],
      ...workspaceShortcutRows('Layout'),
      [['Esc'], 'Close menus and popovers'],
    ],
  ],
  [
    'Composer',
    [
      [['Enter'], 'Send message'],
      [['Shift+Enter', 'Ctrl+Enter', 'Alt+Enter'], 'Insert new line'],
      [['Ctrl+U'], 'Delete to line start'],
      [['↑', '↓'], 'Prompt history (empty draft)'],
      [['/'], 'Command palette'],
      [['@'], 'File and context mentions'],
    ],
  ],
  [
    'Conversation',
    [
      [['PageUp', 'PageDown'], 'Scroll conversation'],
      [['Home', 'End'], 'First / latest message'],
      ...workspaceShortcutRows('Conversation'),
    ],
  ],
  [
    'Editor',
    [
      [['Alt+Z'], 'Toggle word wrap'],
      [['F2'], 'Rename symbol'],
      [['Ctrl+.'], 'Quick Fix'],
      [['Shift+Alt+F'], 'Format document'],
      [['F12', 'Shift+F12'], 'Go to definition / references'],
    ],
  ],
];

function ShortcutsPanel() {
  // Single-tab mode closes no tab by key and draws no strip to move one in.
  const unbound = useSessionTabMode() === 'single' ? ['Close tab', 'Move tab'] : [];
  return (
    <>
      {SHORTCUT_GROUPS.map(([title, shortcuts]) => (
        <Group key={title} title={t(title)}>
          <div className="settings-shortcut-list">
            {shortcuts
              .filter(([, action]) => !unbound.includes(action))
              .map(([keys, action]) => (
                <div className="settings-shortcut-row" key={action}>
                  <span>{t(action)}</span>
                  <span className="settings-shortcut-keys">
                    {keys.map((key, index) => (
                      <Fragment key={key}>
                        {index > 0 && <span className="settings-shortcut-or">{t('or')}</span>}
                        <kbd>{key}</kbd>
                      </Fragment>
                    ))}
                  </span>
                </div>
              ))}
          </div>
        </Group>
      ))}
    </>
  );
}

function updaterInstallLabel(state: PanelContext['updaterState']): string {
  switch (state.status) {
    case 'ready':
      return t('Update to v{{version}}', { version: state.version });
    case 'installing':
      return t('Installing v{{version}}…', { version: state.version });
    case 'downloading':
      return t('Downloading v{{version}}…', { version: state.version });
    case 'checking':
      return t('Checking for update…');
    case 'up-to-date':
      return t('Up to date');
    case 'error':
      return t('Update unavailable');
    default:
      return t('Check for update');
  }
}

function UpdatePanel({
  api,
  data,
  pending,
  save,
  updaterState,
  checkDesktopUpdate,
  installDesktopUpdate,
}: PanelContext) {
  const update = record(data.update);
  const version = 'version' in updaterState ? updaterState.version : String(update.latestVersion || '');
  const busy =
    Boolean(pending) ||
    updaterState.status === 'checking' ||
    updaterState.status === 'downloading' ||
    updaterState.status === 'installing';
  const installLabel = updaterInstallLabel(updaterState);
  const held = updaterState.status === 'ready' && updaterState.busyTasks !== undefined;
  const current = String(update.currentVersion || '');
  let versionMeta: string | undefined;
  if (updaterState.status === 'checking') versionMeta = t('Checking for update…');
  else if (updaterState.status === 'error' || updaterState.status === 'disabled') versionMeta = t('Update unavailable');
  else if (updaterState.status === 'up-to-date') versionMeta = t('Up to date');
  else if (version && version !== current) versionMeta = t('Version {{version}} is available', { version });
  else if (version) versionMeta = t('Up to date');
  // Over remote access the updater is the host computer's, not this device's.
  // A host without the updater methods reports 'disabled': keep the old wording.
  const onHost = isRemoteHostRenderer() && updaterState.status !== 'disabled';
  return (
    <Group title={onHost ? t('Update (host computer)') : t('Update')}>
      <ResourceRow
        title={t('Mixdog {{version}}', { version: current || t('unknown') })}
        meta={versionMeta}
        actions={
          <Button
            disabled={busy || updaterState.status === 'disabled' || !api.checkForDesktopUpdate}
            onClick={() => void checkDesktopUpdate()}
          >
            {onHost ? t('Check on host computer') : t('Check now')}
          </Button>
        }
      />
      {typeof update.autoUpdate === 'boolean' ? (
        <ToggleRow
          title={t('Auto-update')}
          description={t('Auto-downloads updates; you choose when to install.')}
          showDescription
          checked={update.autoUpdate}
          disabled={Boolean(pending) || updaterState.status === 'disabled'}
          onChange={(enabled) => save('setAutoUpdate', [enabled])}
        />
      ) : (
        <ResourceRow title={t('Auto-update')} meta={t('Unavailable')} />
      )}
      {(updaterState.status === 'ready' ||
        updaterState.status === 'downloading' ||
        updaterState.status === 'installing') && (
        <ResourceRow
          title={onHost ? t('Install update on host computer') : t('Install update')}
          meta={updaterState.status === 'ready' && held ? updaterBusyNotice(updaterState.busyTasks ?? null) : undefined}
          actions={
            <Button disabled={busy || updaterState.status !== 'ready'} onClick={() => void installDesktopUpdate(held)}>
              {held ? t('Install anyway') : installLabel}
            </Button>
          }
        />
      )}
    </Group>
  );
}

// Typed/shown for a provider that never auto-clears; the runtime stores 0.
const AUTO_CLEAR_UNLIMITED_INPUT = 'unlimited';

function autoClearSource(autoClear: ReturnType<typeof record>): string {
  if (autoClear.providerCustom) return t('{{value0}} override', { value0: String(autoClear.provider) });
  if (autoClear.custom) return t('global duration');
  return t('{{value0}} default', { value0: String(autoClear.provider || 'default') });
}

function CacheWarmingGroup({ enabled, busy, save }: { enabled: boolean; busy: boolean; save: PanelContext['save'] }) {
  return (
    <Group
      title={t('Anthropic cache warming')}
      description={t('Keeps Claude’s prompt cache warm when worthwhile; adds minor usage.')}
    >
      <ToggleRow
        title={t('Keep the Anthropic prompt cache warm')}
        showDescription
        description={t('Learns each chat’s pace and warms only when it pays off.')}
        checked={enabled}
        disabled={busy}
        onChange={(on) => save('setCacheWarmingEnabled', [on])}
      />
    </Group>
  );
}

// Context management: ONE page owns how a session's context
// evolves — auto-compact, idle auto-clear, and the memory that carries over.
function ContextPanel({ data, pending, run, save }: PanelContext) {
  const autoClear = record(data.autoClear);
  const compaction = record(data.compaction);
  const sessionTitles = record(data.sessionTitles);
  const cacheWarming = record(data.cacheWarming);
  const providerDefaults = rows(autoClear.providerDefaults);
  // A custom provider's idle window is named by what the user registered.
  const providerNames = customProviderDisplayNames(data.providerSetup);
  const busy = Boolean(pending);
  return (
    <>
      <Group title={t('Session names')}>
        <ToggleRow
          title={t('Let AI rename sessions')}
          checked={sessionTitles.aiSessionTitles !== false}
          disabled={busy}
          onChange={(enabled) => save('setAiSessionTitles', [enabled])}
        />
      </Group>
      <Group title={t('Compaction')}>
        <ToggleRow
          title={t('Auto-compact')}
          checked={compaction.auto !== false}
          disabled={busy}
          onChange={(enabled) => save('setCompactionSettings', [{ auto: enabled }])}
        />
        <ToggleRow
          title={t('Background compaction')}
          showDescription
          description={t('Writes a summary ahead as the context nears its limit and uses it when compacting.')}
          checked={compaction.precompute !== false}
          disabled={busy || compaction.auto === false}
          optimistic={false}
          // On unsets the key: unset keeps delegated agents off (`precompute_switches`).
          onChange={(enabled) => void run('setCompactionSettings', [{ precompute: enabled ? null : false }])}
        />
        <ToggleRow
          title={t('Auto-compact on model change')}
          showDescription
          description={t('Compacts before switching models if usage remains.')}
          checked={compaction.onModelChange !== false}
          disabled={busy}
          optimistic={false}
          onChange={(enabled) => void run('setCompactionSettings', [{ onModelChange: enabled }])}
        />
        <SelectRow
          title={t('Compaction summary model')}
          description={t(
            'Smart uses the conversation model for the short summary when it can, and the Maintainer or a lighter model for older messages.'
          )}
          value={String(compaction.summaryMode || 'smart')}
          disabled={busy}
          options={[
            { value: 'smart', label: t('Smart') },
            { value: 'maintainer', label: t('Maintainer') },
            { value: 'self', label: t('Conversation model') },
          ]}
          onChange={(summaryMode) => void run('setCompactionSettings', [{ summaryMode }])}
        />
      </Group>
      <CacheWarmingGroup enabled={cacheWarming.enabled === true} busy={busy} save={save} />
      <Group
        title={t('Idle session cleanup')}
        description={t('Auto-clears idle sessions; set per-provider times below.')}
      >
        <ToggleRow
          title={t('Auto-clear')}
          description={
            autoClear.unlimited === true
              ? t(
                  'Never clear idle sessions ({{value0}}). A provider idle window below overrides the global duration.',
                  {
                    value0: autoClearSource(autoClear),
                  }
                )
              : t(
                  'Clear idle sessions after {{value0}} ({{value1}}). A provider idle window below overrides the global duration.',
                  {
                    value0: formatElapsed(autoClear.idleMs) || t('the provider default'),
                    value1: autoClearSource(autoClear),
                  }
                )
          }
          checked={autoClear.enabled !== false}
          disabled={busy}
          onChange={(enabled) => save('setAutoClear', [{ enabled }])}
        />
        {providerDefaults.map((entry) => (
          <AutoSaveRow
            key={String(entry.provider)}
            title={
              entry.provider && entry.provider !== 'default'
                ? resolveProviderDisplayName(String(entry.provider), providerNames)
                : t('Default')
            }
            name="duration"
            // 'unlimited' is the typed token the runtime parses (never auto-clear).
            value={entry.unlimited === true ? AUTO_CLEAR_UNLIMITED_INPUT : durationTextInput(entry.idleMs)}
            placeholder={
              entry.builtInUnlimited === true ? AUTO_CLEAR_UNLIMITED_INPUT : durationTextInput(entry.builtInMs)
            }
            required
            disabled={busy}
            onSave={(duration) =>
              void run('setAutoClear', [{ provider: entry.provider, duration }], `autoclear-${entry.provider}`)
            }
            actions={
              <>
                {entry.unlimited !== true && (
                  <Button
                    disabled={busy}
                    onClick={() =>
                      void run(
                        'setAutoClear',
                        [{ provider: entry.provider, unlimited: true }],
                        `autoclear-unlimited-${entry.provider}`
                      )
                    }
                  >
                    {t('Unlimited')}
                  </Button>
                )}
                {Boolean(entry.custom) && (
                  <Button
                    disabled={busy}
                    onClick={() =>
                      void run(
                        'setAutoClear',
                        [{ provider: entry.provider, resetProvider: true }],
                        `autoclear-reset-${entry.provider}`
                      )
                    }
                  >
                    {t('Reset')}
                  </Button>
                )}
              </>
            }
          />
        ))}
      </Group>
    </>
  );
}

// Desktop-local power setting (main-process powerSaveBlocker): rides the
// readSettings/updateSetting lane, not an engine capability, so it loads its
// own state. Hidden when the hosting shell exposes no settings surface.
function DesktopPowerGroup() {
  const api = desktopBridge<Partial<DesktopApi>>();
  // Hidden only while unknown; a late or failed first read is corrected by the next settings announcement.
  const settings = useDesktopStatus(api, 'settings');
  if (!settings || !api?.updateSetting) return null;
  const keepAwake = settings.keepAwake !== false;
  const runInBackground = settings.runInBackground !== false;
  // The choice shows while the write is in flight.
  const update = (key: 'keepAwake' | 'runInBackground', enabled: boolean) => {
    void writeDesktopStatus(api, 'settings', () => api.updateSetting?.(key, enabled), { [key]: enabled }).catch(
      () => {}
    );
  };
  return (
    <Group title={t('Power')}>
      <ToggleRow
        title={t('Keep system awake while working')}
        checked={keepAwake}
        onChange={(enabled) => update('keepAwake', enabled)}
      />
      <SelectRow
        title={t('When closing the window')}
        value={runInBackground ? 'tray' : 'quit'}
        options={[
          { value: 'tray', label: t('Keep running in background') },
          { value: 'quit', label: t('Quit completely') },
        ]}
        onChange={(value) => update('runInBackground', value === 'tray')}
      />
    </Group>
  );
}

/** Records a transcript's reading place jumping with no reader input to the desktop diagnostics log. */
function ScrollJumpLogRow() {
  const on = useScrollJumpLogEnabled();
  return (
    <ResourceRow
      title={t('Log transcript scroll jumps')}
      actions={
        <Switch
          label={t('Log transcript scroll jumps')}
          checked={on}
          optimistic={false}
          onChange={setScrollJumpLogEnabled}
        />
      }
    />
  );
}

function DiagnosticsRow({ openCategory, openView, openUpdate }: PanelContext) {
  const [open, setOpen] = useState(false);
  const leadTo = (section: DoctorPage) => {
    setOpen(false);
    if (isAppView(section)) openView?.(section);
    else openCategory?.(categoryForSettingsItem(section));
  };
  return (
    <>
      <ResourceRow
        title={t('Runtime, providers and installation')}
        actions={<Button onClick={() => setOpen(true)}>{t('Run diagnostics')}</Button>}
      />
      {open && (
        <DoctorDialog
          api={window.mixdogDesktop}
          sessionId=""
          inSettings
          onOpenSettings={leadTo}
          onOpenUpdate={openUpdate}
          onClose={() => setOpen(false)}
        />
      )}
    </>
  );
}

function SystemPanel(context: PanelContext) {
  return (
    <>
      <PhoneUpdatePanel />
      {/* The updater is this PC's: a server window has no update entry. */}
      {!isSshConnectionWindow() && <UpdatePanel {...context} />}
      <DesktopPowerGroup />
      <NetworkProxyGroup active={context.active} />
      <Group title={t('Diagnostics')}>
        <DiagnosticsRow {...context} />
        <ScrollJumpLogRow />
      </Group>
    </>
  );
}
