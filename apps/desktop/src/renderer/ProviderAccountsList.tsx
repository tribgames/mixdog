import { Check, ChevronDown, ChevronUp, Pencil, RefreshCw } from 'lucide-react';
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react';
import { createPortal } from 'react-dom';
import type { DesktopCapability } from '../shared/contract';
import { caughtNotice, ErrorNotice, type ScreenNotice, screenNoticeProps, WordedError } from './ErrorNotice';
import { t, uiFormatLocale } from './i18n';
import { closeOnUserScroll } from './menu-dismiss';
import { useMobileBack } from './mobile-back';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { record } from './record-utils';
import { captureRowMenuAnchor, positionRowMenu, useRowMenuClamp } from './row-menu-geometry';
import { displayUsagePercent, usageToneClass } from './usage-percent';
import { usageResetPresentation } from './usage-reset-time';
import { usageResetShortText, usageResetText, usageTimestamp, usageWindowLabel } from './usage-window-text';
import {
  applyAccountUsageWindows,
  refreshUsageDashboard,
  refreshUsageDashboardAfterAuth,
  subscribeUsageDashboard,
  type UsageApi,
} from './usage-dashboard-store';
import { ProviderIcon } from './provider-display';
import { PROVIDER_ACCOUNTS_CHANGED, readAll as readAllUsageAccountPools } from './usage-account-pools';
import { invalidateSidebarReferenceForMutation } from './sidebar-reference-cache';
import { invokeOrHeld } from './section-capabilities';
import { windowSectionStore } from './section-store';
import { emptyStateHost } from './empty-state-host';
import { registerIdleReclaim } from './idle-reclaim';
import './provider-accounts.css';

export { PROVIDER_ACCOUNTS_CHANGED };
type ProviderAccount = {
  id: string;
  label: string;
  authenticated: boolean;
  reauthRequired: boolean;
  /** Provider-side identity (email / account id) when the token exposes one. */
  identity?: string;
  /** Sign-in email of the real account, when the provider exposes one. */
  email?: string;
  blockedUntil?: number;
  usage?: { windows?: UsageWindow[]; checkedAt?: number } | null;
  /** The limit holding the account: account-wide, or only one model family's
   *  meter ("7D Fable") while other models still run. */
  limit?: { scope: 'account' } | { scope: 'model'; families: string[] } | null;
  /** The most of each window the account may use (10–90), or none. */
  usageCap?: number | null;
  /** The cap holds the account, not a limit of the provider's own. */
  capReached?: boolean;
};
type UsageWindow = { label?: string; group?: string; usedPct: number | null; resetAt?: number | null };
type AccountPolicy = 'manual' | 'limit' | 'headroom';
/** `auto` predates `policy`; a roster without `policy` maps auto off → manual. */
type Pool = { accounts: ProviderAccount[]; selectedId: string | null; auto: boolean; policy?: AccountPolicy };
export type ProviderAccountPool = Pool;

/** Where a roster that is no provider's comes from (an external agent's own sign-in): read in place of
 *  `getProviderAccounts`, changed in place of `updateProviderAccounts`. */
export interface ProviderAccountSource {
  read(): Promise<Pool>;
  update(change: Record<string, unknown>): Promise<Pool>;
}

const poolPolicy = (pool: Pool): AccountPolicy => pool.policy ?? (pool.auto === false ? 'manual' : 'limit');
const lastCheckedAt = (pool: Pool): number | null => {
  const times = pool.accounts.map((row) => Number(row.usage?.checkedAt) || 0).filter((at) => at > 0);
  return times.length ? Math.max(...times) : null;
};

function checkedAge(at: number | null): string {
  if (!at) return '';
  const seconds = Math.max(0, (Date.now() - at) / 1000);
  if (seconds < 60) return t('Just now');
  const format = new Intl.RelativeTimeFormat(uiFormatLocale(), { numeric: 'auto' });
  if (seconds < 3600) return format.format(-Math.floor(seconds / 60), 'minute');
  if (seconds < 86_400) return format.format(-Math.floor(seconds / 3600), 'hour');
  return format.format(-Math.floor(seconds / 86_400), 'day');
}

const USAGE_ROWS_KEY = 'mixdog.providerAccountUsageRows';
const USAGE_ROWS_FALLBACK = 2;
const USAGE_ROWS_LIMIT = 64;
/** Providers (or accounts) each module cache below keeps, least recently stored going first. */
const POOL_CACHE_LIMIT = 32;
/** Mounted rosters by provider: neither the cap nor an idle window drops what one of them shows. */
const mountedPools = new Map<string, number>();
function rememberBounded<V>(
  map: Map<string, V>,
  key: string,
  value: V,
  kept: (key: string) => boolean = () => false
): void {
  map.delete(key);
  map.set(key, value);
  for (const stale of map.keys()) {
    if (map.size <= POOL_CACHE_LIMIT) return;
    if (!kept(stale)) map.delete(stale);
  }
}
const rememberedUsage = new Map<string, { windows: UsageWindow[]; checkedAt?: number }>();
let rememberedRows: Record<string, number> | null = null;
// An account id is unique within its provider only: every provider's own sign-in is `default`.
const usageKey = (provider: string, id: string) => `${provider}\u0001${id}`;
const usageProvider = (key: string) => key.slice(0, key.indexOf('\u0001'));

