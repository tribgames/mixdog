import { type ComponentProps, useEffect, useRef, type RefObject } from 'react';
import { createPortal } from 'react-dom';
import type { DesktopModelSelection } from '../shared/contract';
import type { CommandSurface as CommandSurfaceName } from './slash-commands';
import { ErrorNotice } from './ErrorNotice';
import { t } from './i18n';
import { trappedTabIndex } from './list-navigation';
import { scrimDismiss } from './scrim-dismiss';
import { acquireModalLayer } from './modal-layer';
import { useErrorToast } from './notifications';
import { PaneSurfaceGate } from './PaneSurfaceGate';
import type { SurfaceApi } from './command-surface-cache';
import { useConversationCover } from './conversation-cover';
import { useCommandSurfaceLifecycle } from './command-surface-lifecycle';
import { SurfaceBody } from './command-surface-body';
import { DoctorDialog } from './command-surface-doctor';
import { commandSurfaceDisplaySnapshot, type FramedSurface } from './command-surface-state';
import { ContextReading } from './ContextBody';
import { UsageModeTabs } from './UsageSurface';
import { usageRequestsSupported, useUsageSurfaceMode } from './usage-surface-mode';
import { DialogCloseGlyphs } from './ui/primitives';
import './settings/settings.css';

function commandSurfaceTitle(surface: FramedSurface): string {
  switch (surface) {
    case 'context':
      return t('Context');
    case 'inherit':
      return t('Fork session');
    case 'stats':
      return t('Usage');
  }
}

/** While open the surface isolates the app shell, takes focus, traps Tab and
 *  closes on Escape; focus returns to what held it. */
function useModalSurfaceFocus(
  open: boolean,
  dialog: RefObject<HTMLElement | null>,
  surfaceLayer: RefObject<HTMLDivElement | null>,
  onCloseRef: { current: () => void }
) {
  useEffect(() => {
    if (!open) return undefined;
    const prior = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const shell = document.querySelector<HTMLElement>('.app-shell');
    const isolatedElements = Array.from(shell?.children || []).filter(
      (element): element is HTMLElement => element instanceof HTMLElement && !element.matches('.mx-toast-region')
    );
    const layer = acquireModalLayer(isolatedElements);
    layer.attachSurface(surfaceLayer.current);
    dialog.current?.focus();
    const keydown = (event: KeyboardEvent) => {
      if (!layer.isTop()) return;
      if (event.key === 'Escape') {
        // OpenSelect menus are portaled to document.body and own the first Escape.
        if (document.querySelector('.mx-menu[role="listbox"]')) return;
        event.preventDefault();
        onCloseRef.current();
        return;
      }
      if (event.key !== 'Tab') return;
      const openMenu = document.querySelector<HTMLElement>('.mx-menu[role="listbox"]');
      if (openMenu?.contains(document.activeElement)) return;
      const focusable = Array.from(
        dialog.current?.querySelectorAll<HTMLElement>(
          'button:not([disabled]), input:not([disabled]):not([type="hidden"]), textarea:not([disabled]), ' +
            'select:not([disabled]), [tabindex]:not([tabindex="-1"])'
        ) || []
      ).filter((element) => element.getClientRects().length > 0);
      if (!focusable.length) {
        event.preventDefault();
        dialog.current?.focus();
        return;
      }
      const current = focusable.indexOf(document.activeElement as HTMLElement);
      const next = trappedTabIndex(current, focusable.length, event.shiftKey);
      event.preventDefault();
      focusable[next]?.focus();
    };
    document.addEventListener('keydown', keydown, true);
    return () => {
      document.removeEventListener('keydown', keydown, true);
      layer.release();
      prior?.focus();
    };
  }, [open, dialog, surfaceLayer, onCloseRef]);
}

export function CommandSurface({
  surface,
  onOpenSettings,
  onOpenUpdate,
  ...props
}: Omit<ComponentProps<typeof SurfaceFrame>, 'surface'> & {
  surface: CommandSurfaceName;
  /** /doctor only: open the page of a problem. */
  onOpenSettings?: ComponentProps<typeof DoctorDialog>['onOpenSettings'];
  onOpenUpdate?: ComponentProps<typeof DoctorDialog>['onOpenUpdate'];
}) {
  if (surface !== 'doctor') return <SurfaceFrame surface={surface} {...props} />;
  const { api = window.mixdogDesktop, sessionId = '', onClose } = props;
  return <DoctorDialog {...{ api, sessionId, onOpenSettings, onOpenUpdate, onClose }} />;
}

