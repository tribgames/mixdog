import { useEffect, useState } from 'react';
import { classes } from './classes';
import { type ControlNameProps, useControlName } from './field';
import './switch.css';

/** On or off, at once: what waits for a Save is a `Checkbox`. */
export function Switch({
  checked,
  disabled,
  optimistic = true,
  className,
  onChange,
  ...named
}: ControlNameProps & {
  checked: boolean;
  disabled?: boolean;
  /** Shows the press before the stored value follows it. */
  optimistic?: boolean;
  /** Where it stands in its row; its look is its own. */
  className?: string;
  onChange(value: boolean): void;
}) {
  const [override, setOverride] = useState<boolean | null>(null);
  useEffect(() => {
    setOverride((current) => (!optimistic || current === null || current === checked ? null : current));
  }, [checked, optimistic]);
  const value = optimistic ? (override ?? checked) : checked;
  const blocked = disabled === true && (!optimistic || override === null);
  return (
    <label className={classes('mixdog-settings__switch compact-switch', className)}>
      <input
        {...useControlName(named)}
        type="checkbox"
        role="switch"
        aria-checked={value}
        checked={value}
        disabled={blocked}
        onChange={(event) => {
          if (blocked) return;
          const next = event.currentTarget.checked;
          if (optimistic) setOverride(next);
          onChange(next);
        }}
      />
      <span aria-hidden="true" />
    </label>
  );
}
