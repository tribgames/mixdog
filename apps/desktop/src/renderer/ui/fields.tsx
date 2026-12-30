import {
  Calendar,
  ChevronDown,
  ChevronUp,
  Clock,
  Eye,
  EyeOff,
  File,
  Folder,
  Lock,
  LockOpen,
  Search,
  X,
} from 'lucide-react';
import {
  type ChangeEvent,
  type CSSProperties,
  type InputHTMLAttributes,
  type MouseEvent,
  type ReactNode,
  type Ref,
  type TextareaHTMLAttributes,
  useImperativeHandle,
  useRef,
  useState,
} from 'react';

import { t } from '../i18n';
import { usePressTrigger } from '../immediate-overlay';
import { classes } from './classes';
import { type ControlNameProps, type ControlSize, useControlName } from './field';
import { Button } from './primitives';

/** What the parts decide themselves: a screen gives no class and no style, so every field looks the same. */
type Decided =
  | 'type'
  | 'size'
  | 'width'
  | 'className'
  | 'style'
  | 'onChange'
  | 'value'
  | 'defaultValue'
  | 'aria-label'
  | 'aria-invalid'
  | 'aria-describedby';

interface FieldLook extends ControlNameProps {
  size?: ControlSize;
  /** Code, paths, keys. */
  mono?: boolean;
  /** In px at the usual text size, more with a larger one; the room it is given when left out. */
  width?: number;
}

interface TextFieldProps extends FieldLook, Omit<InputHTMLAttributes<HTMLInputElement>, Decided | keyof FieldLook> {
  value?: string;
  defaultValue?: string;
  onChange?(value: string, event: ChangeEvent<HTMLInputElement>): void;
  ref?: Ref<HTMLInputElement>;
}

/** Changes the input as typing would, so its `onChange` and its form hear it. */
function enter(input: HTMLInputElement | null, change: (input: HTMLInputElement) => void): void {
  if (!input) return;
  change(input);
  input.dispatchEvent(new window.Event('input', { bubbles: true }));
}

/** React follows a value set on the element itself and drops the event; the prototype's setter goes under it. */
const writeValue = (value: string) => (input: HTMLInputElement) =>
  Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), 'value')?.set?.call(input, value);

/** One step up or down, as the arrow keys take it. */
const stepBy = (by: 1 | -1) => (input: HTMLInputElement) => {
  if (input.step !== 'any') return by === 1 ? input.stepUp() : input.stepDown();
  // A field of any step refuses `stepUp`; the keys go by one there.
  const [least, most] = [input.min || -Infinity, input.max || Infinity].map(Number);
  writeValue(String(Math.min(most, Math.max(least, Number(input.value) + by))))(input);
};

/** On the plate itself: its edge, its icon, its unit. */
const besideControls = ({ target }: MouseEvent) => !(target as Element).closest('input, textarea, button');

function focusField(event: MouseEvent<HTMLElement>): void {
  if (besideControls(event)) event.currentTarget.querySelector<HTMLElement>('input, textarea')?.focus();
}

function Plate({
  size,
  mono,
  width,
  invalid,
  disabled,
  area,
  grows,
  children,
}: Pick<FieldLook, 'size' | 'mono' | 'width'> & {
  invalid?: boolean;
  disabled?: boolean;
  area?: boolean;
  grows?: boolean;
  children: ReactNode;
}) {
  const press = usePressTrigger<HTMLElement>(focusField);
  return (
    <span
      className={classes(
        'mx-field',
        size === 'sm' && 'is-sm',
        mono && 'is-mono',
        area && 'is-area',
        grows && 'is-growing',
        Boolean(width) && 'is-own'
      )}
      style={width ? ({ '--own': `${width}px` } as CSSProperties) : undefined}
      data-invalid={invalid ? '' : undefined}
      data-off={disabled ? '' : undefined}
      {...press}
      onPointerDown={(event) => {
        // A focused field keeps the focus, and a phone's keyboard with it.
        if (besideControls(event)) event.preventDefault();
        press.onPointerDown(event);
      }}
    >
      {children}
    </span>
  );
}