function SurfaceFrame({
  surface,
  open = true,
  api = window.mixdogDesktop,
  snapshot,
  sessionId: explicitSessionId = '',
  onInherit,
  onClose,
}: {
  surface: FramedSurface;
  open?: boolean;
  api?: SurfaceApi;
  snapshot?: unknown;
  sessionId?: string;
  /** /inherit only: hand the source session to the host and open the heir. */
  onInherit?: (sourceSessionId: string, route: DesktopModelSelection, options?: { compact: boolean }) => Promise<void>;
  onClose(): void;
}) {
  const dialog = useRef<HTMLElement>(null);
  const surfaceLayer = useRef<HTMLDivElement>(null);
  const onCloseRef = useRef(onClose);
  onCloseRef.current = onClose;

  // The usage dialog's two questions are its tabs; the dialog keeps its name.
  const requestsSupported = usageRequestsSupported(api);
  const [usageMode, setUsageMode] = useUsageSurfaceMode(surface === 'stats' && open, requestsSupported);
  const { data, loading, refreshing, error, sessionId, requestCapability } = useCommandSurfaceLifecycle({
    surface,
    open,
    api,
    snapshot,
    sessionId: explicitSessionId,
    // Subscription usage reads its own history; token statistics wait for
    // their tab instead of queueing ahead of it on the ledger worker.
    deferLoad: surface === 'stats' && usageMode === 'quota',
  });

  useErrorToast(open && surface !== 'stats' ? error : '', `command:${surface}`);

  useModalSurfaceFocus(open, dialog, surfaceLayer, onCloseRef);
  useConversationCover(open, dialog, surfaceLayer);

  const title = commandSurfaceTitle(surface);
  if (surface === 'stats' && !open) return null;

  const showStatsErrorOnly = surface === 'stats' && Boolean(error) && !data.getUsageStats;

  return createPortal(
    <div
      ref={surfaceLayer}
      className="mixdog-settings-layer stable-surface-preserved"
      data-surface-active={open ? 'true' : 'false'}
      inert={open ? undefined : true}
      aria-hidden={open ? undefined : true}
      {...scrimDismiss(onClose)}
    >
      <section
        ref={dialog}
        className="mixdog-settings command-surface"
        data-surface={surface}
        role="dialog"
        aria-modal={open ? 'true' : 'false'}
        aria-labelledby="command-surface-title"
        tabIndex={-1}
        aria-busy={loading || refreshing}
      >
        <div className="mixdog-settings__panel">
          <header className="mixdog-settings__header">
            <h1 id="command-surface-title" className={surface === 'stats' ? 'sr-only' : undefined}>
              {title}
            </h1>
            {surface === 'stats' && (
              <UsageModeTabs mode={usageMode} onChange={setUsageMode} requests={requestsSupported} />
            )}
            <div className="command-surface-header-actions">
              {surface === 'context' && (
                <ContextReading status={data.contextStatus} snapshot={commandSurfaceDisplaySnapshot(data, snapshot)} />
              )}
              {surface === 'stats' && refreshing && !loading && (
                <span className="stats-refresh-status" role="status">
                  {t('Refreshing…')}
                </span>
              )}
              <button
                type="button"
                className="mixdog-settings__close"
                onClick={onClose}
                aria-label={t('Close {{title}}', { title })}
              >
                <DialogCloseGlyphs />
              </button>
            </div>
          </header>
          <div className="mixdog-settings__body">
            <PaneSurfaceGate ready label={t('Loading {{title}}…', { title })}>
              <div className="command-surface-content">
                {surface === 'stats' && error && (
                  <ErrorNotice
                    error={error}
                    failed={t("Couldn't load usage.")}
                    className="stats-error"
                    alone={showStatsErrorOnly}
                  />
                )}
                {!showStatsErrorOnly && (
                  <SurfaceBody
                    surface={surface}
                    data={data}
                    snapshot={snapshot}
                    sessionId={sessionId}
                    onInherit={onInherit}
                    onClose={onClose}
                    loading={loading}
                    request={requestCapability}
                    api={api}
                    usageMode={usageMode}
                  />
                )}
              </div>
            </PaneSurfaceGate>
          </div>
        </div>
      </section>
    </div>,
    document.body
  );
}