/** An account gone from its provider's answer (disconnected) leaves no meters to repaint. */
function forgetDepartedUsage(provider: string, accounts: ProviderAccount[]): void {
  const prefix = usageKey(provider, '');
  const kept = new Set(accounts.map((account) => usageKey(provider, account.id)));
  for (const key of rememberedUsage.keys()) {
    if (key.startsWith(prefix) && !kept.has(key)) rememberedUsage.delete(key);
  }
}

function usageRowCounts(): Record<string, number> {
  if (rememberedRows) return rememberedRows;
  try {
    rememberedRows = record(JSON.parse(window.localStorage.getItem(USAGE_ROWS_KEY) || '{}')) as Record<string, number>;
  } catch {
    rememberedRows = {};
  }
  return rememberedRows;
}

function resolveAccountUsage(
  provider: string,
  account: ProviderAccount
): {
  windows: UsageWindow[];
  checkedAt?: number;
  rows: number;
} {
  const counts = usageRowCounts();
  const key = usageKey(provider, account.id);
  const own = account.usage?.windows ?? [];
  if (own.length > 0) {
    // The roster drawing this row counts as mounted only after its first commit.
    rememberBounded(rememberedUsage, key, { windows: own, checkedAt: account.usage?.checkedAt }, (stale) => {
      const owner = usageProvider(stale);
      return owner === provider || mountedPools.has(owner);
    });
    if (counts[key] !== own.length) {
      // Most recent last; only the newest accounts are kept.
      delete counts[key];
      counts[key] = own.length;
      for (const stale of Object.keys(counts).slice(0, -USAGE_ROWS_LIMIT)) delete counts[stale];
      try {
        window.localStorage.setItem(USAGE_ROWS_KEY, JSON.stringify(counts));
      } catch {
        /* the reservation is a layout hint only */
      }
    }
    return { windows: own, checkedAt: account.usage?.checkedAt, rows: own.length };
  }
  // A reading without windows is the core's answer, not one still on its way: what an earlier reading showed is
  // gone. Only an account with no reading (`usage` null, its read still running) keeps its last meters.
  if (account.usage) rememberedUsage.delete(key);
  const known = account.reauthRequired || account.usage ? undefined : rememberedUsage.get(key);
  if (known) return { ...known, rows: known.windows.length };
  return { windows: [], rows: account.reauthRequired ? 1 : Math.max(1, counts[key] || USAGE_ROWS_FALLBACK) };
}

const capText = (cap: number) => (cap < 100 ? t('Max {{percent}}%', { percent: cap }) : t('No cap'));

/** One row per quota window the account carries, in the sidebar usage flyout's
 *  grammar: label | meter | percent | short reset time. With `onCap`, each meter
 *  with a percentage carries the account's one usage-cap handle (10% steps; the
 *  far right is no cap): dragging any of them moves them all. */
function AccountUsage({
  usage: { windows, checkedAt, rows },
  name,
  cap,
  disabled = false,
  onCap,
}: {
  usage: ReturnType<typeof resolveAccountUsage>;
  name: string;
  cap: number | null;
  disabled?: boolean;
  onCap?(percent: number | null): void;
}) {
  const refreshedAt = Number(checkedAt) || 0;
  const [draft, setDraft] = useState<number | null>(null);
  const shownCap = draft ?? cap ?? 100;
  const commitCap = () => {
    if (draft === null) return;
    setDraft(null);
    if (draft !== (cap ?? 100)) onCap?.(draft < 100 ? draft : null);
  };
  // The cap's value is written once, under the last handle.
  const lastMeasured = windows.reduce((last, window, index) => (typeof window.usedPct === 'number' ? index : last), -1);
  return (
    <div className="provider-account-usage" style={{ '--usage-rows': rows } as CSSProperties}>
      {windows.map((window, index) => {
        const used = typeof window.usedPct === 'number' ? Math.max(0, Math.min(100, window.usedPct)) : null;
        const presentation = usageResetPresentation({
          percent: used,
          resetAt: usageTimestamp(window.resetAt),
          refreshedAt,
          verificationFailed: false,
        });
        const percent = presentation.percent;
        const displayed = displayUsagePercent(percent);
        const label = usageWindowLabel(window);
        const sentence = presentation.resetTextOverride === null ? usageResetText(window.resetAt) : '';
        const capped = Boolean(onCap) && used !== null;
        const atCap = capped && shownCap < 100 && (used ?? 0) >= shownCap;
        return (
          <span
            className={usageToneClass(percent).trim() || undefined}
            // biome-ignore lint/suspicious/noArrayIndexKey: windows carry no id and a provider may repeat a label; the list is replaced whole, never reordered.
            key={`${label}:${index}`}
            data-at-cap={atCap ? '' : undefined}
          >
            <span className="provider-account-usage-label">
              <small title={label}>{label}</small>
              <em>{sentence || (presentation.resetTextOverride ?? usageResetShortText(window.resetAt))}</em>
            </span>
            {capped ? (
              <span
                className="provider-account-cap"
                style={{ '--cap': shownCap } as CSSProperties}
                data-dragging={draft !== null ? '' : undefined}
              >
                <i>
                  <i style={{ width: `${percent ?? 0}%` }} />
                  {shownCap < 100 && <i className="provider-account-cap-unused" />}
                </i>
                <input
                  type="range"
                  min={10}
                  max={100}
                  step={10}
                  value={shownCap}
                  disabled={disabled}
                  title={capText(shownCap)}
                  aria-label={
                    windows.length > 1
                      ? t('{{name}} usage cap ({{window}})', { name, window: label })
                      : t('{{name}} usage cap', { name })
                  }
                  aria-valuetext={capText(shownCap)}
                  onChange={(event) => setDraft(Math.round(Number(event.currentTarget.value) / 10) * 10)}
                  onPointerUp={commitCap}
                  onKeyUp={commitCap}
                  onBlur={commitCap}
                />
                {index === lastMeasured && shownCap < 100 && draft === null && (
                  <span className="provider-account-cap-label">{capText(shownCap)}</span>
                )}
              </span>
            ) : (
              <i>
                <i style={{ width: `${percent ?? 0}%` }} />
              </i>
            )}
            <b>{displayed === null ? '—' : `${displayed}%`}</b>
          </span>
        );
      })}
    </div>
  );
}

