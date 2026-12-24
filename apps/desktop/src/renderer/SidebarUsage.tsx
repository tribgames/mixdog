import { Info, Plus } from 'lucide-react';
import { SidebarUsageMenu, type UsageRowGroup } from './SidebarUsageMenu';
import {
  type CSSProperties,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  useSyncExternalStore,
  type KeyboardEvent,
  type RefObject,
} from 'react';
import { invalidateSidebarReferenceForMutation } from './sidebar-reference-cache';
import { showErrorToast } from './desktop-toasts';
import { emptyStateHost } from './empty-state-host';

import { PaneSurfaceGate } from './PaneSurfaceGate';
import { t } from './i18n';
import { ProviderIcon } from './provider-display';
import { record } from './record-utils';
import {
  getUsageDashboardSnapshot,
  holdUsageDashboardCadence,
  refreshUsageDashboard,
  subscribeUsageDashboard,
  usageResetRowAccount,
  usageResetRowProvider,
  usageResetWindowKeys,
  type UsageApi,
  type UsageRecord,
} from './usage-dashboard-store';
import { displayUsagePercent, usageToneClass } from './usage-percent';
import { usageResetPresentation } from './usage-reset-time';
import {
  usageResetSchedule as resetSchedule,
  usageResetText as resetText,
  usageRowFamily,
  usageRowKey,
  usageTimestamp as timestamp,
  usageWindowLabel as windowLabel,
} from './usage-window-text';
import { useUsageResetVerification } from './use-usage-reset-verification';
import { ProviderAccountPicker } from './ProviderAccountPicker';
import { focusQuotaUsage } from './usage-surface-mode';
import { prefetchQuotaUsage } from './quota-usage-cache';
import { orderedSubscriptions, SUBSCRIPTIONS, type Subscription } from './subscription-providers';
import { useBotOrder } from './bot-order-store';
import { useProviderReorder } from './provider-reorder';
import { SideViewHeader, SideViewTitle } from './side-view-title';
import {
  quotaWindows,
  subscriptionRow,
  usageNumber as number,
  usageRows as rows,
  usageAccountName,
  usedPercent,
  type UsageRailBars,
  type UsageRailSlots,
} from './usage-pin-entries';
import {
  expandableAccounts,
  supportsProviderAccounts,
  useUsageAccountPools,
  type UsageAccount,
  type UsageAccountPool,
} from './usage-account-pools';
import { useCodexResetCredit } from './use-codex-reset-credit';
import { CompactSwitch } from './settings/capability-controls';

export { usagePinEntries, type UsageRailBars, type UsageRailSlots } from './usage-pin-entries';

function quotaWindowKey(window: UsageRecord, index: number): string {
  return String(window.id || window.window || window.period || window.label || `window:${index}`);
}

function subscriptionConnected(row: UsageRecord): boolean {
  return row.authenticated === true || quotaWindows(row).length > 0;
}

function resetExpiryText(value: unknown): string {
  const schedule = resetSchedule(value);
  if (schedule.state === 'due') return t('Expiry due');
  if (schedule.state === 'in') return t('Expires in {{time}}', { time: schedule.time });
  return schedule.state === 'soon' ? t('Expires soon') : '';
}

function creditsOf(row: UsageRecord): UsageRecord | null {
  return row.credits && typeof row.credits === 'object' ? record(row.credits) : null;
}

/** The account picker names the account in use; with several, their count
 *  follows. Expanded accounts are named on their own rows, so it keeps its glyph. */
function pickerLabel(
  pool: UsageAccountPool | undefined,
  listed: readonly UsageAccount[],
  expanded: boolean
): string | undefined {
  if (listed.length > 0) {
    if (expanded) return undefined;
    const name = usageAccountName(listed.find((account) => account.id === pool?.selectedId) ?? listed[0]);
    return t('{{name}} · {{n}} accounts', { name, n: listed.length });
  }
  const only = pool?.accounts[0];
  return only ? usageAccountName(only) : undefined;
}

const MONEY = { minimumFractionDigits: 2, maximumFractionDigits: 2 };

/** The roster's last drawn height: a flyout that opens before its first read
 *  lands holds it, so the roster arriving moves nothing. */
let drawnUsageHeight = 0;

