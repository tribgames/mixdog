import { useRef, useState } from 'react';
import { classes } from './classes';
import { type ControlNameProps, useControlName } from './field';
import './switch.css';

const isPromise = (answer: unknown): answer is PromiseLike<unknown> =>
  typeof (answer as PromiseLike<unknown> | undefined)?.then === 'function';

/** On or off, at once: what waits for a Save is a `Checkbox`. It shows `checked`, so what was refused cannot stay
 *  shown; the press shows ahead of it only for the promise `onChange` gives back. */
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
  /** False: a returned promise does not show the press ahead either (a question may still take it back). */
  optimistic?: boolean;
  /** Where it stands in its row; its look is its own. */
  className?: string;
  /** Give back the promise of the save: the press shows until it ends. One that ends on `true` (stored) before the value
   *  has come back shows it until `checked` is that value. */
  onChange(value: boolean): unknown;
}) {
  const [ahead, setAhead] = useState<{ value: boolean; stored?: boolean } | null>(null);
  const latest = useRef(0);
  if (ahead?.stored && ahead.value === checked) setAhead(null);
  const value = ahead ? ahead.value : checked;
  const saving = ahead !== null;
  const press = (next: boolean) => {
    if (disabled) return;
    const answer = onChange(next);
    const mine = ++latest.current;
    const shows = optimistic && isPromise(answer);
    setAhead(shows ? { value: next } : null);
    if (!shows) return;
    const ended = (stored: boolean) => {
      if (mine === latest.current) setAhead(stored ? { value: next, stored } : null);
    };
    void answer.then(
      (result) => ended(result === true),
      (reason) => {
        ended(false);
        throw reason;
      }
    );
  };
  return (
    <label className={classes('mixdog-settings__switch compact-switch', className)}>
      <input
        {...useControlName(named)}
        type="checkbox"
        role="switch"
        aria-checked={value}
        checked={value}
        // Off while it saves would lose the keyboard its place.
        disabled={disabled && !saving}
        aria-disabled={(disabled && saving) || undefined}
        onChange={(event) => press(event.currentTarget.checked)}
      />
      <span aria-hidden="true" />
    </label>
  );
}
