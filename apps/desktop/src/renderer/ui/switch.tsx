import { useRef, useState } from 'react';
import { classes } from './classes';
import { type ControlNameProps, useControlName } from './field';
import './switch.css';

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
  /** Give back the promise of the save, ending once `checked` holds what was stored: the press shows until then. */
  onChange(value: boolean): unknown;
}) {
  const [ahead, setAhead] = useState<boolean | null>(null);
  const latest = useRef(0);
  const value = ahead ?? checked;
  const saving = ahead !== null;
  const press = (next: boolean) => {
    if (disabled) return;
    const answer = onChange(next);
    const mine = ++latest.current;
    const shows = optimistic && isPromise(answer);
    setAhead(shows ? next : null);
    if (!shows) return;
    const ended = () => {
      if (mine === latest.current) setAhead(null);
    };
    void answer.then(ended, (reason) => {
      ended();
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
        aria-disabled={(disabled && saving) || undefined}
        onChange={(event) => press(event.currentTarget.checked)}
      />
      <span aria-hidden="true" />
    </label>
  );
}