function CreditLine({
  credits,
  on,
  exhausted,
  onToggle,
}: {
  credits: UsageRecord;
  on: boolean;
  exhausted: boolean;
  onToggle(next: boolean): void;
}) {
  const usd = credits.unit === 'usd';
  const balance = number(credits.balance);
  const limit = number(credits.monthlyLimit);
  let value: string;
  if (credits.unlimited === true) value = t('Unlimited');
  else if (balance === null) value = '—';
  else if (usd) value = `$${balance.toLocaleString('en-US', MONEY)}`;
  else value = Math.round(balance).toLocaleString('en-US');
  const inUse = on && exhausted;
  return (
    <div className="sidebar-usage-credit">
      <small>{t('Credits')}</small>
      <span className="sidebar-usage-credit-value">
        <b className={inUse ? 'is-in-use' : undefined}>{value}</b>
        {usd && limit !== null && (
          <small className="sidebar-usage-credit-limit">
            {' · '}
            {t('Monthly limit')} ${limit.toLocaleString('en-US', { maximumFractionDigits: 2 })}
          </small>
        )}
        {inUse && <em className="sidebar-usage-credit-badge">{t('In use')}</em>}
      </span>
      <CompactSwitch
        className="sidebar-usage-credit-switch"
        label={t('Use credits')}
        checked={on}
        optimistic={false}
        onChange={onToggle}
      />
    </div>
  );
}

function ResetCreditPanel({
  containerRef,
  count,
  rows,
  keys,
  infoOpen,
  confirming,
  resetting,
  onToggleInfo,
  onAsk,
  onCancel,
  onConfirm,
}: {
  containerRef: RefObject<HTMLDivElement | null>;
  count: number;
  rows: UsageRecord[];
  keys: string[];
  infoOpen: boolean;
  confirming: boolean;
  resetting: boolean;
  onToggleInfo(): void;
  onAsk(): void;
  onCancel(): void;
  onConfirm(): void;
}) {
  return (
    <div className="sidebar-usage-reset-credit" ref={containerRef}>
      <div className="sidebar-usage-reset-line">
        <small>{t('Reset credits')}</small>
        <span className="sidebar-usage-credit-value">
          <b>{t('{{count}} left', { count })}</b>
          <button
            type="button"
            className="sidebar-usage-reset-info"
            aria-label={t('Reset credit details')}
            aria-expanded={infoOpen}
            onClick={onToggleInfo}
          >
            <Info size={14} aria-hidden="true" />
          </button>
        </span>
        <button type="button" className="sidebar-usage-reset-use" disabled={resetting} onClick={onAsk}>
          {t('Use')}
        </button>
      </div>
      {infoOpen && (
        <ul className="sidebar-usage-reset-popover" role="dialog" aria-label={t('Reset credits')}>
          {rows.map((credit, index) => {
            const expiresAt = timestamp(credit.expiresAt);
            const soon = expiresAt !== null && expiresAt - Date.now() <= 7 * 24 * 3_600_000;
            return (
              <li key={keys[index]}>
                <small className={soon ? 'is-soon' : undefined}>
                  {resetExpiryText(credit.expiresAt) || t('Expiry unavailable')}
                </small>
              </li>
            );
          })}
        </ul>
      )}
      {confirming && (
        <div className="sidebar-usage-reset-confirmation">
          <p>{t('This uses one available reset credit and immediately resets eligible Codex rate-limit windows.')}</p>
          <div className="sidebar-usage-reset-actions">
            <button type="button" disabled={resetting} onClick={onCancel}>
              {t('Cancel')}
            </button>
            <button type="button" disabled={resetting} onClick={onConfirm}>
              {resetting ? t('Using…') : t('Confirm')}
            </button>
          </div>
        </div>
      )}
    </div>
  );
}

/** "Resets in X" for an account the runtime holds under a limit; empty when it
 *  has none (a credit-enabled account at 100% reports no limit). The reset is
 *  the block's end, else the soonest still-pending reset of an exhausted window. */
function accountLimitText(account: UsageAccount): string {
  if (!account.limited) return '';
  const now = Date.now();
  const pending = [
    account.blockedUntil,
    ...account.windows.filter((window) => (usedPercent(window) ?? 0) >= 100).map((window) => timestamp(window.resetAt)),
  ].filter((at): at is number => at !== null && at > now);
  if (!pending.length) return '';
  return resetText(account.blockedUntil && account.blockedUntil > now ? account.blockedUntil : Math.min(...pending));
}