const POLICY_ITEMS = "[role='menuitemradio']:not(:disabled), [role='menuitem']:not(:disabled)";

/** Header control: which account the roster sends from, plus a usage refresh. */
function AccountPolicyMenu({
  policy,
  disabled,
  refreshing,
  checkedAt,
  onPolicy,
  onRefresh,
}: {
  policy: AccountPolicy;
  disabled: boolean;
  refreshing: boolean;
  checkedAt: number | null;
  onPolicy(policy: AccountPolicy): void;
  onRefresh(): void;
}) {
  const [open, setOpen] = useState(false);
  const trigger = useRef<HTMLButtonElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const anchor = useRef<ReturnType<typeof captureRowMenuAnchor> | null>(null);
  const sheet = usePhoneSheet(open, () => setOpen(false));
  useRowMenuClamp(open && !sheet, panel);
  useMobileBack(open, () => setOpen(false));
  useEffect(() => {
    if (!open) return undefined;
    queueMicrotask(() =>
      (
        panel.current?.querySelector<HTMLButtonElement>("[aria-checked='true']") ??
        panel.current?.querySelector<HTMLButtonElement>(POLICY_ITEMS)
      )?.focus()
    );
    const dismiss = (event: PointerEvent) => {
      const target = event.target as Node;
      if (!panel.current?.contains(target) && !trigger.current?.contains(target)) setOpen(false);
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopPropagation();
      setOpen(false);
      trigger.current?.focus();
    };
    const close = () => setOpen(false);
    document.addEventListener('pointerdown', dismiss, true);
    document.addEventListener('keydown', keydown, true);
    window.addEventListener('resize', close);
    const stopScrollDismiss = closeOnUserScroll(close, (target) => Boolean(panel.current?.contains(target)));
    return () => {
      document.removeEventListener('pointerdown', dismiss, true);
      document.removeEventListener('keydown', keydown, true);
      window.removeEventListener('resize', close);
      stopScrollDismiss();
    };
  }, [open]);
  const onKeyDown = (event: ReactKeyboardEvent<HTMLDivElement>) => {
    if (event.key === 'Tab') {
      setOpen(false);
      return;
    }
    const entries = [...(panel.current?.querySelectorAll<HTMLButtonElement>(POLICY_ITEMS) ?? [])];
    if (!entries.length) return;
    const current = Math.max(0, entries.indexOf(document.activeElement as HTMLButtonElement));
    let next: number;
    if (event.key === 'ArrowDown') next = (current + 1) % entries.length;
    else if (event.key === 'ArrowUp') next = (current - 1 + entries.length) % entries.length;
    else if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = entries.length - 1;
    else return;
    event.preventDefault();
    entries[next]?.focus();
  };
  const options: [AccountPolicy, string, string][] = [
    ['manual', t('Manual'), t('Uses only the selected account.')],
    [
      'limit',
      t('Switch at limit'),
      t(
        'Moves to the usable account with the most headroom when a limit is reached, or to the first usable one in the list if any of them has no usage reading from the past hour.',
      ),
    ],
    [
      'headroom',
      t('Most headroom first'),
      t(
        'Each new conversation starts on the usable account with the most usage left, or on the first usable one in the list if any of them has no usage reading from the past hour.',
      ),
    ],
  ];
  const current = options.find(([value]) => value === policy) ?? options[1];
  const choose = (value: AccountPolicy) => {
    setOpen(false);
    trigger.current?.focus();
    if (value !== policy) onPolicy(value);
  };
  const Chevron = open ? ChevronUp : ChevronDown;
  return (
    <>
      <button
        ref={trigger}
        type="button"
        className="settings-action provider-accounts-policy"
        disabled={disabled}
        aria-haspopup="menu"
        aria-expanded={open}
        aria-label={`${t('Account switching')}: ${current[1]}`}
        onClick={(event) => {
          anchor.current = captureRowMenuAnchor(event.currentTarget);
          setOpen((value) => !value);
        }}
      >
        <span className="k">{t('Switch')}</span>
        {current[1]}
        <Chevron aria-hidden="true" />
      </button>
      {open &&
        createPortal(
          <div
            ref={panel}
            className="row-overflow-menu provider-accounts-policy-menu"
            role="menu"
            aria-label={t('Account switching')}
            onKeyDown={onKeyDown}
            data-phone-sheet={sheet ? '' : undefined}
            style={sheet ? undefined : positionRowMenu(anchor.current, 7, 1, window.innerWidth, window.innerHeight)}
          >
            {sheet && <PhoneSheetHead title={t('Account switching')} />}
            {options.map(([value, title, description]) => (
              <button
                key={value}
                type="button"
                role="menuitemradio"
                aria-checked={value === policy}
                data-account-policy={value}
                onClick={() => choose(value)}
              >
                <span className="provider-accounts-policy-check" aria-hidden="true">
                  {value === policy && <Check size={14} />}
                </span>
                <span className="provider-accounts-policy-copy">
                  <b>{title}</b>
                  <small>{description}</small>
                </span>
              </button>
            ))}
            <div className="usage-menu-separator" aria-hidden="true" />
            <button
              type="button"
              role="menuitem"
              className="provider-accounts-policy-refresh"
              disabled={refreshing}
              onClick={() => {
                setOpen(false);
                onRefresh();
              }}
            >
              <span className="row-overflow-label">{t('Refresh usage')}</span>
              {checkedAt && <small>{checkedAge(checkedAt)}</small>}
            </button>
          </div>,
          document.body
        )}
    </>
  );
}

