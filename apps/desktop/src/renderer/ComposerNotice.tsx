import type { ComponentProps, ReactNode, Ref } from 'react';
import { MxIcon } from './MxIcon';

interface ComposerNoticeProps extends ComponentProps<'section'> {
  className: string;
  heading: string;
  /** Between the heading and the quiet line. */
  aside?: ReactNode;
  /** The quiet line. */
  guide: string;
  guideId?: string;
  guideHidden?: boolean;
  /** The id of the words, for a button they describe. */
  textId?: string;
  /** A phone's: one line that never wraps. */
  inline: boolean;
  /** The parts the caller measures. */
  parts?: {
    row: Ref<HTMLDivElement>;
    head: Ref<HTMLSpanElement>;
    title: Ref<HTMLElement>;
    guide: Ref<HTMLSpanElement> | undefined;
  };
  /** The button at the end (`ComposerNoticeButton`). */
  children?: ReactNode;
}

/** What needs the person, in one line between the island and the prompt input; it has no close and leaves with its
 *  cause. */
export function ComposerNotice({
  heading,
  aside,
  guide,
  guideId,
  guideHidden,
  textId,
  inline,
  parts,
  className,
  children,
  ...section
}: ComposerNoticeProps) {
  return (
    <section className={`composer-notice ${className}`} data-inline={inline ? 'true' : undefined} {...section}>
      <div className="composer-notice-text" ref={parts?.row} id={textId}>
        <span className="composer-notice-head" ref={parts?.head}>
          <MxIcon name="warning" size={16} className="composer-notice-icon" aria-hidden="true" />
          <strong className="composer-notice-title" ref={parts?.title}>
            {heading}
          </strong>
        </span>
        {aside}
        <span className="composer-notice-guide" hidden={guideHidden} ref={parts?.guide}>
          <span aria-hidden="true">· </span>
          <span id={guideId}>{guide}</span>
        </span>
      </div>
      {children}
    </section>
  );
}

export function ComposerNoticeButton({ icon, children, ...button }: ComponentProps<'button'> & { icon: string }) {
  return (
    <button
      type="button"
      className="composer-island-button composer-island-button-primary composer-notice-button"
      {...button}
    >
      <MxIcon name={icon} size={14} className="composer-notice-button-icon" aria-hidden="true" />
      {children}
    </button>
  );
}