/** Optimistic per-provider credit switch: shown until the refreshed dashboard answers. */
function useCreditSwitch(api: UsageApi | undefined) {
  const [creditSwitch, setCreditSwitch] = useState<Record<string, boolean>>({});
  const toggleCredits = async (provider: string, next: boolean) => {
    if (typeof api?.invokeCapability !== 'function') return;
    setCreditSwitch((current) => ({ ...current, [provider]: next }));
    try {
      await api.invokeCapability({
        capability: 'updateProviderAccounts',
        args: [provider, { useCredits: next }],
      });
      invalidateSidebarReferenceForMutation('updateProviderAccounts');
      await refreshUsageDashboard(api, { force: true });
    } catch (cause) {
      showErrorToast(t('Could not save the setting.'), cause);
    }
    setCreditSwitch((current) => {
      const { [provider]: _settled, ...rest } = current;
      return rest;
    });
  };
  return { creditSwitch, toggleCredits };
}

/** Every row a listed provider can show: its own reading's, then any its other accounts add. One group per family:
 *  its name over the rows its members' readings and accounts list, each once. */
function usageRowGroups(
  dashboard: Parameters<typeof subscriptionRow>[0],
  accountPools: ReturnType<typeof useUsageAccountPools>,
  subscriptions: readonly Subscription[]
): UsageRowGroup[] {
  const rowGroups: UsageRowGroup[] = [];
  for (const subscription of subscriptions) {
    const row = subscriptionRow(dashboard, subscription);
    const accounts = accountPools.get(subscription.provider)?.accounts ?? [];
    const family = usageRowFamily(subscription.key);
    let group = rowGroups.find((candidate) => candidate.key === family.key);
    if (!group) {
      group = { key: family.key, label: subscription.label, rows: [] };
      rowGroups.push(group);
    } else if (family.label) {
      group.label = family.label;
    }
    for (const window of [...quotaWindows(row), ...accounts.flatMap((account) => account.windows)]) {
      const key = usageRowKey(subscription.key, window);
      if (!group.rows.some((listed) => listed.key === key)) group.rows.push({ key, label: windowLabel(window) });
    }
  }
  return rowGroups;
}

