import { Info, Plus } from 'lucide-react';
import { SidebarUsageMenu } from './SidebarUsageMenu';
import { useEffect, useState, useSyncExternalStore, type KeyboardEvent, type RefObject } from 'react';
import { invalidateSidebarReferenceForMutation } from './sidebar-reference-cache';
import { showErrorToast } from './desktop-toasts';

import { PaneSurfaceGate } from './PaneSurfaceGate';
import { InitialSurface } from './InitialSurface';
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
import { usageMoneyIn } from './usage-format';
import { usageResetPresentation } from './usage-reset-time';
import {
  usageResetSchedule as resetSchedule,
  usageResetText as resetText,
  usageTimestamp as timestamp,
  usageWindowLabel as windowLabel,
} from './usage-window-text';
import { useUsageResetVerification } from './use-usage-reset-verification';
import { ProviderAccountPicker } from './ProviderAccountPicker';
import { focusQuotaUsage } from './usage-surface-mode';
import { prefetchQuotaUsage } from './quota-usage-cache';
import { SUBSCRIPTIONS } from './subscription-providers';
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
import { expandableAccounts, useUsageAccountPools, type UsageAccount } from './usage-account-pools';
import { useCodexResetCredit } from './use-codex-reset-credit';
import { PeakBadge } from './PeakBadge';
import type { StepFunPeakStatus } from '../shared/stepfun-peak';

export { usagePinEntries, type UsageRailBars, type UsageRailSlots } from './usage-pin-entries';

function quotaWindowKey(window: UsageRecord, index: number): string {
  return String(window.id || window.window || window.period || window.label || `window:${index}`);
}

function subscriptionConnected(row: UsageRecord): boolean {
  return row.authenticated === true || quotaWindows(row).length > 0 || stepfunReading(row);
}

function stepfunUnavailable(row: UsageRecord): boolean {
  return row.id === 'stepfun' && String(row.status || '').toLowerCase() === 'unavailable';
}

function stepfunBalance(row: UsageRecord): string | null {
  if (row.id !== 'stepfun' || stepfunUnavailable(row)) return null;
  if (row.currency === 'CNY') return number(row.remainingAmount) === null ? null : usageMoneyIn(row.remainingAmount, 'CNY');
  return number(row.remainingUsd) === null ? null : usageMoneyIn(row.remainingUsd, 'USD');
}