// Last roster per provider. The rail picker remounts on every open; seeding
// from here paints instantly and the fresh read merely revalidates.
const lastPools = new Map<string, Pool>();
const poolListeners = new Set<() => void>();
const storePool = (provider: string, pool: Pool) => {
  rememberBounded(lastPools, provider, pool);
  forgetDepartedUsage(provider, pool.accounts);
  for (const listener of poolListeners) listener();
};

/** The providers (of `providers`) whose cached roster is known to hold no
 *  account. Follows roster changes: an account added or removed moves a
 *  provider between the connected and the empty group. */
export function useProvidersWithoutAccounts(api: UsageApi | undefined, providers: string[]): Set<string> {
  const [, setTick] = useState(0);
  const key = providers.join('|');
  const empty = new Set(providers.filter((provider) => lastPools.get(provider)?.accounts.length === 0));
  // biome-ignore lint/correctness/useExhaustiveDependencies: key is providers' identity.
  useEffect(() => {
    const rerender = () => setTick((tick) => tick + 1);
    poolListeners.add(rerender);
    // An empty provider draws no list of its own, so nothing else re-reads it.
    const reread = () =>
      void preloadProviderAccounts(
        api,
        providers.filter((provider) => lastPools.get(provider)?.accounts.length === 0)
      );
    window.addEventListener(PROVIDER_ACCOUNTS_CHANGED, reread);
    // A sign-in from another window reaches this one only as the core's roster push.
    const stopPushes = windowSectionStore()?.subscribe('providerAccounts', reread);
    // Accounts may have changed while this page was not mounted.
    reread();
    return () => {
      poolListeners.delete(rerender);
      window.removeEventListener(PROVIDER_ACCOUNTS_CHANGED, reread);
      stopPushes?.();
    };
  }, [api, key]);
  return empty;
}
// Bumped by every list-adopted roster (read or mutation result): a preload
// started before it is stale and must not overwrite the newer roster.
// One counter for every provider: a provider evicted and stamped again never
// reuses a stamp a read still in flight holds.
let poolGeneration = 0;
const poolGenerations = new Map<string, number>();
const bumpPoolGeneration = (provider: string): number => {
  poolGeneration += 1;
  rememberBounded(poolGenerations, provider, poolGeneration);
  return poolGeneration;
};

const poolPreloads = new Map<string, Promise<void>>();

registerIdleReclaim(() => {
  if (mountedPools.size > 0 || poolListeners.size > 0 || poolPreloads.size > 0) return;
  rememberedUsage.clear();
  lastPools.clear();
  poolGenerations.clear();
});

/** Settings open: seed the rosters so the Providers page paints complete cards
 *  on its first visit instead of growing under the rows below. */
export function preloadProviderAccounts(api: UsageApi | undefined, providers: string[]): Promise<unknown> {
  const invokeCapability = api?.invokeCapability;
  if (!invokeCapability) return Promise.resolve();
  return Promise.all(
    providers.map((provider) => {
      // Callers share one read per provider: a second read would bump the
      // generation and discard the first's roster while the first caller
      // already counts it as landed.
      const running = poolPreloads.get(provider);
      if (running) return running;
      const generation = bumpPoolGeneration(provider);
      const read = invokeOrHeld(api, { capability: 'getProviderAccounts', args: [provider] })
        .then((response) => {
          const result = record(response?.value);
          if (!Array.isArray(result.accounts)) return;
          // A roster adopted since this read began is newer; with none cached
          // yet, this read is still the best there is.
          if (poolGenerations.get(provider) !== generation && lastPools.has(provider)) return;
          storePool(provider, result as unknown as Pool);
        })
        .catch(() => undefined)
        .finally(() => poolPreloads.delete(provider));
      poolPreloads.set(provider, read);
      return read;
    })
  );
}