function FieldInput({
  size,
  mono,
  width,
  label,
  invalid,
  id,
  type,
  onChange,
  leading,
  trailing,
  ref,
  ...props
}: TextFieldProps & {
  type: string;
  leading?: ReactNode;
  trailing?: ReactNode;
}) {
  const name = useControlName({ label, invalid, id });
  return (
    <Plate size={size} mono={mono} width={width} invalid={name['aria-invalid']} disabled={props.disabled}>
      {leading}
      <input
        {...props}
        {...name}
        ref={ref}
        type={type}
        onChange={onChange && ((event) => onChange(event.currentTarget.value, event))}
      />
      {trailing}
    </Plate>
  );
}

const PICKED_TYPES = { date: Calendar, 'datetime-local': Calendar, month: Calendar, time: Clock } as const;

/** One line of text. A date or a time carries the button that opens the system's picker. */
export function TextField({
  type = 'text',
  unit,
  ref,
  ...props
}: TextFieldProps & {
  type?: 'text' | 'email' | 'url' | 'tel' | keyof typeof PICKED_TYPES;
  /** What the value counts, after it. */
  unit?: ReactNode;
}) {
  const input = useRef<HTMLInputElement>(null);
  useImperativeHandle(ref, () => input.current as HTMLInputElement, []);
  const Picker = type in PICKED_TYPES ? PICKED_TYPES[type as keyof typeof PICKED_TYPES] : null;
  return (
    <FieldInput
      {...props}
      ref={input}
      type={type}
      trailing={
        <>
          {unit && <span className="mx-field-unit">{unit}</span>}
          {Picker && (
            <button
              type="button"
              className="mx-field-button"
              tabIndex={-1}
              aria-hidden="true"
              disabled={props.disabled || props.readOnly}
              onClick={() => input.current?.showPicker?.()}
            >
              <Picker size={14} />
            </button>
          )}
        </>
      }
    />
  );
}

function ClearButton({ input, disabled }: { input: { current: HTMLInputElement | null }; disabled?: boolean }) {
  if (disabled) return null;
  return (
    <button
      type="button"
      className="mx-field-button is-clear"
      aria-label={t('Clear')}
      onClick={() => {
        enter(input.current, writeValue(''));
        input.current?.focus();
      }}
    >
      <X size={14} aria-hidden="true" />
    </button>
  );
}

/** A search or a filter, with a button that empties it. */
export function SearchField({ ref, placeholder, ...props }: Omit<TextFieldProps, 'mono'>) {
  const input = useRef<HTMLInputElement>(null);
  useImperativeHandle(ref, () => input.current as HTMLInputElement, []);
  return (
    <FieldInput
      autoComplete="off"
      spellCheck={false}
      {...props}
      ref={input}
      type="search"
      // The clear button shows by `:placeholder-shown`, which an input without one never matches.
      placeholder={placeholder || ' '}
      leading={<Search size={14} aria-hidden="true" />}
      trailing={<ClearButton input={input} disabled={props.disabled || props.readOnly} />}
    />
  );
}

/** A number with its steps. The value stays the text that was typed: an empty or half-typed number is the screen's to judge. */
export function NumberField({
  unit,
  value,
  defaultValue,
  ...props
}: Omit<TextFieldProps, 'value' | 'defaultValue' | 'ref'> & {
  value?: string | number;
  defaultValue?: string | number;
  unit?: ReactNode;
}) {
  const input = useRef<HTMLInputElement>(null);
  const off = props.disabled || props.readOnly;
  return (
    <FieldInput
      {...props}
      value={value === undefined ? undefined : String(value)}
      defaultValue={defaultValue === undefined ? undefined : String(defaultValue)}
      ref={input}
      type="number"
      trailing={
        <>
          {unit && <span className="mx-field-unit">{unit}</span>}
          {/* The keys' own steps are the reachable ones; these are for the pointer. */}
          <span className="mx-field-steps" aria-hidden="true">
            <button type="button" tabIndex={-1} disabled={off} onClick={() => enter(input.current, stepBy(1))}>
              <ChevronUp size={12} />
            </button>
            <button type="button" tabIndex={-1} disabled={off} onClick={() => enter(input.current, stepBy(-1))}>
              <ChevronDown size={12} />
            </button>
          </span>
        </>
      }
    />
  );
}

