import { type InputHTMLAttributes, type Ref, useImperativeHandle, useLayoutEffect, useRef } from 'react';
import { type ControlNameProps, useControlName } from './field';
import './checkbox.css';

type Decided =
  | 'type'
  | 'role'
  | 'className'
  | 'style'
  | 'checked'
  | 'onChange'
  | 'aria-label'
  | 'aria-invalid'
  | 'aria-describedby';

/** One of several, or a yes that waits for a Save; what counts at once is a `Switch`. A native box in the app's look,
 *  named by its `Choice`, its `<label>` (hovering that shows its hover too), the `Row` around it or `label`. With
 *  `aria-disabled` it shows no box and takes no press, but the keyboard still comes by its name and its reason. */
export function Checkbox({
  checked,
  mixed = false,
  onChange,
  label,
  invalid,
  id,
  ref,
  ...props
}: ControlNameProps &
  Omit<InputHTMLAttributes<HTMLInputElement>, Decided | keyof ControlNameProps> & {
    checked: boolean;
    /** Some, but not all, of what the box stands for is checked. */
    mixed?: boolean;
    onChange(checked: boolean, event: MouseEvent): void;
    ref?: Ref<HTMLInputElement>;
  }) {
  const box = useRef<HTMLInputElement>(null);
  useImperativeHandle(ref, () => box.current as HTMLInputElement, []);
  const name = useControlName({ label, invalid, id }, box);
  const partial = mixed && !checked;
  const locked = props['aria-disabled'] === true || props['aria-disabled'] === 'true';
  // A press clears `indeterminate` in the browser, whatever the state then becomes.
  useLayoutEffect(() => {
    if (box.current) box.current.indeterminate = partial;
  }, [partial]);
  return (
    <input
      {...props}
      {...name}
      aria-label={name['aria-label'] || undefined}
      ref={box}
      type="checkbox"
      className="mx-checkbox"
      checked={checked}
      onChange={(event) => {
        const next = event.currentTarget.checked;
        event.currentTarget.indeterminate = partial;
        if (!locked) onChange(next, event.nativeEvent as MouseEvent);
      }}
    />
  );
}