export function SidebarUsage({
  api = window.mixdogDesktop,
  sidebarOpen = true,
  pinned = false,
  onTogglePin,
  railBars = 'long',
  onRailBarsChange,
  accountsExpanded = false,
  onAccountsExpandedChange,
  railSlots = '5',
  onRailSlotsChange,
  railPercent = false,
  onRailPercentChange,
  hiddenRows,
  onToggleRow,
  onOpenStats,
  onAddProviders,
}: {
  api?: UsageApi;
  sidebarOpen?: boolean;
  /** Rail pin mode: the header toggle swaps the rail's pie glyph for the
   *  per-brand icon + % stack. */
  pinned?: boolean;
  onTogglePin?(): void;
  /** Which windows the pinned rail draws as rings per brand. */
  railBars?: UsageRailBars;
  onRailBarsChange?(next: UsageRailBars): void;
  /** Lists every account of a multi-account provider, here and on the rail. */
  accountsExpanded?: boolean;
  onAccountsExpandedChange?(next: boolean): void;
  /** Most slots the rail shows while accounts are expanded. */
  railSlots?: UsageRailSlots;
  onRailSlotsChange?(next: UsageRailSlots): void;
  /** The pinned rail shows each slot's longest-period usage as a figure. */
  railPercent?: boolean;
  onRailPercentChange?(next: boolean): void;
  /** Rows the user unchecked under Visible limits (`usageRowKey`); a key no row carries changes nothing. */
  hiddenRows?: readonly string[];
  onToggleRow?(key: string): void;
  /** Opens the usage surface: this panel answers what is LEFT, that one how
   *  it was spent — in tokens, or on a subscription's own meter. */
  onOpenStats?(): void;
  onAddProviders?(): void;
}) {
  // The popup mounts and unmounts with the flyout; the snapshot, the in-flight
  // request and the refresh cadence all live in the shared store, so opening
  // paints the last known rows immediately and only revalidates.
  const snapshot = useSyncExternalStore(subscribeUsageDashboard, getUsageDashboardSnapshot);
  const dashboard = snapshot.dashboard;
  const rowsPresent = rows(dashboard).length > 0;
  const subscriptions = orderedSubscriptions(useBotOrder()).filter((subscription) =>
    subscriptionConnected(subscriptionRow(dashboard, subscription))
  );
  const anyConnected = subscriptions.length > 0;
  const reorder = useProviderReorder<HTMLDivElement>(subscriptions.map((subscription) => subscription.provider));
  const resetAts = rows(dashboard)
    .flatMap((row) => quotaWindows(row))
    .map((window) => timestamp(window.resetAt))
    .filter((value): value is number => value !== null);
  const { failedWindowKeys, verifyingWindowKeys } = useUsageResetVerification({
    resetAts,
  });
  const awaitingFirstUsage = !rowsPresent && (snapshot.status === 'idle' || snapshot.status === 'loading');
  const accountPools = useUsageAccountPools(
    api,
    SUBSCRIPTIONS.filter(
      (subscription) =>
        supportsProviderAccounts(subscription.provider) &&
        subscriptionConnected(subscriptionRow(dashboard, subscription))
    ).map((subscription) => subscription.provider),
    sidebarOpen
  );

  // One cadence for the renderer: the rail holds it too, so a popup remount
  // never restarts the five-minute timer and never re-requests.
  useEffect(() => holdUsageDashboardCadence(api), [api]);

  // A provider name or meter opens its own subscription usage: the name with
  // that provider's first window, a meter with its window selected.
  const quotaTrigger = (provider: string, window = '', account = '') => {
    if (!onOpenStats) return {};
    const open = () => {
      focusQuotaUsage({ provider, window, account });
      onOpenStats();
    };
    // What the click opens is read while the pointer is still on its way.
    const readAhead = () => prefetchQuotaUsage(api, { provider, window, account });
    return {
      role: 'button',
      tabIndex: 0,
      onMouseEnter: readAhead,
      onFocus: readAhead,
      onClick: open,
      onKeyDown: (event: KeyboardEvent<HTMLElement>) => {
        if (event.key !== 'Enter' && event.key !== ' ') return;
        event.preventDefault();
        open();
      },
    };
  };

  // A registered account's name opens that account's own usage chart; it is a
  // real button, so only the click and hover read-ahead come from the trigger.
  const accountTrigger = (provider: string, account: string) => {
    const { onMouseEnter, onFocus, onClick } = quotaTrigger(provider, '', account) as {
      onMouseEnter?(): void;
      onFocus?(): void;
      onClick?(): void;
    };
    return { onMouseEnter, onFocus, onClick };
  };

  const hidden = useMemo(() => new Set(hiddenRows), [hiddenRows]);
  // The quota windows of one provider row or one of its accounts, less the rows the user hid. The reset keys are taken
  // over every window, so a hidden row never shifts another's.
  const renderMeters = (windows: UsageRecord[], subscription: Subscription, account = '', resetRow?: UsageRecord) => {
    const { provider } = subscription;
    const windowKeys = usageResetWindowKeys(
      windows,
      resetRow ? usageResetRowProvider(resetRow, provider) : provider,
      resetRow ? usageResetRowAccount(resetRow) : account
    );
    return windows.map((window, index) => {
      if (hidden.has(usageRowKey(subscription.key, window))) return null;
      const percent = usedPercent(window);
      const resetAt = timestamp(window.resetAt);
      const windowKey = windowKeys[index];
      const resetPresentation = usageResetPresentation({
        percent,
        resetAt,
        refreshedAt: snapshot.refreshedAt,
        verificationFailed: resetAt !== null && failedWindowKeys.has(windowKey),
        verifying: resetAt !== null && verifyingWindowKeys.has(windowKey),
      });
      const effectivePercent = resetPresentation.percent;
      const displayedPercent = displayUsagePercent(effectivePercent);
      const tone = usageToneClass(effectivePercent);
      const resetSentence = resetPresentation.resetTextOverride === null ? resetText(window.resetAt) : '';
      return (
        <span
          className={`sidebar-usage-meter${tone}`}
          key={quotaWindowKey(window, index)}
          {...quotaTrigger(provider, String(window.label || ''), account)}
        >
          <small title={windowLabel(window)}>{windowLabel(window)}</small>
          <em title={resetSentence || undefined}>{resetPresentation.resetTextOverride ?? resetText(window.resetAt)}</em>
          <b>{displayedPercent === null ? '—' : `${displayedPercent}%`}</b>
          <i>
            <i style={{ width: `${effectivePercent ?? 0}%` }} />
          </i>
        </span>
      );
    });
  };

  const reset = useCodexResetCredit(api, dashboard, sidebarOpen);
  const clearReset = reset.clear;
  // Opening revalidates a stale snapshot only (fresh data inside the TTL paints
  // as-is, an in-flight request is shared) and reads ahead the subscription
  // usage ℹ️ opens on; closing clears the reset confirmation and notice.
  const statsAvailable = Boolean(onOpenStats);
  useEffect(() => {
    if (sidebarOpen) {
      void refreshUsageDashboard(api);
      if (statsAvailable) return prefetchQuotaUsage(api);
    } else {
      clearReset();
    }
    return undefined;
  }, [api, sidebarOpen, statsAvailable, clearReset]);
  const { creditSwitch, toggleCredits } = useCreditSwitch(api);
  const contentRef = useRef<HTMLDivElement>(null);
  useLayoutEffect(() => {
    const content = contentRef.current;
    if (awaitingFirstUsage || !content || typeof ResizeObserver === 'undefined') return undefined;
    const note = () => {
      if (content.offsetHeight > 0) drawnUsageHeight = content.offsetHeight;
    };
    note();
    const observer = new ResizeObserver(note);
    observer.observe(content);
    return () => observer.disconnect();
  }, [awaitingFirstUsage]);
  const rowGroups = usageRowGroups(dashboard, accountPools, subscriptions);
  return (
    <section
      className="sidebar-usage"
      aria-label={t('Usage')}
      style={
        drawnUsageHeight > 0
          ? ({ '--sidebar-usage-reserved-height': `${drawnUsageHeight}px` } as CSSProperties)
          : undefined
      }
    >
      {/* Same title-row grammar as the rail panels (Sessions/Projects…):
          36px header, 28px action boxes, 16px glyphs. */}
      <SideViewHeader className="sidebar-usage-heading session-panel-header">
        <SideViewTitle className="session-panel-title">{t('Usage')}</SideViewTitle>
        <div className="session-panel-header-actions">
          {onOpenStats && (
            <button
              type="button"
              className="session-panel-action sidebar-usage-stats"
              aria-label={t('Show usage')}
              data-tooltip={t('Show usage')}
              onClick={onOpenStats}
            >
              <Info size={16} aria-hidden="true" />
            </button>
          )}
          {/* Nothing to pin without a connected subscription. */}
          {onTogglePin && anyConnected && (
            <SidebarUsageMenu
              pinned={pinned}
              onTogglePin={onTogglePin}
              railBars={railBars}
              onRailBarsChange={onRailBarsChange}
              accountsExpanded={accountsExpanded}
              onAccountsExpandedChange={onAccountsExpandedChange}
              railSlots={railSlots}
              onRailSlotsChange={onRailSlotsChange}
              railPercent={railPercent}
              onRailPercentChange={onRailPercentChange}
              rowGroups={rowGroups.filter((group) => group.rows.length > 0)}
              hiddenRows={hidden}
              onToggleRow={onToggleRow}
            />
          )}
          <button
            type="button"
            className="session-panel-action sidebar-provider-add"
            aria-label={t('Connect provider')}
            data-tooltip={t('Connect provider')}
            disabled={!onAddProviders}
            onClick={onAddProviders}
          >
            <Plus size={16} aria-hidden="true" />
          </button>
        </div>
      </SideViewHeader>
      <PaneSurfaceGate ready={!awaitingFirstUsage} label={t('Loading usage…')}>
        <div className="sidebar-usage-content" ref={contentRef}>
          <div id="sidebar-usage-list" className="sidebar-usage-list" ref={reorder.listRef}>
            {/* Flat roster: header (icon · name · soonest reset) with
            EVERY quota window inline beneath — nothing left to drill into.
            Only connected providers are listed, so a row here always
            reads as connected and never as a first-load placeholder. */}
            {subscriptions.map((subscription) => {
              const row = subscriptionRow(dashboard, subscription);
              const windows = quotaWindows(row);
              const credits = creditsOf(row);
              const checking = row.status === 'checking';
              const pool = accountPools.get(subscription.provider);
              const inUse = (account: { id: string }) => Number(account.id === pool?.selectedId);
              const listedAccounts = [...expandableAccounts(pool)].sort((a, b) => inUse(b) - inUse(a));
              const emptyUsageLabel = checking ? t('Loading usage…') : t('No usage limits to show');
              return (
                <div
                  className="sidebar-usage-row"
                  key={subscription.key}
                  data-usage-provider={subscription.key}
                  aria-busy={checking}
                  {...reorder.blockProps(subscription.provider)}
                >
                  <span className="sidebar-usage-line" {...reorder.lineProps(subscription.provider)}>
                    <span className="sidebar-usage-provider-icon">
                      <ProviderIcon provider={subscription.provider} />
                    </span>
                    <b {...quotaTrigger(subscription.provider)}>{subscription.label}</b>
                    {listedAccounts.length > 0 && accountsExpanded && (
                      <small className="sidebar-usage-account-count">
                        {t('{{n}} accounts', { n: listedAccounts.length })}
                      </small>
                    )}
                    {supportsProviderAccounts(subscription.provider) && (
                      <ProviderAccountPicker
                        api={api}
                        provider={subscription.provider}
                        label={pickerLabel(pool, listedAccounts, accountsExpanded)}
                      />
                    )}
                    {windows.length === 0 && !checking && <small>{t('Connected')}</small>}
                  </span>
                  {listedAccounts.length > 0 && accountsExpanded ? (
                    listedAccounts.map((account) => {
                      const limitText = accountLimitText(account);
                      const selectedRow = account.id === pool?.selectedId ? row : undefined;
                      return (
                        <div className="sidebar-usage-account" key={account.id} data-usage-account={account.id}>
                          <span className="sidebar-usage-account-line">
                            <button
                              type="button"
                              className="sidebar-usage-account-name"
                              title={t('Open usage for {{name}}', { name: usageAccountName(account) })}
                              disabled={!onOpenStats}
                              {...accountTrigger(subscription.provider, account.id)}
                            >
                              {usageAccountName(account)}
                            </button>
                            {account.label.trim() && account.email.trim() && (
                              <small className="sidebar-usage-account-email" title={account.email.trim()}>
                                {account.email.trim()}
                              </small>
                            )}
                            {account.id === pool?.selectedId && (
                              <span className="sidebar-usage-account-inuse">{t('In use')}</span>
                            )}
                            {limitText && <small className="sidebar-usage-account-limit">{limitText}</small>}
                          </span>
                          <span className="sidebar-usage-meters">
                            {renderMeters(account.windows, subscription, account.id, selectedRow)}
                            {account.windows.length === 0 && (
                              <span className="sidebar-usage-meter sidebar-usage-meter-empty">
                                <small>{t('No usage limits to show')}</small>
                              </span>
                            )}
                          </span>
                        </div>
                      );
                    })
                  ) : (
                    <span className="sidebar-usage-meters">
                      {renderMeters(windows, subscription, '', row)}
                      {windows.length === 0 && (
                        <span className="sidebar-usage-meter sidebar-usage-meter-empty">
                          <small>{emptyUsageLabel}</small>
                        </span>
                      )}
                    </span>
                  )}
                  {credits && (
                    <CreditLine
                      credits={credits}
                      on={creditSwitch[subscription.provider] ?? row.useCredits === true}
                      exhausted={windows.some((window) => (usedPercent(window) ?? 0) >= 100)}
                      onToggle={(next) => void toggleCredits(subscription.provider, next)}
                    />
                  )}
                  {subscription.key === 'codex' && reset.offer && reset.count > 0 && (
                    <ResetCreditPanel
                      containerRef={reset.containerRef}
                      count={reset.count}
                      rows={reset.rows}
                      keys={reset.keys}
                      infoOpen={reset.infoOpen}
                      confirming={reset.confirming}
                      resetting={reset.resetting}
                      onToggleInfo={reset.toggleInfo}
                      onAsk={reset.ask}
                      onCancel={reset.cancel}
                      onConfirm={() => void reset.consume()}
                    />
                  )}
                </div>
              );
            })}
          </div>
          {/* Every provider comes back as a row, connected or not: no row at all is a read that failed. */}
          {rowsPresent && !anyConnected && (
            <div className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
              <span>{t('No usage limits to show')}</span>
              {onAddProviders && (
                <button type="button" className="mx-button is-md" onClick={onAddProviders}>
                  {t('Connect a provider')}
                </button>
              )}
            </div>
          )}
          {!rowsPresent && snapshot.status === 'unavailable' && (
            <div className="utility-dock-empty mx-empty-state" ref={emptyStateHost}>
              <span>{t("Couldn't load usage.")}</span>
            </div>
          )}
          {reset.notice && (
            <p className="sidebar-usage-reset-notice" role="status">
              {reset.notice}
            </p>
          )}
        </div>
      </PaneSurfaceGate>
    </section>
  );
}