/** True once every provider's roster is cached; reads the missing ones first.
 *  A page that draws its rosters only after this paints no list that grows. */
export function useProviderPoolsReady(api: UsageApi | undefined, providers: string[]): boolean {
  const key = providers.join('|');
  // The key the reads settled for: the provider set changes once the setup lands.
  const [settledKey, setSettledKey] = useState<string | null>(null);
  const cached = providers.every((provider) => lastPools.has(provider));
  // biome-ignore lint/correctness/useExhaustiveDependencies: key is providers' identity.
  useEffect(() => {
    if (cached) return undefined;
    let live = true;
    void preloadProviderAccounts(
      api,
      providers.filter((provider) => !lastPools.has(provider))
    ).then(() => {
      if (live) setSettledKey(key);
    });
    return () => {
      live = false;
    };
  }, [api, key, cached]);
  return cached || settledKey === key;
}

/** Pointer-driven reorder: the grabbed row lifts and follows the pointer; the
 *  rows it passes slide out of its way; release commits the new order. HTML5
 *  drag left the row in place under a translucent ghost, so this owns the gesture itself. */
type DragState = {
  id: string;
  from: number;
  to: number;
  offset: number; // pointer Y − row top at grab time
  startY: number;
  rowHeight: number;
  y: number; // current pointer Y
  moved: boolean;
};
const DRAG_THRESHOLD_PX = 4;
type PointerReorderState = {
  drag: DragState | null;
  setDrag: (next: DragState | null) => void;
  listRef: React.RefObject<HTMLOListElement | null>;
};

function usePointerReorder(
  pool: Pool | null,
  pending: boolean,
  reorder: (from: number, to: number) => void,
  { drag, setDrag, listRef }: PointerReorderState
) {
  const gesture = useRef<DragState | null>(null);
  const handle = useRef<HTMLElement | null>(null);
  const liftedRow = useRef<HTMLElement | null>(null);
  const frame = useRef(0);
  const paintLift = () => {
    frame.current = 0;
    const state = gesture.current;
    if (state?.moved && liftedRow.current)
      liftedRow.current.style.transform = `translateY(${state.y - state.startY}px)`;
  };
  const beginDrag = (event: ReactPointerEvent<HTMLElement>, index: number, id: string) => {
    if (pending || event.pointerType !== 'mouse' || event.button !== 0 || !pool) return;
    const target = event.target as Element;
    // Portalled popups (the sign-in flow) bubble here through React; only the row's own DOM drags.
    if (!event.currentTarget.contains(target) || target.closest('.settings-resource-actions, input')) return;
    const row = event.currentTarget.closest<HTMLElement>('li');
    if (!row) return;
    const rect = row.getBoundingClientRect();
    handle.current = event.currentTarget;
    liftedRow.current = row;
    gesture.current = {
      id,
      from: index,
      to: index,
      offset: event.clientY - rect.top,
      startY: event.clientY,
      rowHeight: rect.height,
      y: event.clientY,
      moved: false,
    };
  };
  const moveDrag = (event: ReactPointerEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state || !pool || !listRef.current) return;
    // Released outside every row before the drag began: that press is over.
    if (!(event.buttons & 1)) {
      clearGesture();
      return;
    }
    const moved = state.moved || Math.abs(event.clientY - state.startY) > DRAG_THRESHOLD_PX;
    if (!moved) return;
    if (!state.moved) {
      // Captured only now, so a press that never moves stays a click on what it pressed.
      handle.current?.setPointerCapture(event.pointerId);
      window.getSelection()?.removeAllRanges();
    }
    // Target slot from the lifted row's CENTER against the list's row grid.
    const listTop = listRef.current.getBoundingClientRect().top;
    const center = event.clientY - state.offset + state.rowHeight / 2 - listTop;
    const to = Math.max(0, Math.min(pool.accounts.length - 1, Math.floor(center / state.rowHeight)));
    const slotChanged = !state.moved || to !== state.to;
    state.y = event.clientY;
    state.to = to;
    state.moved = true;
    if (slotChanged) {
      // Paint the lift synchronously with the slot change so the row never
      // shows one frame in place while its neighbours already shifted.
      if (frame.current) {
        cancelAnimationFrame(frame.current);
        frame.current = 0;
      }
      if (liftedRow.current) liftedRow.current.style.transform = `translateY(${state.y - state.startY}px)`;
      setDrag({ ...state });
    } else if (typeof requestAnimationFrame !== 'function') {
      paintLift();
    } else if (!frame.current) {
      frame.current = requestAnimationFrame(paintLift);
    }
  };
  const clearGesture = () => {
    if (frame.current) {
      cancelAnimationFrame(frame.current);
      frame.current = 0;
    }
    if (liftedRow.current) liftedRow.current.style.transform = '';
    liftedRow.current = null;
    handle.current = null;
    gesture.current = null;
    setDrag(null);
  };
  const endDrag = (event: ReactPointerEvent<HTMLElement>) => {
    const state = gesture.current;
    if (!state) return;
    try {
      handle.current?.releasePointerCapture(event.pointerId);
    } catch {
      /* already released */
    }
    const { from, to, moved } = state;
    clearGesture();
    if (moved) reorder(from, to);
  };
  const dragging = drag !== null;
  // biome-ignore lint/correctness/useExhaustiveDependencies: clearGesture is recreated every render but only touches refs and a state setter; the listener must follow `dragging` only.
  useEffect(() => {
    if (!dragging) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.preventDefault();
      event.stopPropagation();
      clearGesture();
    };
    // Window capture runs ahead of Settings' own Escape (document capture), which would close the page under the drag.
    window.addEventListener('keydown', onKey, true);
    return () => window.removeEventListener('keydown', onKey, true);
  }, [dragging]);
  useEffect(
    () => () => {
      if (frame.current) cancelAnimationFrame(frame.current);
    },
    []
  );
  const rowStyle = (index: number): React.CSSProperties | undefined => {
    if (!drag?.moved || index === drag.from) return undefined;
    if (drag.from < drag.to && index > drag.from && index <= drag.to)
      return { transform: `translateY(-${drag.rowHeight}px)` };
    if (drag.from > drag.to && index >= drag.to && index < drag.from)
      return { transform: `translateY(${drag.rowHeight}px)` };
    return undefined;
  };
  return { beginDrag, moveDrag, endDrag, clearGesture, rowStyle };
}

