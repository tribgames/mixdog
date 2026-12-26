import { type InputHTMLAttributes, type ReactNode, useId } from 'react';
import { classes } from './classes';
import { type ControlNameProps, OwnLabel, useControlName } from './field';
import './choice.css';

/** One round choice of a group sharing a `name`: a native one in the app's look, named by the `<label>` around it or by
 *  `label`. A plain list of choices is a `RadioGroup`. */
export function Radio({
  checked,
  onChange,
  label,
  invalid,
  ...props
}: Omit<
  InputHTMLAttributes<HTMLInputElement>,
  'type' | 'className' | 'style' | 'checked' | 'onChange' | 'aria-label'
> & {
  name: string;
  checked: boolean;
  onChange(): void;
  label?: string;
  invalid?: boolean;
}) {
  return (
    <input
      {...props}
      type="radio"
      className="mx-radio"
      aria-label={label}
      aria-invalid={invalid || undefined}
      checked={checked}
      onChange={onChange}
    />
  );
}

/** A checkbox or a radio with its words at its side, pressed anywhere on the line. */
export function Choice({
  control,
  description,
  children,
}: {
  /** The `Checkbox` or `Radio`. */
  control: ReactNode;
  description?: ReactNode;
  children: ReactNode;
}) {
  return (
    // biome-ignore lint/a11y/noLabelWithoutControl: the control is passed in
    <label className="mx-choice">
      <OwnLabel>{control}</OwnLabel>
      <span className="mx-choice-copy">
        <span>{children}</span>
        {description && <small>{description}</small>}
      </span>
    </label>
  );
}

/** One choice out of a few that need their words read; two to four short ones are a `Segmented`, many are a `Select`. */
export function RadioGroup<T extends string>({
  value,
  options,
  onChange,
  row = false,
  disabled,
  ...named
}: ControlNameProps & {
  value: T;
  options: ReadonlyArray<{ value: T; label: string; description?: ReactNode; disabled?: boolean }>;
  onChange(value: T): void;
  /** Side by side instead of under one another. */
  row?: boolean;
  disabled?: boolean;
}) {
  const group = useId();
  const name = useControlName(named);
  return (
    <div {...name} className={classes('mx-choices', row && 'is-row')} role="radiogroup">
      {options.map((option) => (
        <Choice
          key={option.value}
          description={option.description}
          control={
            <Radio
              name={group}
              value={option.value}
              checked={option.value === value}
              disabled={disabled || option.disabled}
              invalid={name['aria-invalid']}
              onChange={() => onChange(option.value)}
            />
          }
        >
          {option.label}
        </Choice>
      ))}
    </div>
  );
}
