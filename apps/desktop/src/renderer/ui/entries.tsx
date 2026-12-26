import { Plus, X } from 'lucide-react';
import type { ReactNode } from 'react';

import { Button, IconButton } from './primitives';
import './entries.css';

/** A list written line by line (headers, keys, folders): its `Entry` lines, and the button that adds one. */
export function Entries({
  addLabel,
  onAdd,
  disabled,
  children,
}: {
  addLabel: string;
  onAdd(): void;
  disabled?: boolean;
  children?: ReactNode;
}) {
  return (
    <div className="mx-entries">
      {children}
      <Button variant="quiet" icon={<Plus size={14} aria-hidden="true" />} disabled={disabled} onClick={onAdd}>
        {addLabel}
      </Button>
    </div>
  );
}

/** One line of `Entries`: its fields side by side, and the button that takes it away. */
export function Entry({
  removeLabel,
  onRemove,
  disabled,
  children,
}: {
  removeLabel: string;
  onRemove(): void;
  disabled?: boolean;
  children: ReactNode;
}) {
  return (
    <div className="mx-entry">
      <div>{children}</div>
      <IconButton
        icon={<X size={16} aria-hidden="true" />}
        label={removeLabel}
        disabled={disabled}
        onClick={onRemove}
      />
    </div>
  );
}
