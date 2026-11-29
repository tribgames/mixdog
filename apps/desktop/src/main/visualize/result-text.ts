import { formatPageInspection, visualizePageInspection } from '../../shared/visualize-inspect';
import type { VisualizeOverlayResult } from './overlay-script';

const markLine = (mark: VisualizeOverlayResult['marks'][number]): string => {
  const label = mark.label ? ` "${mark.label}"` : '';
  const plural = mark.count === 1 ? '' : 'es';
  return `${mark.selector}${label} → ${mark.count} match${plural}`;
};

/** One line per pane: its marks and any invalid selectors. */
export function annotationLines(results: Array<{ pane: string; result: VisualizeOverlayResult }>): string[] {
  return results.map(({ pane, result }) => {
    const marks = result.marks.length ? result.marks.map(markLine).join('; ') : 'no marks';
    const invalid = result.invalid.length ? ` · invalid selector(s): ${result.invalid.join(', ')}` : '';
    return `${pane}: ${marks}${invalid}`;
  });
}

/** One section per pane: its reading, error, or the lack of one. */
export function inspectionSections(answers: Array<{ pane: string; result: unknown }>): string[] {
  return answers.map(({ pane, result }) => {
    const parsed = visualizePageInspection(result);
    if (!parsed) return `${pane}: the page returned no reading`;
    if ('error' in parsed) return `${pane}: ${parsed.error}`;
    return formatPageInspection(parsed, pane);
  });
}

const MAX_CHECK_FINDING_LINES = 10;

/** The layout findings already computed by an inspection, listed directly so
 *  the caller does not need a second `inspect` pass just to read them. */
export function inspectionFindingsBlock(answers: ReadonlyArray<{ pane: string; result: unknown }>): string {
  const multi = answers.length > 1;
  let total = 0;
  const lines: string[] = [];
  for (const { pane, result } of answers) {
    const parsed = visualizePageInspection(result);
    if (!parsed || 'error' in parsed || !(parsed.findingCount > 0)) continue;
    total += parsed.findingCount;
    const prefix = multi ? `[${pane}] ` : '';
    for (const finding of parsed.findings) {
      if (lines.length >= MAX_CHECK_FINDING_LINES) break;
      const box = `${finding.x},${finding.y} ${finding.w}×${finding.h}`;
      lines.push(`- ${prefix}[${finding.severity}] ${finding.kind}: ${finding.message} · ${finding.selector} (${box})`);
    }
  }
  if (!total) return '';
  const more = total - lines.length;
  return [
    `Layout findings (${total}):`,
    ...lines,
    ...(more > 0 ? [`- …and ${more} more — run inspect for the full list`] : []),
  ].join('\n');
}
