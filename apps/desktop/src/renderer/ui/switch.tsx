import { useEffect, useState } from 'react';
import { classes } from './classes';
import { type ControlNameProps, useControlName } from './field';
import './switch.css';

/** How long a save that worked is waited for in `checked`: a page reads its settings again within this. */
const FOLLOWS_MS = 5_000;

const isPromise = (answer: unknown): answer is PromiseLike<unknown> =>
  typeof (answer as PromiseLike<unknown> | undefined)?.then === 'function';

/** On or off, at once: what waits for a Save is a `Checkbox`. It shows `checked`, so what was refused cannot stay
 *  shown; the press shows ahead of it only while the promise `onChange` gives back runs. */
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
  /** Give back the save's promise: the press shows while it runs and no second one is taken. Rejected, or settled with
   *  nothing or false, `checked` shows again; settled with anything else it is waited for a moment. */
  onChange(value: boolean): unknown;
}) {
  const [ahead, setAhead] = useState<{ value: boolean; saving: boolean } | null>(null);
  useEffect(() => {
    if (!ahead || ahead.saving) return undefined;
    const follow = setTimeout(() => setAhead(null), ahead.value === checked ? 0 : FOLLOWS_MS);
    return () => clearTimeout(follow);
  }, [checked, ahead]);
  const value = ahead?.value ?? checked;
  const saving = ahead?.saving === true;
  const press = (next: boolean) => {
    if (saving) return;
    const answer = onChange(next);
    if (!optimistic || !isPromise(answer)) return;
    setAhead({ value: next, saving: true });
    const settle = (applied: unknown) => setAhead(applied ? { value: next, saving: false } : null);
    void answer.then(settle, (reason) => {
      settle(false);
      throw reason;
    });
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
        aria-disabled={saving || undefined}
        onChange={(event) => press(event.currentTarget.checked)}
      />
      <span aria-hidden="true" />
    </label>
  );
}
