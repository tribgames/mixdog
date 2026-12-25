import { Palette } from 'lucide-react';
import { useEffect } from 'react';
import { type DesktopSectionEntry, MEDIA_JOBS_FEED_ID } from '../shared/contract-sections';
import { type ComposerElementProps, ElementCount, ElementSegment } from './composer-element-parts';
import { t } from './i18n';
import { StateMark } from './island-marks';
import { useSectionEntries } from './section-store';
import { readDismissedStudioJobs } from './studio-dismissed-jobs';
import type { StudioMediaJob } from './studio-media-types';
import { acquireScopedFeed } from './studio-scoped-feed';
import { mediaJobInFlight } from './studio-support';
import { useSurfaceActive } from './surface-activity';

/** The Studio's runs that are still going, and those that failed and that the Studio shows as failed: seen to fail here, or
 *  brought back by the core, and not dismissed. */
export function studioRuns(entries: readonly DesktopSectionEntry[], dismissed: ReadonlySet<string>) {
  const jobs = entries.flatMap(({ value, fromSnapshot }) => {
    const job = value as StudioMediaJob | null;
    return job && typeof job.id === 'string' ? [{ job, seen: fromSnapshot !== true || job.recovered === true }] : [];
  });
  return {
    generating: jobs.filter(({ job }) => mediaJobInFlight(job)).map(({ job }) => job),
    failed: jobs
      .filter(({ job, seen }) => job.status === 'failed' && seen && !dismissed.has(job.id))
      .map(({ job }) => job),
  };
}

/** The core sends the Studio's runs to those that ask for them. */
export function useStudioRuns(active: boolean) {
  const entries = useSectionEntries('mediaJobs');
  useEffect(() => {
    if (!active) return undefined;
    const lease = acquireScopedFeed(window.mixdogDesktop?.sections, MEDIA_JOBS_FEED_ID);
    lease.subscribe.catch(() => undefined);
    return lease.release;
  }, [active]);
  return studioRuns(entries, readDismissedStudioJobs());
}

/** What the element says beside its icon: how many are under way, that one failed. */
export function StudioValue({
  compact,
  generating,
  failed = false,
}: {
  compact: boolean;
  generating: number;
  failed?: boolean;
}) {
  return (
    <>
      {generating > 0 ? (
        <ElementCount text={t('Generating {{count}}', { count: generating })} count={generating} compact={compact} />
      ) : (
        !compact && <span>{t('Studio')}</span>
      )}
      {failed && <span className="composer-readout-dot" aria-hidden="true" />}
      {generating > 0 && <StateMark working />}
    </>
  );
}

/** What the Studio is generating, and whether something of it failed. */
export function StudioElement({ compact }: ComposerElementProps) {
  const { generating, failed } = useStudioRuns(useSurfaceActive());
  if (generating.length === 0 && failed.length === 0) return null;
  const title = [
    t('Studio'),
    generating.length > 0 ? t('Generating {{count}}', { count: generating.length }) : '',
    failed.length > 0 ? t('Failed') : '',
  ];
  return (
    <ElementSegment compact={compact} title={title.filter(Boolean).join(' · ')} icon={Palette} panel="studio">
      <StudioValue compact={compact} generating={generating.length} failed={failed.length > 0} />
    </ElementSegment>
  );
}
