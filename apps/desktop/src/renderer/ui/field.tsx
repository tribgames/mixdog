import { CircleAlert } from 'lucide-react';
import {
  createContext,
  type ReactNode,
  type RefObject,
  useCallback,
  useContext,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from 'react';

import { ErrorNotice, type ScreenNotice } from '../ErrorNotice';
import './field.css';

/** `md` in forms, dialogs and settings; `sm` in toolbars, lists and side panels. */
export type ControlSize = 'md' | 'sm';

interface FieldOwner {
  id: string;
  name: string;
  describedBy?: string;
  invalid: boolean;
  /** The keys of the controls after the first that rely on the title. */
  later: string;
  /** A control in it says itself that it is refused. */
  marked: boolean;
  join(as: 'titled' | 'refusing', key: string): () => void;
}

const FieldOwnerContext = createContext<FieldOwner | null>(null);

export interface ControlNameProps {
  /** What a screen reader calls the control. Left out inside a `Field` or a `Row`, whose title names it; needed for the
   *  second control of a row and for a control that stands alone. */
  label?: string;
  /** What it holds is refused. A `Field` or `Row` with an `error` says so of the control it names, unless another control
   *  in it says so of itself. */
  invalid?: boolean;
  id?: string;
}

const report = (words: string) => {
  if (process.env.NODE_ENV !== 'production') console.error(words);
};

/** The attributes that tie a control to the `Field` or `Row` around it. `labelled` is a control that a `<label>` may name
 *  instead. */
export function useControlName(
  { label, invalid, id }: ControlNameProps,
  labelled?: RefObject<HTMLInputElement | null>
) {
  const owner = useContext(FieldOwnerContext);
  const key = useId();
  const own = label !== undefined || !owner;
  const refuses = invalid === true;
  const join = owner?.join;
  useLayoutEffect(() => (own ? undefined : join?.('titled', key)), [join, key, own]);
  useLayoutEffect(() => (refuses ? join?.('refusing', key) : undefined), [join, key, refuses]);
  const place = own ? 0 : owner.later.split(' ').indexOf(key) + 1;
  const first = !own && place === 0;
  if (place > 0) report(`"${owner?.name}" holds more than one control: give the others a \`label\`.`);
  const name = label ?? (owner && (place > 0 ? `${owner.name} ${place + 1}` : owner.name));
  if (!name && !labelled) report('A control has no name: give it a `label`, or put it in a `Field` or a `Row`.');
  useEffect(() => {
    if (!name && labelled && !labelled.current?.labels?.length) {
      report('A checkbox has no name: put it in a `Choice` or a `<label>`, or give it a `label`.');
    }
  }, [name, labelled]);
  const refused = invalid ?? (first && owner.invalid && !owner.marked);
  return {
    id: id ?? (first ? owner.id : key),
    'aria-label': name ?? '',
    'aria-invalid': refused || undefined,
    // The line under a refused control is about that control alone.
    'aria-describedby': refused || (first && !owner.invalid) ? owner?.describedBy : undefined,
  };
}

const AtEndContext = createContext(false);

/** Whether this control ends its line, beside a title: what it opens grows to the left. */
export const useAtEnd = () => useContext(AtEndContext);

export function AtEnd({ value = true, children }: { value?: boolean; children: ReactNode }) {
  return <AtEndContext value={value}>{children}</AtEndContext>;
}

/** Names the first control inside it; `note` is the id of the line that describes it. */
export function FieldOwnerProvider({
  id,
  name,
  note,
  invalid,
  children,
}: {
  id: string;
  name: string;
  note?: string;
  invalid: boolean;
  children: ReactNode;
}) {
  const joined = useRef<Record<'titled' | 'refusing', string[]>>({ titled: [], refusing: [] });
  const [later, setLater] = useState('');
  const [marked, setMarked] = useState(false);
  const join = useCallback<FieldOwner['join']>((as, key) => {
    const keep = (keys: string[]) => {
      joined.current[as] = keys;
      setLater(joined.current.titled.slice(1).join(' '));
      setMarked(joined.current.refusing.length > 0);
    };
    keep([...joined.current[as], key]);
    return () => keep(joined.current[as].filter((other) => other !== key));
  }, []);
  const owner = useMemo(
    () => ({ id, name, describedBy: note, invalid, later, marked, join }),
    [id, name, note, invalid, later, marked, join]
  );
  return <FieldOwnerContext value={owner}>{children}</FieldOwnerContext>;
}

/** Keeps a control that its own `<label>` names from taking the title of the `Row` around it. */
export function OwnLabel({ children }: { children: ReactNode }) {
  return <FieldOwnerContext value={null}>{children}</FieldOwnerContext>;
}

/** The line under a control: a refusal, or help. */
export function FieldNote({ id, error, children }: { id?: string; error?: boolean; children: ReactNode }) {
  return (
    <p id={id} className="mx-field-note" data-error={error ? '' : undefined} role={error ? 'alert' : undefined}>
      {error && <CircleAlert size={14} aria-hidden="true" />}
      <span>{children}</span>
    </p>
  );
}

/** Why a control's value is refused: a sentence, or one with the raw cause behind "Show details". */
export function FieldError({ id, error }: { id?: string; error: ScreenNotice }) {
  if (typeof error === 'string') {
    return (
      <FieldNote id={id} error>
        {error}
      </FieldNote>
    );
  }
  return (
    <div id={id}>
      <ErrorNotice {...error} />
    </div>
  );
}

/** A label over one control, with its help or its error under it. In a dialog or on a page of settings the title stands
 *  beside the control instead: use `Row`. */
export function Field({
  label,
  help,
  error,
  children,
}: {
  label: string;
  help?: ReactNode;
  /** Takes the help's place and marks the control. */
  error?: ScreenNotice;
  children: ReactNode;
}) {
  const id = useId();
  return (
    <div className="mx-field-item">
      <label className="mx-field-label" htmlFor={id}>
        {label}
      </label>
      <FieldOwnerProvider id={id} name={label} note={error || help ? `${id}-note` : undefined} invalid={Boolean(error)}>
        {children}
      </FieldOwnerProvider>
      {error ? <FieldError id={`${id}-note`} error={error} /> : help && <FieldNote id={`${id}-note`}>{help}</FieldNote>}
    </div>
  );
}
