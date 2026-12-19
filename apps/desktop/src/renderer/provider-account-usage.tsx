import { type CSSProperties, type TouchEvent, useRef, useState } from 'react';
import { t } from './i18n';
import type { resolveAccountUsage } from './provider-account-pool';
import { displayUsagePercent, usageToneClass } from './usage-percent';
import { usageResetPresentation } from './usage-reset-time';
import { usageResetShortText, usageResetText, usageTimestamp, usageWindowLabel } from './usage-window-text';

const capText = (cap: number) => (cap < 100 ? t('Max {{percent}}%', { percent: cap }) : t('No cap'));
const MIN_USAGE_CAP = 10;
const TOUCH_SLOP = 8;

type Point = { x: number; y: number };

/** Whether a touch that pressed the slider at `start` and is now at `point` moves the cap: once it has travelled the
 *  slop more across than down. A press that travels down first is the page's scroll; `null` while it has not
 *  travelled far enough to tell. */
export function touchMovesCap(start: Point, point: Point): boolean | null {
  const across = Math.abs(point.x - start.x);
  const down = Math.abs(point.y - start.y);
  if (across >= TOUCH_SLOP && across > down) return true;
  if (down >= TOUCH_SLOP) return false;
  return null;
}

/** One row per quota window the account carries, in the sidebar usage flyout's
 *  grammar: label | meter | percent | short reset time. With `onCap`, each meter
 *  with a percentage carries the account's one usage-cap handle (10% steps; the
 *  far right is no cap): dragging any of them moves them all. */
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
  const [draft, setDraft] = useState<number | null>(null);
  const shownCap = draft ?? cap ?? 100;
  const commitCap = () => {
    if (draft === null) return;
    setDraft(null);
    if (draft !== (cap ?? 100)) onCap?.(draft < 100 ? draft : null);
  };
  // The native range takes every touch point as a value, a scroll's too; the last touch is held until a mouse or a
  // key takes over, as a tap's value arrives after its touchend.
  const touch = useRef<(Point & { moves: boolean | null }) | null>(null);
  const pressTouch = (event: TouchEvent<HTMLInputElement>) => {
    const finger = event.touches.length === 1 ? event.touches[0] : undefined;
    touch.current = finger ? { x: finger.clientX, y: finger.clientY, moves: null } : { x: 0, y: 0, moves: false };
  };
  const moveTouch = (event: TouchEvent<HTMLInputElement>) => {
    const press = touch.current;
    if (!press || press.moves !== null) return;
    const finger = event.touches.length === 1 ? event.touches[0] : undefined;
    press.moves = finger ? touchMovesCap(press, { x: finger.clientX, y: finger.clientY }) : false;
  };
  // A touch the page took for its scroll keeps none of the values it passed over.
  const cancelTouch = () => {
    if (!touch.current) return;
    touch.current.moves = false;
    setDraft(null);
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
                {/* From 0, so the thumb sits at the cap's share of the meter; the least cap stays 10%. */}
                <input
                  type="range"
                  min={0}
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
                  aria-valuemin={MIN_USAGE_CAP}
                  aria-valuetext={capText(shownCap)}
                  onChange={(event) => {
                    if (touch.current && touch.current.moves !== true) return;
                    setDraft(Math.max(MIN_USAGE_CAP, Math.round(Number(event.currentTarget.value) / 10) * 10));
                  }}
                  onTouchStart={pressTouch}
                  onTouchMove={moveTouch}
                  onPointerDown={(event) => {
                    if (event.pointerType !== 'touch') touch.current = null;
                  }}
                  onPointerCancel={cancelTouch}
                  onTouchCancel={cancelTouch}
                  onKeyDown={() => {
                    touch.current = null;
                  }}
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
