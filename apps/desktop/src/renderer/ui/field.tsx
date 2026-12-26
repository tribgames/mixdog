import { CircleAlert } from 'lucide-react';
import { createContext, type ReactNode, useContext, useId, useMemo } from 'react';

import { ErrorNotice, type ScreenNotice } from '../ErrorNotice';
import './field.css';

/** `md` in forms, dialogs and settings; `sm` in toolbars, lists and side panels. */
export type ControlSize = 'md' | 'sm';

interface FieldOwner {
  id: string;
  name: string;
  describedBy?: string;
  invalid: boolean;
}

const FieldOwnerContext = createContext<FieldOwner | null>(null);

export interface ControlNameProps {
  /** What a screen reader calls the control. Left out inside a `Field` or a `Row`, whose title names it; needed for the
   *  second control of a row and for a control that stands alone. */
  label?: string;
  /** What it holds is refused. A `Field` or `Row` with an `error` says so of the control it names. */
  invalid?: boolean;
  id?: string;
}

/** The attributes that tie a control to the `Field` or `Row` around it. */
export function useControlName({ label, invalid, id }: ControlNameProps) {
  const owner = useContext(FieldOwnerContext);
  const own = label !== undefined || !owner;
  const refused = invalid ?? (!own && owner.invalid);
  const name = label ?? owner?.name;
  if (!name && process.env.NODE_ENV !== 'production') {
    console.error('A control has no name: give it a `label`, or put it in a `Field` or a `Row`.');
  }
  return {
    id: id ?? (own ? undefined : owner.id),
    'aria-label': name ?? '',
    'aria-invalid': refused || undefined,
    'aria-describedby': !own || refused ? owner?.describedBy : undefined,
  };
}

/** Names the control inside it; `note` is the id of the line that describes it. */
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
  const owner = useMemo(() => ({ id, name, describedBy: note, invalid }), [id, name, note, invalid]);
  return <FieldOwnerContext value={owner}>{children}</FieldOwnerContext>;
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
  note,
  help,
  error,
  children,
}: {
  label: string;
  /** Beside the label, muted ("optional"). */
  note?: string;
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
        {note && <small>{note}</small>}
      </label>
      <FieldOwnerProvider id={id} name={label} note={error || help ? `${id}-note` : undefined} invalid={Boolean(error)}>
        {children}
      </FieldOwnerProvider>
      {error ? <FieldError id={`${id}-note`} error={error} /> : help && <FieldNote id={`${id}-note`}>{help}</FieldNote>}
    </div>
  );
}
