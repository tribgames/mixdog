import { lazy, Suspense, useCallback, useEffect, type ComponentProps } from 'react';
import { OPEN_DOCTOR_EVENT } from '../command-surface-doctor-event';
import { OPEN_TASK_SESSION_EVENT } from '../agent-task-events';
import { NEW_TASK_IN_WORKTREE_EVENT } from '../worktree-session-events';
import { sendTextToComposer } from '../composer-text-inbox';
import type { SettingsCategory } from '../settings/settings-items';
import type { SettingsSection as SlashSettingsSection } from '../slash-commands';
import type { DesktopModelSelection, DesktopSessionSummary } from '../../shared/contract';
import { SessionSearchHost } from '../SessionSearchDialog';
import { SharedStatsHost } from '../stats/SharedStatsHost';
import { EMPTY_SNAPSHOT, type Snapshot } from '../desktop-types';
import type { WorkspaceSelection } from '../navigation';
import { navigationKey } from '../text-format';
import type { PaneLeaf } from '../pane-layout';
import { TooltipLayer } from '../TooltipLayer';
import { BrowserApprovalHost } from '../BrowserApprovalHost';
import { RemoteScreenHost } from '../RemoteScreenHost';
import {
  UnsavedChangesDialog,
  WorkbenchQuickAccess,
  type WorkbenchQuickAccessMode,
} from '../workbench-overlays-loader';
import { DesktopToastRegion, DesktopUpdateDialog } from '../notifications';
import { DesktopLoadingSurface } from '../RendererRecovery';
import { OnboardingWizard, SettingsView } from '../app-shell-components';
import { loadCommandSurfaceModule } from '../command-surface-loader';
import { t } from '../i18n';
import type { useAppShellPanels } from '../use-app-shell-panels';
import type { useDesktopUpdater } from '../use-desktop-updater';
import type { WorkbenchCommand } from '../WorkbenchOverlays';
import { BRIDGE_UNAVAILABLE_ERROR } from './use-app-invocation';

const CommandSurface = lazy(() => loadCommandSurfaceModule().then((module) => ({ default: module.CommandSurface })));

export interface AppShellOverlaysProps {
  quickAccessMode: WorkbenchQuickAccessMode | null;
  quickAccessProjectPath: string;
  quickAccessRecentFiles: string[];
  workbenchCommands: WorkbenchCommand[];
  openFileTab: (project: string, rel: string, line?: number) => void;
  setQuickAccessMode: (mode: WorkbenchQuickAccessMode | null) => void;

  sessions: readonly DesktopSessionSummary[];
  openSearchSession: (sessionId: string) => void;

  tabSwitcher: { keys: string[]; index: number } | null;
  focusedLeafForShortcuts: PaneLeaf | null | undefined;
  stripTitleFor: (key: string, selection: WorkspaceSelection) => string;

  pendingUnsavedClose: { files: readonly { title: string }[] } | null;
  unsavedCloseBusy: boolean;
  unsavedCloseError: string;
  saveAndClosePendingTab: () => Promise<void> | void;
  discardAndClosePendingTab: () => void;
  cancelPendingTabClose: () => void;

  settingsOpen: boolean;
  settingsOpening: { section: ComponentProps<typeof SettingsView>['initialSection'] };
  setSettingsOpen: (open: boolean) => void;
  /** Routes a /doctor fix to its settings page, like the typed slash command. */
  openSettings?: (section?: SlashSettingsSection | SettingsCategory | null) => void;

  commandSurface: string | null;
  commandSurfaceSessionId: string;
  commandSurfaceLane: Snapshot | null | undefined;
  setCommandSurface: ReturnType<typeof useAppShellPanels>['setCommandSurface'];
  setCommandSurfaceSessionId: (id: string) => void;
  replaceWithInheritedSession: (
    sessionId: string,
    route: DesktopModelSelection,
    options?: { compact: boolean }
  ) => Promise<void>;

  onboardingOpen: boolean;
  setOnboardingOpen: (open: boolean) => void;

  updateDialogOpen: boolean;
  updaterState: ReturnType<typeof useDesktopUpdater>['state'];
  closeDesktopUpdate: () => void;
  installDesktopUpdate: (confirmed?: boolean) => void;

  error: string;
  connected: boolean;
  setError: (err: string) => void;
  snapshot: Snapshot;
}

