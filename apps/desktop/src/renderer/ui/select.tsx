import type { ButtonHTMLAttributes, CSSProperties, Ref } from 'react';

import { MxIcon } from '../MxIcon';
import { OpenSelect, type OpenSelectOption, type OpenSelectProps } from '../OpenSelect';
import { classes } from './classes';
import { type ControlNameProps, type ControlSize, useAtEnd, useControlName } from './field';
import './select.css';

const pickClass = (size?: ControlSize) => classes('mx-field mx-pick', size === 'sm' && 'is-sm');

/** Lines of text as a string of CSS. */
const cssLines = (lines: readonly string[]) => `"${lines.map((line) => line.replace(/["\\]/g, '\\$&')).join('\\a ')}"`;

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
  words,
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
    /** In px, the least it is wide: under the 144 of every picker for two side by side. A phone's has the room it is given
     *  when left out, and stands at this width where a row does not stretch it. */
    width?: number;
    /** What its width is made for, whichever is chosen: a longer choice is cut. */
    words?: readonly string[];
  }) {
  const name = useControlName({ label, invalid, id });
  const atEnd = useAtEnd();
  const style = { ...(width && { '--own': `${width}px` }), ...(words && { '--words': cssLines(words) }) };
  return (
    <span
      className={classes('mx-pick-room', Boolean(width) && 'is-own')}
      data-words={words ? '' : undefined}
      style={style as CSSProperties}
    >
      <OpenSelect
        {...props}
        // At the row's edge a wider list grows to the left.
        align={align ?? (atEnd ? 'end' : 'start')}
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
  ref,
  children,
  ...props
}: ControlNameProps &
  Omit<ButtonHTMLAttributes<HTMLButtonElement>, 'className' | 'style' | 'type' | 'aria-label' | 'aria-expanded'> & {
    size?: ControlSize;
    open: boolean;
    ref?: Ref<HTMLButtonElement>;
  }) {
  const name = useControlName({ label, invalid, id });
  return (
    <span className="mx-pick-room">
      <span className={pickClass(size)}>
        <button aria-haspopup="menu" {...props} {...name} ref={ref} type="button" aria-expanded={open}>
          <span className="mx-select-value">{children}</span>
          <MxIcon name="chevron-down" size={16} />
        </button>
      </span>
    </span>
  );
}
