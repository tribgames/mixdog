import {
  ArrowLeft,
  Bell,
  Blocks,
  Bot,
  Brain,
  Cable,
  Code,
  FileText,
  FolderGit2,
  GitBranch,
  Hammer,
  Heart,
  Keyboard,
  KeyRound,
  Layers,
  ListChecks,
  Paintbrush,
  Palette,
  PenLine,
  Plug,
  ScrollText,
  type Settings,
  SlidersHorizontal,
  Smartphone,
  Sparkles,
  TextCursorInput,
  Users,
  Wrench,
  X,
} from 'lucide-react';
import { Fragment, memo, useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';

import type { DesktopApi } from '../../shared/contract';
import { isRemoteHostRenderer } from '../remote-ui-projection';
import { isSshConnectionWindow } from '../desktop-connection';
import { useConversationCover } from '../conversation-cover';
import { useRemoteHostOpenAccess } from '../remote-host-access';
import { t } from '../i18n';
import { isImeKey } from '../question-card-keys';
import { scrimDismiss } from '../scrim-dismiss';
import { useMobileRemoteSurface, usePhoneSurfaceMarked } from '../mobile-surface';
import { useMobileBack } from '../mobile-back';
import { acquireTitleBarDim, refreshTitleBarDim } from '../titlebar-dim';
import { CapabilitySettings, getCachedCapabilitySettings, preloadCapabilitySettings } from './CapabilitySettings';
import { prefetchHarnessTools } from './harness-state';
import { preloadConnectionInfo } from './connection-info';
import { preloadDesktopStatus } from './desktop-status-cache';
import { preloadNetworkProxy } from './network-proxy-settings';
import { preloadProviderPanel } from './provider-panel';
import { FOCUSABLE_SELECTOR, openModal, portaledMenuOpen, trapTab } from './dialog-modality';
import { preloadGitPanelInfo } from './git-panel-info';
import { ServerSettingsScope } from './server-settings-scope';
import { onOpenNetworkProxyRequest } from './network-proxy-settings';
import { RemotePcLabel } from '../RemotePcSwitcher';
import {
  DEVICE_SETTINGS_CATEGORIES,
  type SETTINGS_ITEMS,
  categoryForSettingsItem,
  settingsCategoriesForSurface,
  settingsCategoryForSurface,
  type SettingsCategory,
  type SettingsCategoryGroup,
} from './settings-items';
import './settings.css';

export type SettingsSection = (typeof SETTINGS_ITEMS)[number]['value'];

type SettingsApi = Partial<DesktopApi>;

export { preloadConnectionInfo };

interface SettingsViewProps {
  api?: SettingsApi;
  /** After the first open, the parent keeps the dialog mounted for reopening. */
  open?: boolean;
  initialSection?: SettingsSection | null;
  onCompose?: (text: string) => void;
  onClose(): void;
}

const CATEGORY_ICONS = {
  general: SlidersHorizontal,
  skin: Paintbrush,
  bots: Bot,
  notifications: Bell,
  context: Brain,
  'harness-system': FileText,
  'harness-model': Layers,
  'harness-tools': Wrench,
  'output-style': PenLine,
  delegation: ScrollText,
  'harness-roles': Users,
  providers: Cable,
  models: ListChecks,
  git: GitBranch,
  connection: Smartphone,
  auth: KeyRound,
  mcp: Plug,
  plugins: Blocks,
  skills: Sparkles,
  system: Wrench,
  developer: Code,
  shortcuts: Keyboard,
  credits: Users,
  about: Heart,
  display: Palette,
  composer: TextCursorInput,
  work: Hammer,
  worktrees: FolderGit2,
} satisfies Record<SettingsCategory, typeof Settings>;

function settingsGroupLabel(group: SettingsCategoryGroup): string {
  switch (group) {
    case 'Basics':
      return t('Basics');
    case 'AI behavior':
      return t('AI behavior');
    case 'Harness configuration':
      return t('Harness configuration');
    case 'Integrations':
      return t('Integrations');
    case 'Support':
      return t('Support');
  }
}

type FrameScheduler = 'requestIdleCallback' | 'cancelIdleCallback' | 'requestAnimationFrame' | 'cancelAnimationFrame';

/** The window's scheduler bound to it, else the global one, else none (a test DOM may lack either). */
function frameScheduler<K extends FrameScheduler>(name: K): (typeof globalThis)[K] | null {
  const own = window[name];
  if (typeof own === 'function') return own.bind(window) as (typeof globalThis)[K];
  const shared = globalThis[name];
  return typeof shared === 'function' ? shared : null;
}

/** Warms the active tab's cache immediately and defers non-active tab IPC
 *  warmups to idle time after first paint so opening Settings stays responsive. */
function useSettingsWarmup(api: NonNullable<SettingsViewProps['api']>, open: boolean, category: SettingsCategory) {
  const warmedRef = useRef<{ api: NonNullable<SettingsViewProps['api']>; keys: Set<string> } | null>(null);
  useEffect(() => {
    if (!open) return undefined;
    if (!warmedRef.current || warmedRef.current.api !== api) {
      warmedRef.current = { api, keys: new Set() };
    }
    const warmed = warmedRef.current.keys;
    const warm = (key: string, run: () => void) => {
      if (warmed.has(key)) return;
      warmed.add(key);
      run();
    };
    const canWarmConnection = !isSshConnectionWindow();
    const warmGit = () => warm('git', () => void preloadGitPanelInfo(api));
    const warmConnection = () => {
      if (canWarmConnection) warm('connection', () => void preloadConnectionInfo(api, undefined, { activate: false }));
    };
    const warmDesktopStatus = () => warm('desktop-status', () => void preloadDesktopStatus(api));
    const warmProviders = () => warm('providers', () => void preloadProviderPanel(api).catch(() => undefined));
    const warmNetworkProxy = () => warm('network-proxy', () => void preloadNetworkProxy());

    if (category === 'git' || category === 'worktrees') warmGit();
    if (category === 'connection') warmConnection();
    if (
      category === 'general' ||
      category === 'notifications' ||
      category === 'bots' ||
      category === 'auth' ||
      category === 'system' ||
      category === 'work'
    ) {
      warmDesktopStatus();
    }
    if (category === 'providers' || category === 'models') warmProviders();
    if (category === 'system') warmNetworkProxy();

    const targetCount = canWarmConnection ? 5 : 4;
    if (warmed.size >= targetCount) return undefined;

    let cancelled = false;
    let idleHandle: number | null = null;
    let idleTimer: ReturnType<typeof setTimeout> | null = null;
    const runDeferred = () => {
      if (cancelled) return;
      warmGit();
      warmConnection();
      warmDesktopStatus();
      warmProviders();
      warmNetworkProxy();
    };
    const scheduleIdle = () => {
      if (cancelled) return;
      const ric = frameScheduler('requestIdleCallback');
      if (ric) {
        idleHandle = ric(runDeferred, { timeout: 500 });
      } else {
        idleTimer = setTimeout(runDeferred, 0);
      }
    };
    const raf = frameScheduler('requestAnimationFrame');
    const cancelRaf = frameScheduler('cancelAnimationFrame');
    let frame: number | null = null;
    let frameTimer: ReturnType<typeof setTimeout> | null = null;
    if (raf) {
      frame = raf(scheduleIdle);
    } else {
      frameTimer = setTimeout(scheduleIdle, 0);
    }
    return () => {
      cancelled = true;
      if (frame !== null && cancelRaf) cancelRaf(frame);
      if (frameTimer !== null) clearTimeout(frameTimer);
      if (idleHandle !== null) {
        frameScheduler('cancelIdleCallback')?.(idleHandle);
      }
      if (idleTimer !== null) clearTimeout(idleTimer);
    };
  }, [open, api, category]);
}

/** Perf diagnostics: request→first-paint for the settings dialog (the opener stamps __mixdogSettingsOpenAt; main
 *  drops lines unless MIXDOG_DESKTOP_PERF=1). */
function useSettingsOpenPaintLog(open: boolean) {
  useEffect(() => {
    if (!open) return;
    const stamped = (window as unknown as Record<string, unknown>).__mixdogSettingsOpenAt;
    if (typeof stamped !== 'number') return;
    delete (window as unknown as Record<string, unknown>).__mixdogSettingsOpenAt;
    window.requestAnimationFrame(() =>
      window.requestAnimationFrame(() => {
        window.mixdogDesktop?.perfLog?.(`settings-open paint=${(performance.now() - stamped).toFixed(0)}ms`);
      })
    );
  }, [open]);
}

export const SettingsView = memo(function SettingsView({
  api = window.mixdogDesktop,
  open = true,
  initialSection = null,
  onCompose,
  onClose,
}: SettingsViewProps) {
  const remoteSettings = isRemoteHostRenderer();
  // A host that announces open access serves the Providers and Developer pages;
  // an older one refuses their calls, so they stay hidden.
  const hostOpenAccess = useRemoteHostOpenAccess();
  // Pairing, notification settings and browser credentials belong to this PC's window.
  const serverWindow = isSshConnectionWindow();
  // The Shortcuts reference is keyboard-only, so the phone drops the tab.
  const phone = useMobileRemoteSurface();
  const hidden = (value: SettingsCategory) =>
    (serverWindow && (value === 'connection' || value === 'auth' || value === 'notifications')) ||
    (phone && (value === 'shortcuts' || value === 'composer')) ||
    // 인증 관리 manages this PC's own browser vault; a remote surface has no
    // access to it, so the page shows only on the PC's own window.
    (remoteSettings && value === 'auth');
  const visibleCategories = settingsCategoriesForSurface(remoteSettings, hostOpenAccess).filter(
    (item) => !hidden(item.value)
  );
  const deviceCategories = DEVICE_SETTINGS_CATEGORIES.filter((item) => !hidden(item.value));
  const surfaceCategory = (next: SettingsCategory): SettingsCategory => {
    const resolved = settingsCategoryForSurface(next, remoteSettings, hostOpenAccess);
    return hidden(resolved) ? 'general' : resolved;
  };
  const startCategory = (): SettingsCategory => (initialSection ? categoryForSettingsItem(initialSection) : 'general');
  const [category, setCategory] = useState<SettingsCategory>(surfaceCategory(startCategory()));
  // A phone shows one screen at a time: the named category list, then the page a row opens. A page opened from the
  // list goes back to it; one opened straight to a section (a link elsewhere) leaves Settings.
  const phoneLayout = usePhoneSurfaceMarked();
  const [listShown, setListShown] = useState(!initialSection);
  const [pageFromList, setPageFromList] = useState(false);
  const listView = phoneLayout && listShown;
  const pageView = phoneLayout && !listShown;
  const dialogRef = useRef<HTMLElement>(null);
  const layerRef = useRef<HTMLDivElement>(null);
  const railRef = useRef<HTMLElement>(null);
  const bodyRef = useRef<HTMLDivElement>(null);
  const closeRef = useRef<HTMLButtonElement>(null);
  const priorFocus = useRef<HTMLElement | null>(null);
  const lastListCategoryRef = useRef<SettingsCategory | null>(null);
  const pendingPhoneFocusRef = useRef<'page' | 'list' | null>(null);
  const openCategory = useCallback(
    (next: SettingsCategory) => {
      const resolved = settingsCategoryForSurface(next, remoteSettings, hostOpenAccess);
      if (phoneLayout) pendingPhoneFocusRef.current = 'page';
      setCategory(
        (serverWindow && (resolved === 'connection' || resolved === 'auth' || resolved === 'notifications')) ||
          (remoteSettings && resolved === 'auth')
          ? 'general'
          : resolved
      );
      setListShown(false);
    },
    [phoneLayout, remoteSettings, hostOpenAccess, serverWindow]
  );
  // A failed provider check links to the System page's Network proxy group.
  useEffect(() => onOpenNetworkProxyRequest(() => openCategory('system')), [openCategory]);
  const deviceCategory = deviceCategories.some((item) => item.value === category);
  useEffect(() => {
    if (!open) return;
    prefetchHarnessTools(api);
    if (getCachedCapabilitySettings(api)) return;
    void preloadCapabilitySettings(api).catch(() => undefined);
  }, [open, api]);

  // Every (re)open starts fresh: explicit section when given, else General;
  // the kept-mounted dialog must not resume the last-visited page.
  // biome-ignore lint/correctness/useExhaustiveDependencies: remoteSettings is the trigger (surfaceCategory depends on it); surfaceCategory is recreated every render.
  useEffect(() => {
    if (!open) {
      lastListCategoryRef.current = null;
      pendingPhoneFocusRef.current = null;
      return;
    }
    setCategory(surfaceCategory(startCategory()));
    setListShown(!initialSection);
    setPageFromList(false);
    lastListCategoryRef.current = null;
    pendingPhoneFocusRef.current = null;
    if (bodyRef.current) bodyRef.current.scrollTop = 0;
  }, [open, initialSection, remoteSettings, hostOpenAccess]);
  // Windows caption controls are native chrome, outside the DOM backdrop.
  // Hold their matching composited colors for the full settings lifetime.
  useEffect(() => {
    if (!open) return undefined;
    return acquireTitleBarDim();
  }, [open]);
  // Re-sample once the mounted dialog's scrim is live (and let jsdom tests see
  // the composited color without relying on the rAF follow window).
  useEffect(() => {
    if (!open) return;
    refreshTitleBarDim();
  }, [open]);
  useSettingsWarmup(api, open, category);
  // biome-ignore lint/correctness/useExhaustiveDependencies: category is the trigger: scroll to the top on every page change.
  useLayoutEffect(() => {
    if (bodyRef.current) bodyRef.current.scrollTop = 0;
  }, [category]);

  const restoreFocus = () => {
    if (priorFocus.current?.isConnected) priorFocus.current.focus();
  };
  const requestClose = () => {
    onClose();
    queueMicrotask(restoreFocus);
  };
  const backToList = phoneLayout && !listShown && pageFromList;
  const returnToList = useCallback(() => {
    pendingPhoneFocusRef.current = 'list';
    setListShown(true);
  }, []);
  useMobileBack(open && backToList, returnToList);

  // biome-ignore lint/correctness/useExhaustiveDependencies: restoreFocus only reads refs, so one registration per open is enough.
  useLayoutEffect(() => {
    if (!open) return undefined;
    priorFocus.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    const dialog = dialogRef.current;
    const restoreBackground = dialog ? openModal(dialog) : () => {};
    closeRef.current?.focus();
    return () => {
      restoreBackground();
      restoreFocus();
    };
  }, [open]);
  useConversationCover(open, dialogRef, layerRef);

  useLayoutEffect(() => {
    if (!open || !phoneLayout) {
      pendingPhoneFocusRef.current = null;
      return;
    }
    const target = pendingPhoneFocusRef.current;
    if (target === 'page' && !listShown) {
      pendingPhoneFocusRef.current = null;
      closeRef.current?.focus();
      return;
    }
    if (target === 'list' && listShown) {
      pendingPhoneFocusRef.current = null;
      const trigger = lastListCategoryRef.current ?? category;
      const row = railRef.current?.querySelector<HTMLButtonElement>(`button[data-settings-category="${trigger}"]`);
      (row ?? closeRef.current)?.focus();
      return;
    }
    const active = document.activeElement;
    if ((pageView && railRef.current?.contains(active)) || (listView && bodyRef.current?.contains(active))) {
      closeRef.current?.focus();
    }
  }, [open, phoneLayout, listShown, pageView, listView, category]);

  useSettingsOpenPaintLog(open);

  // biome-ignore lint/correctness/useExhaustiveDependencies: onClose is the trigger for re-binding; requestClose is a per-render closure over it.
  useEffect(() => {
    if (!open) return undefined;
    const handleKey = (event: KeyboardEvent) => {
      const dialog = dialogRef.current;
      // A nested dialog sits inside Settings or is portaled to document.body
      // (a saved-login editor, a confirmation); the last live one is on top.
      const nestedDialog =
        Array.from(document.querySelectorAll<HTMLElement>('[data-settings-nested-dialog]'))
          .filter((node) => !node.closest('[inert]'))
          .at(-1) ?? null;
      if (event.key === 'Escape') {
        if (portaledMenuOpen(dialog) || isImeKey(event)) return;
        event.preventDefault();
        event.stopPropagation();
        if (nestedDialog) {
          // A dialog with its own Escape listener (the Connection dialogs) answers it itself.
          if (nestedDialog.dataset.settingsNestedDialog === 'own-escape') return;
          // Close buttons carry data-settings-nested-close because their
          // aria-labels are localized ("Close…" only holds in English).
          nestedDialog.querySelector<HTMLButtonElement>('[data-settings-nested-close], [aria-label^="Close"]')?.click();
          return;
        }
        if (backToList) {
          returnToList();
          return;
        }
        requestClose();
        return;
      }
      if (event.key !== 'Tab') return;
      if (!dialog) return;
      const focusRoot = nestedDialog || dialog;
      const queried = Array.from(focusRoot.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR));
      const controls =
        !nestedDialog && closeRef.current
          ? [closeRef.current, ...queried.filter((control) => control !== closeRef.current)]
          : queried;
      trapTab(event, focusRoot, controls);
    };
    document.addEventListener('keydown', handleKey, true);
    return () => document.removeEventListener('keydown', handleKey, true);
  }, [open, onClose, backToList, returnToList]);

  const railButton = (item: { value: SettingsCategory; label: string }) => {
    const Icon = CATEGORY_ICONS[item.value];
    return (
      <button
        type="button"
        key={item.value}
        data-settings-category={item.value}
        className={category === item.value ? 'active' : ''}
        aria-label={t(item.label)}
        aria-current={category === item.value ? 'page' : undefined}
        onClick={() => {
          if (phoneLayout) {
            lastListCategoryRef.current = item.value;
            pendingPhoneFocusRef.current = 'page';
          }
          setCategory(item.value);
          setListShown(false);
          setPageFromList(true);
        }}
      >
        <Icon aria-hidden="true" size={16} />
        <span>{t(item.label)}</span>
      </button>
    );
  };

  return createPortal(
    <div
      ref={layerRef}
      className="mixdog-settings-layer stable-surface-preserved"
      data-surface-active={open ? 'true' : 'false'}
      inert={open ? undefined : true}
      aria-hidden={open ? undefined : true}
      {...scrimDismiss(requestClose)}
    >
      {/* A CLOSED settings dialog stays mounted for a warm reopen, so it must
        stop claiming to be modal — the workbench keymap treats any live
        aria-modal dialog as the owner of every keystroke. */}
      <section
        ref={dialogRef}
        className="mixdog-settings mixdog-settings-v2"
        data-settings-view={phoneLayout ? (listShown ? 'list' : 'page') : undefined}
        role="dialog"
        aria-modal={open ? 'true' : 'false'}
        aria-labelledby="mixdog-settings-title"
        tabIndex={-1}
      >
        <aside
          ref={railRef}
          className="mixdog-settings__rail"
          aria-label={t('Settings categories')}
          inert={pageView ? true : undefined}
          aria-hidden={pageView ? true : undefined}
        >
          <nav>
            {remoteSettings && (
              <div className="mixdog-settings__rail-group" data-settings-group="device">
                <div className="mixdog-settings__rail-group-label">
                  <Smartphone aria-hidden="true" size={14} />
                  <span>{t('This device')}</span>
                </div>
                {deviceCategories.map(railButton)}
              </div>
            )}
            <div className="mixdog-settings__rail-group" data-settings-group="pc">
              {remoteSettings && (
                <div className="mixdog-settings__rail-group-label">
                  <RemotePcLabel />
                </div>
              )}
              {visibleCategories.map((item, index) => (
                <Fragment key={item.value}>
                  {item.group !== visibleCategories[index - 1]?.group && (
                    <div className="mixdog-settings__rail-section">{settingsGroupLabel(item.group)}</div>
                  )}
                  {railButton(item)}
                </Fragment>
              ))}
            </div>
          </nav>
        </aside>
        <div className="mixdog-settings__panel">
          <header className="mixdog-settings__header">
            <div className="mixdog-settings__header-title">
              <h1 id="mixdog-settings-title">
                {listView
                  ? t('Settings')
                  : t(
                      [...visibleCategories, ...deviceCategories].find((item) => item.value === category)?.label ||
                        'Settings'
                    )}
              </h1>
              {remoteSettings && !listView && (
                <span className="mixdog-settings__where" data-settings-where={deviceCategory ? 'device' : 'pc'}>
                  {deviceCategory ? (
                    <>
                      <Smartphone aria-hidden="true" size={12} />
                      {t('This device')}
                    </>
                  ) : (
                    <RemotePcLabel />
                  )}
                </span>
              )}
            </div>
            <button
              ref={closeRef}
              type="button"
              className="mixdog-settings__close"
              onClick={backToList ? returnToList : requestClose}
              aria-label={backToList ? t('Back') : t('Close settings')}
            >
              <X aria-hidden="true" size={16} className="mixdog-settings__close-x" />
              <ArrowLeft aria-hidden="true" size={16} className="mixdog-settings__close-back" />
            </button>
          </header>
          <div
            ref={bodyRef}
            className="mixdog-settings__body"
            inert={listView ? true : undefined}
            aria-hidden={listView ? true : undefined}
          >
            <div className="mixdog-settings__category-stage">
              {serverWindow && <ServerSettingsScope />}
              <CapabilitySettings
                api={api}
                category={category}
                active={open}
                onCompose={onCompose}
                onOpenCategory={openCategory}
              />
            </div>
          </div>
        </div>
      </section>
    </div>,
    document.body
  );
});
