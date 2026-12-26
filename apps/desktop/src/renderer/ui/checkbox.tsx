import { type InputHTMLAttributes, useLayoutEffect, useRef } from 'react';
import './checkbox.css';

/** The app's checkbox: a native one in the app's look. Named by its `<label>` or an `aria-label`; hovering that label
 *  shows its hover too. */
export function Checkbox({
  checked,
  mixed = false,
  className,
  onChange,
  ...props
}: Omit<InputHTMLAttributes<HTMLInputElement>, 'type' | 'role' | 'checked' | 'onChange'> & {
  checked: boolean;
  /** Some, but not all, of what the box stands for is checked. */
  mixed?: boolean;
  onChange(checked: boolean, event: MouseEvent): void;
}) {
  const ref = useRef<HTMLInputElement>(null);
  const partial = mixed && !checked;
  // A press clears `indeterminate` in the browser, whatever the state then becomes.
  useLayoutEffect(() => {
    if (ref.current) ref.current.indeterminate = partial;
  }, [partial]);
  return (
    <input
      {...props}
      ref={ref}
      type="checkbox"
      className={className ? `mx-checkbox ${className}` : 'mx-checkbox'}
      checked={checked}
      onChange={(event) => {
        const next = event.currentTarget.checked;
        event.currentTarget.indeterminate = partial;
        onChange(next, event.nativeEvent as MouseEvent);
      }}
    />
  );
}
