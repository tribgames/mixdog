import type { ButtonHTMLAttributes, CSSProperties, ReactNode, Ref } from 'react';

import { MxIcon } from '../MxIcon';
import { OpenSelect, type OpenSelectOption, type OpenSelectProps } from '../OpenSelect';
import { classes } from './classes';
import { type ControlNameProps, type ControlSize, useControlName, useOwned } from './field';
import './select.css';

const pickClass = (size?: ControlSize) => classes('mx-field mx-pick', size === 'sm' && 'is-sm');

/** One choice out of a list, in the app's own popover (a sheet on a phone). Never the browser's `<select>`. */
export function Select<T extends string = string>({
  options,
  value,
  onChange,
  label,
  invalid,
  id,
  size,
  width,
  align,
  ...props
}: ControlNameProps &
  Pick<
    OpenSelectProps,
    | 'defaultValue'
    | 'name'
    | 'required'
    | 'disabled'
    | 'placeholder'
    | 'displayValue'
    | 'tooltip'
    | 'leading'
    | 'trailing'
    | 'menuMinWidth'
    | 'align'
    | 'tiles'
    | 'multiple'
    | 'values'
    | 'footer'
  > & {
    options: ReadonlyArray<OpenSelectOption & { value: T }>;
    value?: T;
    onChange?(value: T): void;
    size?: ControlSize;
    /** In px, more for a choice that needs it; the room it is given when left out. */
    width?: number;
  }) {
  const name = useControlName({ label, invalid, id });
  const owned = useOwned();
  return (
    <span
      className={classes('mx-pick-room', Boolean(width) && 'is-own')}
      style={width ? ({ '--own': `${width}px` } as CSSProperties) : undefined}
    >
      <OpenSelect
        {...props}
        // A row's select ends at the row's edge, so a wider list grows to the left.
        align={align ?? (owned ? 'end' : 'start')}
        className={pickClass(size)}
        id={name.id}
        ariaLabel={name['aria-label']}
        invalid={name['aria-invalid']}
        describedBy={name['aria-describedby']}
        options={options}
        value={value}
        onChange={onChange as ((value: string) => void) | undefined}
      />
    </span>
  );
}

/** A select's trigger for a picker with a panel of its own (a model catalog, a date range): the panel and the keys in it
 *  are the picker's. */
export function PickerTrigger({
  label,
  invalid,
  id,
  size,
  open,
  leading,
  empty,
  ref,
  children,
  ...props
}: ControlNameProps &
  Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'className' | 'style' | 'type' | 'aria-label' | 'aria-expanded'> & {
    size?: ControlSize;
    open: boolean;
    leading?: ReactNode;
    /** Nothing is chosen: `children` is the placeholder. */
    empty?: boolean;
    ref?: Ref<HTMLButtonElement>;
  }) {
  const name = useControlName({ label, invalid, id });
  return (
    <span className="mx-pick-room">
      <span className={pickClass(size)}>
        <button aria-haspopup="menu" {...props} {...name} ref={ref} type="button" aria-expanded={open}>
          {leading && <span className="mx-select-leading">{leading}</span>}
          <span className="mx-select-value" data-empty={empty ? '' : undefined}>
            {children}
          </span>
          <MxIcon name="chevron-down" size={16} />
        </button>
      </span>
    </span>
  );
}
