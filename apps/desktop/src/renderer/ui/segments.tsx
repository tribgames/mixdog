import type { KeyboardEvent, ReactNode, Ref } from 'react';
import { classes } from './classes';
import { type ControlNameProps, type ControlSize, useControlName } from './field';
import './segments.css';

const STEPS: Record<string, 1 | -1> = { ArrowRight: 1, ArrowDown: 1, ArrowLeft: -1, ArrowUp: -1 };

/** The arrows choose along a row of buttons, one of which is in the tab order. */
function chooseByArrow(event: KeyboardEvent<HTMLElement>): void {
  const step = STEPS[event.key];
  if (!step || event.altKey || event.ctrlKey || event.metaKey) return;
  const all = [...event.currentTarget.querySelectorAll<HTMLButtonElement>('button:not(:disabled)')];
  const at = all.indexOf(event.target as HTMLButtonElement);
  if (at < 0) return;
  event.preventDefault();
  const sideways = event.key === 'ArrowRight' || event.key === 'ArrowLeft';
  const turned = sideways && getComputedStyle(event.currentTarget).direction === 'rtl';
  const next = all[(at + (turned ? -step : step) + all.length) % all.length];
  next.focus();
  next.click();
}

/** The one of a row that takes the Tab: the chosen one, or the first where the chosen one is off or not among them. */
function tabStop<Entry extends { disabled?: boolean }>(
  entries: readonly Entry[],
  chosen: (entry: Entry) => boolean
): Entry | undefined {
  const live = entries.filter((entry) => !entry.disabled);
  return live.find(chosen) ?? live[0];
}

/** One of two to four short choices, all in sight. */
export function Segmented<T extends string>({
  value,
  options,
  onChange,
  size,
  fill = false,
  disabled,
  ...named
}: ControlNameProps & {
  value: T;
  options: ReadonlyArray<{ value: T; label: string; icon?: ReactNode; disabled?: boolean }>;
  onChange(value: T): void;
  size?: ControlSize;
  /** As wide as the room it is given. */
  fill?: boolean;
  disabled?: boolean;
}) {
  const name = useControlName(named);
  const stop = tabStop(options, (option) => option.value === value);
  return (
    <div
      {...name}
      className={classes('mx-segments', size === 'sm' && 'is-sm', fill && 'is-fill')}
      role="radiogroup"
      onKeyDown={chooseByArrow}
    >
      {options.map((option) => (
        // biome-ignore lint/a11y/useSemanticElements: a native radio cannot hold the segment's face
        <button
          key={option.value}
          type="button"
          role="radio"
          aria-checked={option.value === value}
          tabIndex={option === stop ? 0 : -1}
          data-value={option.value}
          disabled={disabled || option.disabled}
          onClick={() => option.value !== value && onChange(option.value)}
        >
          {option.icon}
          <span>{option.label}</span>
        </button>
      ))}
    </div>
  );
}

/** Pages of one place. `label` names the row of them. */
export function Tabs<T extends string>({
  items,
  value,
  onChange,
  label,
  size,
  className,
  tabClassName,
  listRef,
}: {
  items: ReadonlyArray<{ id: T; label: ReactNode; badge?: ReactNode; disabled?: boolean }>;
  value: T;
  onChange(value: T): void;
  label?: string;
  size?: ControlSize;
  className?: string;
  /** The screen draws its tabs itself; without it they wear the app's look. */
  tabClassName?: string;
  listRef?: Ref<HTMLDivElement>;
}) {
  const stop = tabStop(items, (item) => item.id === value);
  return (
    <div
      ref={listRef}
      className={classes(tabClassName ? 'mx-tabs' : 'mx-tabs is-set', size === 'sm' && 'is-sm', className)}
      role="tablist"
      aria-label={label}
      onKeyDown={chooseByArrow}
    >
      {items.map((item) => (
        <button
          key={item.id}
          type="button"
          role="tab"
          aria-selected={item.id === value}
          tabIndex={item === stop ? 0 : -1}
          disabled={item.disabled}
          className={classes('mx-tab', tabClassName, item.id === value && 'is-active')}
          onClick={() => onChange(item.id)}
        >
          {item.label}
          {item.badge}
        </button>
      ))}
    </div>
  );
}