export function AppShellOverlays({
  quickAccessMode,
  quickAccessProjectPath,
  quickAccessRecentFiles,
  workbenchCommands,
  openFileTab,
  setQuickAccessMode,
  sessions,
  openSearchSession,
  tabSwitcher,
  focusedLeafForShortcuts,
  stripTitleFor,
  pendingUnsavedClose,
  unsavedCloseBusy,
  unsavedCloseError,
  saveAndClosePendingTab,
  discardAndClosePendingTab,
  cancelPendingTabClose,
  settingsOpen,
  settingsOpening,
  setSettingsOpen,
  openSettings,
  commandSurface,
  commandSurfaceSessionId,
  commandSurfaceLane,
  setCommandSurface,
  setCommandSurfaceSessionId,
  replaceWithInheritedSession,
  onboardingOpen,
  setOnboardingOpen,
  updateDialogOpen,
  updaterState,
  closeDesktopUpdate,
  installDesktopUpdate,
  error,
  connected,
  setError,
  snapshot,
}: AppShellOverlaysProps) {
  // Settings → System → Doctor opens the same /doctor dialog instead of
  // running the checks where their result has nowhere to show.
  useEffect(() => {
    const openDoctor = () => {
      setSettingsOpen(false);
      setCommandSurfaceSessionId('');
      setCommandSurface('doctor');
    };
    window.addEventListener(OPEN_DOCTOR_EVENT, openDoctor);
    return () => window.removeEventListener(OPEN_DOCTOR_EVENT, openDoctor);
  }, [setCommandSurface, setCommandSurfaceSessionId, setSettingsOpen]);

  // Settings → Worktrees opens a session or a New Task: the dialog closes so it shows.
  useEffect(() => {
    const close = () => setSettingsOpen(false);
    window.addEventListener(OPEN_TASK_SESSION_EVENT, close);
    window.addEventListener(NEW_TASK_IN_WORKTREE_EVENT, close);
    return () => {
      window.removeEventListener(OPEN_TASK_SESSION_EVENT, close);
      window.removeEventListener(NEW_TASK_IN_WORKTREE_EVENT, close);
    };
  }, [setSettingsOpen]);

  const closeSettings = useCallback(() => setSettingsOpen(false), [setSettingsOpen]);
  const composeFromSettings = useCallback(
    (text: string) => {
      setSettingsOpen(false);
      // Exactly one composer takes it, brought to the front if it is parked.
      sendTextToComposer(text);
    },
    [setSettingsOpen]
  );
  const closeCommandSurface = () => {
    setCommandSurface(null);
    setCommandSurfaceSessionId('');
  };
  return (
    <>
      {quickAccessMode && (
        <WorkbenchQuickAccess
          key={quickAccessMode}
          mode={quickAccessMode}
          projectPath={quickAccessProjectPath}
          recentFiles={quickAccessRecentFiles}
          commands={workbenchCommands}
          onOpenFile={(rel, line) => {
            if (quickAccessProjectPath) openFileTab(quickAccessProjectPath, rel, line);
          }}
          onClose={() => setQuickAccessMode(null)}
        />
      )}
      <SessionSearchHost sessions={sessions} onOpenSession={openSearchSession} />
      <SharedStatsHost openSettings={openSettings} />
      {tabSwitcher && (
        <div className="workspace-tab-switcher" role="listbox" aria-label={t('Open tabs, most recent first')}>
          {tabSwitcher.keys.map((key, index) => {
            const selection = focusedLeafForShortcuts?.tabs.find((entry) => navigationKey(entry) === key);
            if (!selection) return null;
            return (
              <div
                key={key}
                role="option"
                tabIndex={-1}
                aria-selected={index === tabSwitcher.index}
                className={index === tabSwitcher.index ? 'active' : ''}
              >
                {stripTitleFor(key, selection)}
              </div>
            );
          })}
        </div>
      )}
      {pendingUnsavedClose && (
        <UnsavedChangesDialog
          title={pendingUnsavedClose.files.map((file) => file.title.replace(/^●\s*/, '')).join(', ')}
          busy={unsavedCloseBusy}
          error={unsavedCloseError}
          onSave={() => {
            void saveAndClosePendingTab();
          }}
          onDiscard={discardAndClosePendingTab}
          onCancel={cancelPendingTabClose}
        />
      )}
      <Suspense
        fallback={
          !settingsOpen && (commandSurface || onboardingOpen) ? (
            <DesktopLoadingSurface
              label={t('Loading view…')}
              overlay
              // A view that is slow to arrive (a stalled chunk on a phone) must
              // not leave the screen covered with nothing to tap.
              onCancel={commandSurface && !onboardingOpen ? closeCommandSurface : undefined}
            />
          ) : null
        }
      >
        {settingsOpen && (
          <SettingsView
            open={settingsOpen}
            initialSection={settingsOpening.section}
            opening={settingsOpening}
            onCompose={composeFromSettings}
            onClose={closeSettings}
          />
        )}
        {(['context', 'doctor', 'inherit', 'stats'] as const).map((surface) => {
          if (commandSurface !== surface) return null;

          const isSessionScoped = surface === 'context' || surface === 'inherit';
          // A conversation's /doctor is about that conversation; Settings → Doctor names none.
          const namesSession = isSessionScoped || surface === 'doctor';
          const key = namesSession ? `${surface}:${commandSurfaceSessionId}` : surface;
          const sessionId = namesSession ? commandSurfaceSessionId : '';
          const surfaceSnapshot = isSessionScoped ? (commandSurfaceLane ?? EMPTY_SNAPSHOT) : snapshot;

          return (
            <CommandSurface
              key={key}
              surface={surface}
              open
              sessionId={sessionId}
              snapshot={surfaceSnapshot}
              onInherit={surface === 'inherit' ? replaceWithInheritedSession : undefined}
              onOpenSettings={surface === 'doctor' ? openSettings : undefined}
              onClose={closeCommandSurface}
            />
          );
        })}
        {onboardingOpen && <OnboardingWizard api={window.mixdogDesktop} onDone={() => setOnboardingOpen(false)} />}
      </Suspense>
      {updateDialogOpen && updaterState.status === 'ready' && (
        <DesktopUpdateDialog
          version={updaterState.version}
          busyTasks={updaterState.busyTasks}
          onCancel={closeDesktopUpdate}
          onConfirm={installDesktopUpdate}
        />
      )}
      <DesktopToastRegion
        bridgeError={error || (!connected ? BRIDGE_UNAVAILABLE_ERROR : '')}
        toasts={Array.isArray(snapshot.toasts) ? snapshot.toasts : []}
        onDismissBridgeError={() => setError('')}
      />
      <BrowserApprovalHost />
      <RemoteScreenHost />
      <TooltipLayer />
    </>
  );
}
