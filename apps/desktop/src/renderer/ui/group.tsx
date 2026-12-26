import { type ReactNode, type Ref, useId } from 'react';

import type { ScreenNotice } from '../ErrorNotice';
import { classes } from './classes';
import { FieldError, FieldOwnerProvider } from './field';
import './group.css';

/** A titled card of rows, as on a page of settings. */
export function Group({
  title,
  description,
  actions,
  className,
  bodyRef,
  children,
}: {
  title?: string;
  description?: string;
  /** Sits at the right end of the title line. */
  actions?: ReactNode;
  /** Added to `settings-group`. */
  className?: string;
  /** The card holding the rows. */
  bodyRef?: Ref<HTMLDivElement>;
  children: ReactNode;
}) {
  return (
    <section className={classes('settings-group', 'mx-group', className)}>
      {(title || description) && (
        <header>
          {actions ? (
            <div className="settings-group-head">
              {title && <h3>{title}</h3>}
              {actions}
            </div>
          ) : (
            title && <h3>{title}</h3>
          )}
          {description && <p>{description}</p>}
        </header>
      )}
      <div className="settings-group-body" ref={bodyRef}>
        {children}
      </div>
    </section>
  );
}

/** One line of a `Group`: a title, and the control it names at the line's end. A second control in it needs a `label` of
 *  its own, and `invalid` where it is the one refused. `size="sm"` is a side panel's line, which stands without a card. */
export function Row({
  title,
  description,
  error,
  leading,
  side,
  layout = 'value',
  titleHidden = false,
  size,
  children,
}: {
  title: string;
  description?: ReactNode;
  /** Why the control's value is refused, under the title or under a `wide` field; marks the control. */
  error?: ScreenNotice;
  /** An icon or a face before the title. */
  leading?: ReactNode;
  /** `wide` only: at the end of the title's line. */
  side?: ReactNode;
  /** `value`: the control fills the column every row shares. `auto`: buttons, a switch, several controls, at their own
   *  widths. `wide`: a long field across the card, under its title. */
  layout?: 'value' | 'auto' | 'wide';
  /** The title only names the control: the group's title above it already says it. */
  titleHidden?: boolean;
  size?: 'sm';
  children?: ReactNode;
}) {
  const id = useId();
  const note = `${id}-note`;
  const small = size === 'sm';
  const wide = layout === 'wide';
  const refusal = error && <FieldError id={note} error={error} />;
  const copy = (
    <div className={small ? 'mx-row-copy' : 'mixdog-settings__copy'}>
      <label className={small ? 'mx-row-title' : 'mixdog-settings__row-title'} htmlFor={id}>
        {title}
      </label>
      {refusal && !wide
        ? refusal
        : description && (
            <span id={error ? undefined : note} className="mixdog-settings__row-desc">
              {description}
            </span>
          )}
    </div>
  );
  return (
    <div className={classes(!small && 'mixdog-settings__row', 'mx-row', `is-${layout}`, small && 'is-sm')}>
      {!titleHidden &&
        (leading ? (
          <div className="mx-row-led">
            <span className="mx-row-leading">{leading}</span>
            {copy}
          </div>
        ) : (
          copy
        ))}
      {side && <div className="mx-row-side">{side}</div>}
      <div className={classes(!small && 'settings-row-control', 'mx-row-control')}>
        <FieldOwnerProvider
          id={id}
          name={title}
          note={error || (description && !titleHidden) ? note : undefined}
          invalid={Boolean(error)}
        >
          {children}
        </FieldOwnerProvider>
        {wide && refusal}
      </div>
      {titleHidden && !wide && refusal && <div className="mx-row-refusal">{refusal}</div>}
    </div>
  );
}
