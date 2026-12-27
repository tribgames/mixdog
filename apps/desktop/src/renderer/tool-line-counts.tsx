import type { TranscriptItem } from './desktop-types';
import { t } from './i18n';
import { desktopToolActivityCategory, desktopToolActivityItemPresentation } from './transcript-tool-model';

export type LineCounts = { additions: number; deletions: number };

const counted = new WeakMap<TranscriptItem, LineCounts | null>();

/** The lines the file changes among `calls` add and remove, each as its own row has them; null where none has any. */
export function lineCountsOf(calls: readonly TranscriptItem[]): LineCounts | null {
  const total: LineCounts = { additions: 0, deletions: 0 };
  for (const call of calls) {
    if (desktopToolActivityCategory(call.name, call.args) !== 'Patch') continue;
    let counts = counted.get(call);
    if (counts === undefined) {
      counts = desktopToolActivityItemPresentation(call).diffCounts;
      counted.set(call, counts);
    }
    total.additions += counts?.additions ?? 0;
    total.deletions += counts?.deletions ?? 0;
  }
  return total.additions + total.deletions > 0 ? total : null;
}

export const lineCountsWords = (counts: LineCounts): string =>
  t('Lines changed: +{{additions}} −{{deletions}}', counts);

/** Lines a change adds and removes as one split pill ("+12 −3"). Both halves show once either is non-zero, so a row of
 *  pills lines up; the `total` of a group stands alone and leaves an empty one out. Nothing changed draws nothing. */
export function ToolDiffCounts({ counts, total = false }: { counts: LineCounts | null; total?: boolean }) {
  if (!counts || (counts.additions === 0 && counts.deletions === 0)) return null;
  return (
    <span className="tool-diff-counts" role="img" aria-label={lineCountsWords(counts)}>
      {(!total || counts.additions > 0) && <i aria-hidden="true">+{counts.additions}</i>}
      {(!total || counts.deletions > 0) && <em aria-hidden="true">−{counts.deletions}</em>}
    </span>
  );
}
