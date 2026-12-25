import type { LucideIcon } from 'lucide-react';
import type { ReactNode } from 'react';
import { useComposerPanelTrigger } from './composer-panels/trigger';
import { splitCountPhrase } from './island-marks';
import './composer-extra-elements.css';

/** What every element takes. */
export interface ComposerElementProps {
  /** Icon and figure alone. */
  compact: boolean;
  /** '' in a new task that has not started. */
  sessionId: string;
  /** The conversation's project folder; '' without one. */
  projectPath: string;
  /** The project's name as the app shows it; '' without one. */
  projectLabel: string;
}

/** One element: an island segment there, a readout of the footer's look anywhere else (composer-extra-elements.css). A
 *  button where it opens something, its panel or what `onClick` does, plain text otherwise. */
export function ElementSegment({
  compact,
  title,
  icon: Icon,
  role = 'img',
  panel,
  onClick,
  onPrefetch,
  children,
}: {
  compact: boolean;
  /** The full words: its tooltip and its accessible name. */
  title: string;
  icon?: LucideIcon;
  role?: 'img' | 'timer';
  /** The element whose panel a press opens. */
  panel?: string;
  onClick?(): void;
  /** Runs when the pointer or the focus reaches it. */
  onPrefetch?(): void;
  children?: ReactNode;
}) {
  const trigger = useComposerPanelTrigger(panel);
  const shared = {
    className: 'composer-island-seg composer-element',
    'data-compact': compact || undefined,
    title,
    'aria-label': title,
  };
  const content = (
    <>
      {Icon && <Icon size={14} className="composer-island-seg-icon" aria-hidden="true" />}
      {children}
    </>
  );
  if (trigger) {
    return (
      <button type="button" {...shared} {...trigger}>
        {content}
      </button>
    );
  }
  if (!onClick) {
    return (
      <span {...shared} role={role}>
        {content}
      </span>
    );
  }
  return (
    <button
      type="button"
      {...shared}
      onClick={onClick}
      onPointerEnter={onPrefetch}
      onPointerDown={onPrefetch}
      onFocus={onPrefetch}
    >
      {content}
    </button>
  );
}

/** A phrase with its count in the count's ink; the bare count when compact. */
export function ElementCount({
  text,
  count,
  compact,
  tone,
}: {
  text: string;
  count: number;
  compact: boolean;
  tone?: 'warning';
}) {
  const parts = compact ? { before: '', num: String(count), after: '' } : splitCountPhrase(text, count);
  return (
    <span className="composer-element-words" data-tone={tone}>
      {parts ? (
        <>
          {parts.before}
          <span className="composer-island-seg-count">{parts.num}</span>
          {parts.after}
        </>
      ) : (
        text
      )}
    </span>
  );
}