/** A secret, with a button that shows it while it is pressed in. */
export function PasswordField({ ref, ...props }: TextFieldProps) {
  const [reveal, setShown] = useState(false);
  const shown = reveal && !props.disabled;
  const Glyph = shown ? EyeOff : Eye;
  return (
    <FieldInput
      autoComplete="off"
      autoCapitalize="none"
      spellCheck={false}
      {...props}
      ref={ref}
      type={shown ? 'text' : 'password'}
      trailing={
        !props.disabled && (
          <button
            type="button"
            className="mx-field-button"
            aria-label={shown ? t('Hide password') : t('Show password')}
            onClick={() => setShown(!shown)}
          >
            <Glyph size={14} aria-hidden="true" />
          </button>
        )
      }
    />
  );
}

/** An answer that may be private: hidden as it is typed while `hidden`, which the lock at its end turns (`onLock`), unless
 *  what is asked is private by itself (`locked`). */
export function PrivateField({
  ref,
  hidden,
  locked,
  lockHint,
  onLock,
  ...props
}: Omit<TextFieldProps, 'hidden'> & {
  hidden: boolean;
  locked?: boolean;
  lockHint?: string;
  onLock?(): void;
}) {
  const Glyph = hidden ? Lock : LockOpen;
  return (
    <FieldInput
      {...props}
      ref={ref}
      type={hidden ? 'password' : 'text'}
      trailing={
        onLock && (
          <button
            type="button"
            className="mx-field-button"
            aria-label={t('Private')}
            aria-pressed={hidden}
            title={lockHint}
            disabled={locked}
            onClick={onLock}
          >
            <Glyph size={14} aria-hidden="true" />
          </button>
        )
      }
    />
  );
}

/** Text of several lines, as high as `rows` and pulled higher by its corner. `grows`: one line that grows with its text. */
export function TextArea({
  size,
  mono,
  width,
  label,
  invalid,
  id,
  grows,
  rows = grows ? 1 : 3,
  onChange,
  ...props
}: FieldLook &
  Omit<TextareaHTMLAttributes<HTMLTextAreaElement>, Decided | keyof FieldLook> & {
    value?: string;
    defaultValue?: string;
    grows?: boolean;
    onChange?(value: string, event: ChangeEvent<HTMLTextAreaElement>): void;
    ref?: Ref<HTMLTextAreaElement>;
  }) {
  const name = useControlName({ label, invalid, id });
  return (
    <Plate
      area
      grows={grows}
      size={size}
      mono={mono}
      width={width}
      invalid={name['aria-invalid']}
      disabled={props.disabled}
    >
      <textarea
        {...props}
        {...name}
        rows={rows}
        onChange={onChange && ((event) => onChange(event.currentTarget.value, event))}
      />
    </Plate>
  );
}

/** The path of a file or a folder: typed, or picked with the button. */
export function PathField({
  kind,
  picked = false,
  onBrowse,
  browseLabel,
  placeholder,
  ...props
}: Omit<TextFieldProps, 'ref'> & {
  kind: 'file' | 'folder';
  /** It cannot be typed: the field only shows what the button picked. */
  picked?: boolean;
  onBrowse(): void;
  browseLabel?: string;
}) {
  const input = useRef<HTMLInputElement>(null);
  const off = props.disabled || props.readOnly;
  const Glyph = kind === 'folder' ? Folder : File;
  return (
    <span className="mx-field-row">
      <FieldInput
        autoComplete="off"
        spellCheck={false}
        {...props}
        readOnly={props.readOnly || picked}
        ref={input}
        type="text"
        placeholder={placeholder || ' '}
        leading={<Glyph size={14} aria-hidden="true" />}
        trailing={<ClearButton input={input} disabled={off || picked} />}
      />
      <Button size={props.size ?? 'md'} disabled={off} onClick={onBrowse}>
        {browseLabel ?? t('Browse')}
      </Button>
    </span>
  );
}
