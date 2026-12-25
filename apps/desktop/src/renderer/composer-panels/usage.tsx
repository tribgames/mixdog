import { ChartPie } from 'lucide-react';
import { Fragment, useLayoutEffect, useRef } from 'react';
import { useComposerElementActions } from '../composer-element-actions';
import {
  costReadoutItem,
  FittedReadout,
  liveTokensPerSecond,
  readoutVariants,
  sameLiveSample,
  sessionUsageTotals,
  usageReadoutParts,
} from '../composer-usage-readout';
import { usageSlice, usePaneSlice, usePaneSpinner } from '../desktop-snapshot-store';
import { t } from '../i18n';
import { IslandPanelFoot, IslandPanelHead } from '../IslandPanelFoot';
import { ProviderIcon } from '../provider-display';
import { useClockForNext } from '../use-clock';
import { type ModelInUse, type ProviderLimit, type ProviderUsage, useProviderUsages } from '../use-provider-usage';
import { usageMoney } from '../usage-format';
import { subscriptionOf } from '../usage-pin-entries';
import { nextUsageResetTextAt } from '../usage-reset-time';
import { focusQuotaUsage, useUsageSurfaceMode } from '../usage-surface-mode';
import { usageResetText } from '../usage-window-text';
import { useWholeRowList } from '../whole-row-list';
import type { ComposerPanelProps } from './contract';
import './usage.css';

/** When a passed reset is still to be read again, its time is no longer told. */
const resetOf = ({ resetAt, resetOverride }: ProviderLimit): number | null =>
  resetOverride === null && resetAt !== null ? resetAt : null;

function LimitRow({ usage, limit, onOpen }: { usage: ProviderUsage; limit: ProviderLimit; onOpen?(): void }) {
  const used = limit.percent !== null;
  const reset = usageResetText(resetOf(limit));
  const className = 'schedules-row workflows-agent-summary-row agent-pool-row composer-usage-limit';
  const cells = (
    <>
      <b className="agent-pool-name">{limit.name}</b>
      <span className={`composer-usage-limit-meter${limit.tone}`} hidden={!used} aria-hidden="true">
        <i style={{ width: `${limit.percent ?? 0}%` }} />
      </span>
      <span className="agent-activity-status">
        {reset && <span className="agent-row-steps">{reset}</span>}
        {reset && used && (
          <span className="agent-row-meta-sep" aria-hidden="true">
            ·
          </span>
        )}
        {used && (
          <span className={`agent-row-steps composer-usage-limit-share${limit.tone}`} data-active="true">
            {limit.share}
          </span>
        )}
      </span>
    </>
  );
  const name = [`${usage.label} ${limit.name}`, used ? limit.share : '', reset].filter(Boolean).join(', ');
  return (
    <div className="composer-island-agent-item">
      {onOpen ? (
        <button type="button" className={className} aria-label={name} onClick={onOpen}>
          {cells}
        </button>
      ) : (
        <div className={className}>{cells}</div>
      )}
    </div>
  );
}

function LimitList({
  element,
  usages,
  inUse,
  close,
}: Pick<ComposerPanelProps, 'element' | 'inUse' | 'close'> & { usages: ProviderUsage[] }) {
  const actions = useComposerElementActions();
  const list = useRef<HTMLDivElement>(null);
  useWholeRowList(list);
  const resets = usages.flatMap(({ limits }) => limits.map(resetOf)).filter((at) => at !== null);
  useClockForNext(true, (clock) => {
    const next = resets.map((at) => nextUsageResetTextAt(at, clock)).filter((at) => at !== null);
    return next.length > 0 ? Math.min(...next) : null;
  });
  const meant = usages.some(({ subscription }) => `usage:${subscription}` === element) ? element.slice(6) : '';
  useLayoutEffect(() => {
    const rows = list.current;
    const head = meant && rows?.querySelector<HTMLElement>(`[data-subscription="${meant}"]`);
    if (rows && head) rows.scrollTop = head.offsetTop - (rows.firstElementChild as HTMLElement).offsetTop;
  }, [meant]);
  const open = (usage: ProviderUsage, limit: ProviderLimit) => {
    close();
    focusQuotaUsage({
      provider: usage.provider,
      window: String(limit.window.label || ''),
      account: pinnedAccount(inUse, usage),
    });
    actions?.openUsage();
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: a fieldset's default border and padding would change the list.
    <div
      ref={list}
      className="composer-island-pbody composer-island-jobs composer-island-agents schedules-list agent-pool-list composer-usage-limits"
      role="group"
      aria-label={t('Usage limits')}
    >
      {usages.map((usage) => (
        <Fragment key={usage.subscription}>
          <div className="composer-island-agent-group" data-subscription={usage.subscription}>
            <div className="composer-island-agent-fold composer-usage-provider">
              <ProviderIcon provider={usage.provider} width={14} height={14} />
              <span className="composer-island-agent-fold-name">{usage.label}</span>
            </div>
          </div>
          {usage.limits.map((limit) => (
            <LimitRow
              key={limit.id}
              usage={usage}
              limit={limit}
              onOpen={actions ? () => open(usage, limit) : undefined}
            />
          ))}
        </Fragment>
      ))}
    </div>
  );
}

/** The account the route is pinned to, whose limits its own provider's rows show; '' for the selected one. */
function pinnedAccount({ provider, account }: ModelInUse, usage: ProviderUsage): string {
  return (subscriptionOf(provider)?.key === usage.subscription && account) || '';
}

/** What the conversation has used so far, as its readouts tell it. */
function SessionUsage({ sessionId, close }: Pick<ComposerPanelProps, 'sessionId' | 'close'>) {
  const actions = useComposerElementActions();
  const [, chooseMode] = useUsageSurfaceMode(false);
  const { stats } = usePaneSlice(sessionId, usageSlice);
  const speed = liveTokensPerSecond(usePaneSpinner(sessionId, undefined, sameLiveSample));
  const usd = Number(stats?.costUsd);
  const cost = usd > 0 ? costReadoutItem(usageMoney(usd)) : null;
  const variants = readoutVariants(
    // The amount alone, in every form; its tooltip names it.
    { ...usageReadoutParts(sessionUsageTotals(stats), speed), cost: cost && { ...cost, word: cost.text } },
    ['speed', 'total', 'hit', 'cost'],
    ['total', 'speed', 'hit', 'cost']
  );
  if (variants.length === 0) return null;
  const open = () => {
    close();
    chooseMode('tokens');
    actions?.openUsage();
  };
  return (
    <IslandPanelFoot>
      <FittedReadout
        variants={variants}
        title={actions ? t('Open usage') : t('Usage')}
        className="composer-island-summary"
        onClick={actions ? open : undefined}
      />
    </IslandPanelFoot>
  );
}

/** The limits of every provider the Usage page shows, over what this conversation has used. */
export default function UsagePanel({ element, sessionId, inUse, close }: ComposerPanelProps) {
  const usages = useProviderUsages(inUse);
  return (
    <>
      <IslandPanelHead
        chip={
          <>
            <ChartPie size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Usage')}
          </>
        }
        onClose={close}
      />
      {usages.length > 0 && <LimitList element={element} usages={usages} inUse={inUse} close={close} />}
      <SessionUsage sessionId={sessionId} close={close} />
    </>
  );
}