/** The account roster of one provider: its load, its mutations and the usage
 *  re-measure, with the shared pool cache kept in step. */
function useProviderAccountPool(
  api: UsageApi | undefined,
  provider: string,
  onChange?: () => void,
  source?: ProviderAccountSource
) {
  const [pool, setPoolState] = useState<Pool | null>(() => lastPools.get(provider) ?? null);
  const setPool = useCallback(
    (next: Pool) => {
      bumpPoolGeneration(provider);
      storePool(provider, next);
      setPoolState(next);
    },
    [provider]
  );
  const [pending, setPending] = useState(false);
  const [refreshing, setRefreshing] = useState(false);
  const [error, setError] = useState<ScreenNotice>('');
  const generation = useRef(0);
  const mutating = useRef(false);
  const invoke = useCallback(
    async (capability: DesktopCapability, args: unknown[]) => {
      if (source) {
        return capability === 'getProviderAccounts' ? source.read() : source.update(record(args[1]));
      }
      if (!api?.invokeCapability) throw new WordedError(t('Account controls are unavailable.'));
      const response = await invokeOrHeld(api, { capability, args });
      const result = record(response?.value);
      if (!Array.isArray(result.accounts)) throw new WordedError(t('Account list could not be loaded.'));
      return result as unknown as Pool;
    },
    [api, source]
  );
  const load = useCallback(async () => {
    const stamp = ++generation.current;
    try {
      const result = await invoke('getProviderAccounts', [provider]);
      if (generation.current === stamp) {
        setPool(result);
        setError('');
      }
    } catch (cause) {
      if (generation.current === stamp) setError(caughtNotice(cause));
    }
  }, [invoke, provider, setPool]);
  useEffect(() => {
    mountedPools.set(provider, (mountedPools.get(provider) ?? 0) + 1);
    void load();
    const changed = () => void load();
    window.addEventListener(PROVIDER_ACCOUNTS_CHANGED, changed);
    const unsubscribe = subscribeUsageDashboard(changed);
    return () => {
      const mounted = (mountedPools.get(provider) ?? 0) - 1;
      if (mounted > 0) mountedPools.set(provider, mounted);
      else mountedPools.delete(provider);
      generation.current += 1;
      unsubscribe();
      window.removeEventListener(PROVIDER_ACCOUNTS_CHANGED, changed);
    };
  }, [load, provider]);

  const change = async (value: Record<string, unknown>) => {
    if (mutating.current) return;
    mutating.current = true;
    generation.current += 1;
    setPending(true);
    setError('');
    try {
      const next = await invoke('updateProviderAccounts', [provider, value]);
      // This list calls the capability directly, outside the settings runner,
      // so it owns the provider-cache invalidation an account change implies.
      invalidateSidebarReferenceForMutation('updateProviderAccounts');
      setPool(next);
      window.dispatchEvent(new window.Event(PROVIDER_ACCOUNTS_CHANGED));
      if (value.selectedId !== undefined) {
        // Replace the old account's quota with the chosen account's own last
        // known windows, or a loading placeholder when none are known. Confirm
        // with a refresh that cannot adopt the previous account's request.
        applyAccountUsageWindows(provider, next.accounts.find((row) => row.id === next.selectedId)?.usage?.windows);
        void refreshUsageDashboardAfterAuth(api, [provider]);
      } else {
        // Order / switching policy / rename change no quota: revalidate only when the
        // shared snapshot is already stale.
        void refreshUsageDashboard(api);
      }
      onChange?.();
    } catch (cause) {
      setError(caughtNotice(cause));
    } finally {
      mutating.current = false;
      setPending(false);
    }
  };
  // Re-measures every account's quota; the roster itself is unchanged.
  const refreshUsage = async () => {
    if (refreshing) return;
    const stamp = ++generation.current;
    setRefreshing(true);
    setError('');
    try {
      const next = await invoke('updateProviderAccounts', [provider, { refreshUsage: true }]);
      if (generation.current !== stamp) return;
      setPool(next);
      // Every account was re-measured: the sidebar and rail rosters follow.
      readAllUsageAccountPools();
      // The selection is unchanged, so the sidebar keeps its metadata (credits,
      // reset credits) and the shared dashboard re-measures to settle `checking`.
      void refreshUsageDashboard(api, { force: true, providers: [provider] });
    } catch (cause) {
      if (generation.current === stamp) setError(caughtNotice(cause));
    } finally {
      setRefreshing(false);
    }
  };
  return { pool, pending, refreshing, error, change, refreshUsage };
}
export function ProviderAccountsList({
  api,
  provider,
  title,
  listOnly = false,
  renderActions,
  headerAction,
  onChange,
  source,
}: {
  api?: UsageApi;
  /** The roster of an entry that is no provider's; absent for a provider. */
  source?: ProviderAccountSource;
  provider: string;
  title?: string;
  listOnly?: boolean;
  renderActions?(account: ProviderAccount): ReactNode;
  headerAction?: ReactNode;
  onChange?(): void;
}) {
  const { pool, pending, refreshing, error, change, refreshUsage } = useProviderAccountPool(
    api,
    provider,
    onChange,
    source
  );
  const [editing, setEditing] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [drag, setDrag] = useState<DragState | null>(null);
  const listRef = useRef<HTMLOListElement>(null);
  const reorder = (from: number, to: number) => {
    if (!pool || from === to) return;
    const order = pool.accounts.map((row) => row.id);
    const [moved] = order.splice(from, 1);
    order.splice(to, 0, moved);
    void change({ order });
  };
  const commitName = (account: ProviderAccount) => {
    const next = name.trim();
    if (next && next !== account.label) void change({ rename: { id: account.id, label: next } });
    setEditing(null);
  };

  const { beginDrag, moveDrag, endDrag, clearGesture, rowStyle } = usePointerReorder(pool, pending, reorder, {
    drag,
    setDrag,
    listRef,
  });

  return (
    <section
      className={`provider-accounts ${listOnly ? 'is-list-only' : ''} ${drag?.moved ? 'is-dragging' : ''}`.trim()}
      data-account-provider={provider}
    >
      {title && (
        <header className="provider-accounts-heading">
          <span className="provider-accounts-icon">
            <ProviderIcon provider={provider} />
          </span>
          <b>{title}</b>
          {pool && pool.accounts.length > 0 && (
            <small>{t('{{count}} accounts', { count: pool.accounts.length })}</small>
          )}
          <span className="provider-accounts-heading-actions">
            {!listOnly && pool && pool.accounts.length > 1 && (
              <AccountPolicyMenu
                policy={poolPolicy(pool)}
                disabled={pending}
                refreshing={refreshing}
                checkedAt={lastCheckedAt(pool)}
                onPolicy={(policy) => void change({ policy })}
                onRefresh={() => void refreshUsage()}
              />
            )}
            {!listOnly && pool && pool.accounts.length > 0 && (
              <button
                type="button"
                className={`provider-account-add-button provider-accounts-refresh ${pool.accounts.length > 1 ? 'is-in-menu' : ''}`.trim()}
                disabled={refreshing}
                aria-label={t('Refresh usage')}
                title={t('Refresh usage')}
                onClick={() => void refreshUsage()}
              >
                <RefreshCw size={14} aria-hidden="true" />
              </button>
            )}
            {headerAction}
          </span>
        </header>
      )}
      {!pool && !error && (
        <div className="provider-accounts-notice mx-empty-state" ref={emptyStateHost} role="status">
          {t('Loading…')}
        </div>
      )}
      {pool && !pool.accounts.length && (
        <div className="provider-accounts-notice mx-empty-state" ref={emptyStateHost}>
          {t('No connected accounts.')}
        </div>
      )}
      <ol className="provider-accounts-list" ref={listRef}>
        {pool?.accounts.map((account, index) => {
          const selected = pool.selectedId === account.id;
          const selectable = !selected && account.authenticated && !account.reauthRequired;
          const lifted = drag?.moved && drag.from === index;
          const usage = listOnly ? null : resolveAccountUsage(provider, account);
          let usageNote = '';
          if (usage && account.reauthRequired) usageNote = t('Shown after signing in again');
          else if (usage && usage.windows.length === 0) usageNote = t('Usage not checked yet');
          return (
            <li
              key={account.id}
              data-account-id={account.id}
              className={[
                selected && 'is-selected',
                lifted && 'is-lifted',
                !listOnly && account.reauthRequired && 'is-dim',
              ]
                .filter(Boolean)
                .join(' ')}
              style={rowStyle(index)}
            >
              {/* biome-ignore lint/a11y/noStaticElementInteractions: the row's own controls stay the interactive elements; the row adds only the mouse drag and Alt+arrow from whichever of them has focus. */}
              <div
                className="provider-account-row"
                onPointerDown={(event) => beginDrag(event, index, account.id)}
                onPointerMove={moveDrag}
                onPointerUp={endDrag}
                onPointerCancel={clearGesture}
                onKeyDown={(event) => {
                  if (!event.altKey || !['ArrowUp', 'ArrowDown'].includes(event.key)) return;
                  if (!event.currentTarget.contains(event.target as Node)) return;
                  event.preventDefault();
                  const to = index + (event.key === 'ArrowUp' ? -1 : 1);
                  if (to >= 0 && to < pool.accounts.length) reorder(index, to);
                }}
              >
                {listOnly && (
                  <button
                    type="button"
                    className="provider-account-choice"
                    disabled={pending || !account.authenticated}
                    aria-pressed={selected}
                    onClick={() => void change({ selectedId: account.id })}
                  >
                    <span>{account.label}</span>
                    {account.reauthRequired && <small>{t('Reauth required')}</small>}
                    {selected && <Check size={14} aria-label={t('Active')} />}
                  </button>
                )}
                {!listOnly && (
                  <>
                    <div className="provider-account-identity">
                      {selectable && editing !== account.id && (
                        <button
                          type="button"
                          className="provider-account-select"
                          disabled={pending}
                          aria-label={t('Use account {{name}}', { name: account.label })}
                          onClick={() => void change({ selectedId: account.id })}
                        />
                      )}
                      <div className="provider-account-copy">
                        <div className="provider-account-title">
                          {editing === account.id ? (
                            <form
                              onSubmit={(event) => {
                                event.preventDefault();
                                commitName(account);
                              }}
                            >
                              <input
                                // biome-ignore lint/a11y/noAutofocus: inline rename opens from an explicit action and should take typing at once.
                                autoFocus
                                value={name}
                                maxLength={80}
                                aria-label={t('Account name')}
                                onChange={(event) => setName(event.target.value)}
                                onInput={(event) => setName(event.currentTarget.value)}
                                onKeyDown={(event) => {
                                  if (event.key === 'Escape') {
                                    event.stopPropagation();
                                    setEditing(null);
                                  }
                                }}
                                onBlur={() => commitName(account)}
                              />
                            </form>
                          ) : source ? (
                            // Named by its source: there is no label of the user's to keep.
                            <span className="provider-account-name">
                              <b>{account.label}</b>
                            </span>
                          ) : (
                            <button
                              type="button"
                              className="provider-account-name"
                              disabled={pending}
                              aria-label={t('Rename account {{name}}', { name: account.label })}
                              title={t('Rename account')}
                              onClick={() => {
                                setEditing(account.id);
                                setName(account.label);
                              }}
                            >
                              <b>{account.label}</b>
                              <Pencil size={12} aria-hidden="true" />
                            </button>
                          )}
                          {selected && (
                            <span className="settings-status settings-status--positive">
                              <i aria-hidden="true" />
                              {t('In use')}
                            </span>
                          )}
                          {!account.reauthRequired && account.capReached && (
                            <span className="settings-status settings-status--warning">
                              <i aria-hidden="true" />
                              {t('Usage cap reached')}
                            </span>
                          )}
                          {!account.reauthRequired && !account.capReached && account.limit && (
                            <span className="settings-status settings-status--danger">
                              <i aria-hidden="true" />
                              {account.limit.scope === 'model'
                                ? t('{{name}} limit', { name: account.limit.families.join(', ') })
                                : t('Limit reached')}
                            </span>
                          )}
                          {account.reauthRequired && (
                            <span className="settings-status settings-status--danger">
                              <i aria-hidden="true" />
                              {t('Reauth required')}
                            </span>
                          )}
                        </div>
                        {(account.email || account.identity) &&
                          (account.email || account.identity) !== account.label && (
                            <small className="provider-account-meta">{account.email || account.identity}</small>
                          )}
                        {usageNote && <small className="provider-account-meta">{usageNote}</small>}
                      </div>
                    </div>
                    {usage && !usageNote && (
                      <AccountUsage
                        usage={usage}
                        name={account.label}
                        cap={account.usageCap ?? null}
                        disabled={pending}
                        onCap={
                          source ? undefined : (percent) => void change({ usageCap: { id: account.id, percent } })
                        }
                      />
                    )}
                    <div className="settings-resource-actions">
                      {selectable && (
                        <button
                          type="button"
                          className="settings-action provider-account-use"
                          disabled={pending}
                          onClick={() => void change({ selectedId: account.id })}
                        >
                          {t('Use')}
                        </button>
                      )}
                      {renderActions?.(account)}
                    </div>
                  </>
                )}
              </div>
            </li>
          );
        })}
      </ol>
      {!listOnly && pool?.accounts.some((account) => account.usageCap) && (
        <p className="provider-accounts-cap-note">
          {t('Usage is checked every few minutes, so it can pass the cap slightly.')}
        </p>
      )}
      {error && <ErrorNotice {...screenNoticeProps(error)} className="provider-accounts-error" />}
    </section>
  );
}
