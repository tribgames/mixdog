import { ChevronDown, FileDiff } from 'lucide-react';
import { type MouseEvent as ReactMouseEvent, type ReactNode, useState } from 'react';
import { DiffStats } from './diff-stats';
import { t } from './i18n';
import { isAbsolutePath } from './session-diff-model';
import { SetiFileIcon } from './SetiFileIcon';
import { HeightSeat } from './transcript-height-motion';
import {
  splitChangePath,
  turnChangesTitle,
  turnChangesTotals,
  type TurnChangesFile,
  visibleTurnChangeRows,
} from './turn-changes-model';

export type ActivateChange = (event: ReactMouseEvent, file: TurnChangesFile | null) => void;

/** The header's summary button: icon, then title and totals on one line. */
export function TurnChangesSummary({
  files,
  activate,
}: {
  files: readonly TurnChangesFile[];
  activate: ActivateChange;
}) {
  const totals = turnChangesTotals(files);
  return (
    <button type="button" className="turn-changes-summary" onClick={(event) => activate(event, null)}>
      <span className="turn-changes-icon" aria-hidden="true">
        <FileDiff size={14} />
      </span>
      <span className="turn-changes-title">
        <strong>{turnChangesTitle(files)}</strong>
        <DiffStats additions={totals.additions} deletions={totals.deletions} />
      </span>
    </button>
  );
}

export function TurnChangesFileRow({
  file,
  activate,
  action,
}: {
  file: TurnChangesFile;
  activate: ActivateChange;
  action: ReactNode;
}) {
  const { base, directory } = splitChangePath(file.path);
  const outside = isAbsolutePath(file.path);
  return (
    <li
      className="turn-changes-file"
      data-reverted={file.state === 'reverted' ? 'true' : file.state === 'unknown' ? 'unknown' : 'false'}
      data-outside-tools={file.outsideTools ? 'true' : undefined}
    >
      <button
        type="button"
        className="turn-changes-file-main"
        title={file.path}
        onClick={(event) => activate(event, file)}
      >
        <SetiFileIcon name={base} className="turn-changes-file-icon" />
        {!outside && directory && <span className="turn-changes-prefix">{directory}</span>}
        <span className="turn-changes-base">{base}</span>
        <DiffStats additions={file.additions} deletions={file.deletions} />
      </button>
      <span className="turn-changes-file-actions">{action}</span>
    </li>
  );
}

export function moreFilesLabel(expanded: boolean, hidden: number): string {
  if (expanded) return t('Collapse files');
  if (hidden === 1) return t('Show 1 more file');
  return t('Show {{count}} more files', { count: hidden });
}

/** The listed rows plus the Show more / Collapse toggle. The rows ease open and shut; the toggle sits under them, so
 *  a focused toggle stays in view as they move. */
export function TurnChangesFileList({
  files,
  renderRow,
  trial,
}: {
  files: readonly TurnChangesFile[];
  renderRow(file: TurnChangesFile): ReactNode;
  /** Laid out only to be measured (a read tried on the card): no motion starts. */
  trial: boolean;
}) {
  const [expanded, setExpanded] = useState(false);
  const { rows, hidden } = visibleTurnChangeRows(files, expanded);
  if (rows.length === 0) return null;
  return (
    <div className="turn-changes-files">
      <HeightSeat motionKey={rows.length} trial={trial}>
        <ul className="turn-changes-file-rows">{rows.map((file) => renderRow(file))}</ul>
      </HeightSeat>
      {(hidden > 0 || expanded) && (
        <div className="turn-changes-more-row">
          <button
            type="button"
            className="turn-changes-more"
            aria-expanded={expanded}
            onClick={() => setExpanded((value) => !value)}
          >
            {moreFilesLabel(expanded, hidden)}
            <ChevronDown size={11} aria-hidden="true" data-open={expanded ? 'true' : 'false'} />
          </button>
        </div>
      )}
    </div>
  );
}