function stepfunReading(row: UsageRecord): boolean {
  return stepfunUnavailable(row) || stepfunBalance(row) !== null;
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

const MONEY = { minimumFractionDigits: 2, maximumFractionDigits: 2 };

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
      <button
        type="button"
        role="switch"
        className="sidebar-usage-credit-switch"
        aria-checked={on}
        aria-label={t('Use credits')}
        onClick={() => onToggle(!on)}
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
  const anyConnected = SUBSCRIPTIONS.some((subscription) =>
    subscriptionConnected(subscriptionRow(dashboard, subscription))
  );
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
        subscription.provider.endsWith('-oauth') && subscriptionConnected(subscriptionRow(dashboard, subscription))
    ).map((subscription) => subscription.provider),
    sidebarOpen
  );

  // One cadence for the renderer: the rail holds it too, so a popup remount
  // never restarts the five-minute timer and never re-requests.
  useEffect(() => holdUsageDashboardCadence(api), [api]);

  // A provider name or meter opens its own subscription usage, except StepFun's API quota, which has no history view.
  const quotaTrigger = (provider: string, window = '', account = '') => {
    if (provider === 'stepfun' || !onOpenStats) return {};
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

  // The quota windows of one provider row or one of its accounts.
  const renderMeters = (windows: UsageRecord[], provider: string, account = '', resetRow?: UsageRecord) => {
    const windowKeys = usageResetWindowKeys(
      windows,
      resetRow ? usageResetRowProvider(resetRow, provider) : provider,
      resetRow ? usageResetRowAccount(resetRow) : account
    );
    return windows.map((window, index) => {
      const percent = usedPercent(window);
      const resetAt = timestamp(window.resetAt);
      const expiry = timestamp(window.expiresAt) === null ? '' : resetExpiryText(window.expiresAt);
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
      const resetTiming = resetPresentation.resetTextOverride ?? resetText(window.resetAt);
      const timing = [resetTiming, expiry].filter(Boolean).join(' · ');
      const timingTitle = [resetSentence, expiry].filter(Boolean).join(' · ');
      return (
        <span
          className={`sidebar-usage-meter${tone}`}
          key={quotaWindowKey(window, index)}
          {...quotaTrigger(provider, String(window.label || ''), account)}
        >
          <small title={windowLabel(window)}>{windowLabel(window)}</small>
          <em title={timingTitle || undefined}>{timing}</em>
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
  return (
    <section className="sidebar-usage" aria-label={t('Usage')}>
      {/* Same title-row grammar as the rail panels (Sessions/Projects…):
          36px header, 28px action boxes, 16px glyphs. */}
      <header className="sidebar-usage-heading session-panel-header">
        <span className="session-panel-title">{t('Usage')}</span>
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
      </header>
      <PaneSurfaceGate ready={!awaitingFirstUsage} label={t('Loading usage…')} fallback={<InitialSurface />}>
        <div className="sidebar-usage-content">
          <div id="sidebar-usage-list" className="sidebar-usage-list">
            {/* Flat roster: header (icon · name · soonest reset) with
            EVERY quota window inline beneath — nothing left to drill into. */}
            {SUBSCRIPTIONS.map((subscription) => {
              const row = subscriptionRow(dashboard, subscription);
              const windows = quotaWindows(row);
              const credits = creditsOf(row);
              const checking = row.status === 'checking';
              const pool = accountPools.get(subscription.provider);
              const listedAccounts = expandableAccounts(pool);
              const unavailable = subscription.provider === 'stepfun' && stepfunUnavailable(row);
              const balance = subscription.provider === 'stepfun' ? stepfunBalance(row) : null;
              let emptyUsageLabel = checking ? t('Loading usage…') : t('No usage limits to show');
              if (!checking && unavailable) emptyUsageLabel = String(row.detail || '') || t('Unavailable');
              else if (!checking && balance !== null) emptyUsageLabel = balance;
              // Only connected providers are listed, so a row here always
              // reads as connected and never as a first-load placeholder.
              if (!subscriptionConnected(row)) return null;
              return (
                <div
                  className="sidebar-usage-row"
                  key={subscription.key}
                  data-usage-provider={subscription.key}
                  aria-busy={checking}
                >
                  <span className="sidebar-usage-line">
                    <span className="sidebar-usage-provider-icon">
                      <ProviderIcon provider={subscription.provider} />
                    </span>
                    <b {...quotaTrigger(subscription.provider)}>{subscription.label}</b>
                    {Boolean(row.peak) && (
                      <PeakBadge
                        status={row.peak as StepFunPeakStatus}
                        className="sidebar-usage-peak-badge"
                        activeOnly
                      />
                    )}
                    {listedAccounts.length > 0 && accountsExpanded && (
                      <small className="sidebar-usage-account-count">
                        {t('{{n}} accounts', { n: listedAccounts.length })}
                      </small>
                    )}
                    {subscription.provider.endsWith('-oauth') && (
                      <ProviderAccountPicker
                        api={api}
                        provider={subscription.provider}
                        label={
                          listedAccounts.length > 0 && !accountsExpanded
                            ? t('{{name}} · {{n}} accounts', {
                                name: usageAccountName(
                                  listedAccounts.find((account) => account.id === pool?.selectedId) ?? listedAccounts[0]
                                ),
                                n: listedAccounts.length,
                              })
                            : undefined
                        }
                      />
                    )}
                    {windows.length === 0 && !checking && <small>{unavailable ? t('Unavailable') : t('Connected')}</small>}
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
                            {renderMeters(account.windows, subscription.provider, account.id, selectedRow)}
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
                      {renderMeters(windows, subscription.provider, '', row)}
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
            <div className="utility-dock-empty mx-empty-state">
              <span>{t('No usage limits to show')}</span>
              {onAddProviders && (
                <button type="button" className="mx-button is-md" onClick={onAddProviders}>
                  {t('Connect a provider')}
                </button>
              )}
            </div>
          )}
          {!rowsPresent && snapshot.status === 'unavailable' && (
            <div className="utility-dock-empty mx-empty-state">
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
