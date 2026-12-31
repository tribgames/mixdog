import type { CSSProperties } from 'react';
import { t } from './i18n';
import { OpenSelect } from './OpenSelect';
import type { resolveAccountUsage } from './provider-account-pool';
import { displayUsagePercent, usageToneClass } from './usage-percent';
import { usageResetPresentation } from './usage-reset-time';
import { usageResetShortText, usageResetText, usageTimestamp, usageWindowLabel } from './usage-window-text';

const capText = (cap: number) => (cap < 100 ? t('Max {{percent}}%', { percent: cap }) : t('No cap'));
/** The cap's choices: no cap, then 90% down to the least cap, 10%, in 10% steps. */
const CAP_STEPS = [100, 90, 80, 70, 60, 50, 40, 30, 20, 10];

/** One row per quota window the account carries, in the sidebar usage flyout's
 *  grammar: label | meter | percent | short reset time. The meters only read;
 *  with `onCap`, one usage-cap dropdown under them sets the account's cap
 *  (10% steps, or no cap), and each meter hatches the share past it. */
export function AccountUsage({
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
  const shownCap = cap ?? 100;
  const measured = windows.some((window) => typeof window.usedPct === 'number');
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
        const capped = Boolean(onCap) && used !== null && shownCap < 100;
        const atCap = capped && (used ?? 0) >= shownCap;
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
            <i style={capped ? ({ '--cap': shownCap } as CSSProperties) : undefined}>
              <i style={{ width: `${percent ?? 0}%` }} />
              {capped && <i className="provider-account-cap-unused" />}
            </i>
            <b>{displayed === null ? '—' : `${displayed}%`}</b>
          </span>
        );
      })}
      {onCap && measured && (
        <div className="provider-account-cap">
          <small>{t('Usage cap')}</small>
          <OpenSelect
            className="mx-select-field provider-account-cap-select"
            ariaLabel={t('{{name}} usage cap', { name })}
            value={String(shownCap)}
            options={CAP_STEPS.map((step) => ({ value: String(step), label: capText(step) }))}
            disabled={disabled}
            onChange={(value) => {
              const next = Number(value);
              if (next !== shownCap) onCap(next < 100 ? next : null);
            }}
          />
        </div>
      )}
    </div>
  );
}
