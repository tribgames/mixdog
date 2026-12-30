import { AudioLines, Hourglass, Image, type LucideIcon, Palette, Video, X } from 'lucide-react';
import { type ReactNode, useMemo, useRef, useState } from 'react';
import { StepRing } from '../AgentTodoMark';
import { useComposerElementActions } from '../composer-element-actions';
import { useStudioRuns } from '../composer-element-studio';
import { useMinuteTick } from '../composer-routine-readout';
import { showDesktopToast, showLocalizedErrorToast } from '../desktop-toasts';
import { errorSummary } from '../ErrorNotice';
import { t } from '../i18n';
import { IslandPanelHead } from '../IslandPanelFoot';
import { HeadFigures, StateMark } from '../island-marks';
import { useSectionEntries } from '../section-store';
import { separateSelf } from '../separate/self';
import { sessionOutputAge } from '../session-rail-outputs';
import { posterFromVideo } from '../studio-media-decode';
import type { StudioMediaJob } from '../studio-media-types';
import { useStudioMediaUrls } from '../studio-media-urls';
import { useStudioThumbnailHydration, useStudioThumbnailState } from '../studio-pane-thumbnails';
import {
  callCapability,
  type MediaAsset,
  type MediaKind,
  mediaJobInFlight,
  mediaKindLabel,
  studioClock,
  studioQueueText,
  studioReworkLabel,
} from '../studio-support';
import { useSurfaceActive } from '../surface-activity';
import { useClock } from '../use-clock';
import { useWholeRowList } from '../whole-row-list';
import type { ComposerPanelProps } from './contract';
import './studio.css';

/** A run as the core keeps it, for ten minutes after its end. */
type Run = StudioMediaJob & { endedAt?: number | null };

const KIND_ICONS: Record<MediaKind, LucideIcon> = { image: Image, video: Video, audio: AudioLines };

const nameOf = (run: Run): string => run.prompt || studioReworkLabel(run.model) || mediaKindLabel(run.kind);
/** The share its provider reports; 0 while it reports none. */
const progressOf = (run: Run): number => Math.max(0, Math.min(100, Math.round(Number(run.progress) || 0)));
const reasonOf = (run: Run): string => {
  if (run.status === 'queued') return studioQueueText(run).reason;
  if (run.status !== 'failed' || !run.error) return '';
  if (run.errorCode === 'MEDIA_TIMEOUT') return t('Timed out');
  return run.errorWorded ? run.error : errorSummary(run.error);
};

/** What is under way, the latest start first and what waits for its turn after it, then what ended, the latest first. */
export function inOrder(generating: readonly Run[], failed: readonly Run[], done: readonly Run[]): Run[] {
  const latest = (at: 'startedAt' | 'endedAt') => (a: Run, b: Run) => (b[at] ?? 0) - (a[at] ?? 0);
  return [
    ...generating.filter((run) => run.status === 'running').sort(latest('startedAt')),
    ...generating.filter((run) => run.status === 'queued'),
    ...[...failed, ...done].sort(latest('endedAt')),
  ];
}

/** The small picture of each result: by its address, and read as the Studio reads its own where that shows none. */
function useThumbnails(assets: MediaAsset[]) {
  const api = window.mixdogDesktop;
  const active = useSurfaceActive();
  const { thumbs, hydration } = useStudioThumbnailState();
  const { assetUrl, laneReady, localTransport, markUrlBroken } = useStudioMediaUrls(api, active);
  const unshown = useMemo(() => assets.filter(({ id }) => !assetUrl(id, 'thumb')), [assets, assetUrl]);
  useStudioThumbnailHydration({
    state: hydration,
    active,
    api,
    assetUrl,
    captureVideoPoster: posterFromVideo,
    laneReady,
    localTransport,
    visibleAssets: unshown,
  });
  return {
    urlOf: (id: string) => thumbs[id] || assetUrl(id, 'thumb'),
    onError: (id: string) => markUrlBroken(id, 'thumb'),
  };
}

function RunElapsed({ startedAt }: { startedAt: number }) {
  const place = useRef<HTMLTimeElement>(null);
  const now = useClock(true, place);
  return (
    <time ref={place} className="agent-activity-elapsed session-outputs-state" data-state="running">
      {studioClock(Math.floor(Math.max(0, now - startedAt) / 1000))}
    </time>
  );
}

const state = (text: string, tone?: 'running' | 'failed') => (
  <span className="agent-activity-elapsed session-outputs-state" data-state={tone}>
    {text}
  </span>
);

/** The end of a run's line: how far it is and for how long, or what it left and when. */
function RunState({ run, thumbnail }: { run: Run; thumbnail: ReactNode }) {
  if (run.status === 'queued') return state(studioQueueText(run).state);
  if (run.status === 'running') {
    const progress = progressOf(run);
    return (
      <>
        {progress > 0 && (
          <>
            <span className="agent-row-steps" data-active="true">
              {progress}%
            </span>
            <span className="agent-row-meta-sep" aria-hidden="true">
              ·
            </span>
          </>
        )}
        {run.startedAt ? <RunElapsed startedAt={run.startedAt} /> : state(t('Generating'), 'running')}
      </>
    );
  }
  return (
    <>
      {thumbnail}
      {run.status === 'failed'
        ? state(t('Failed'), 'failed')
        : Boolean(run.endedAt) && state(sessionOutputAge(run.endedAt as number, Date.now()))}
    </>
  );
}

function RunSign({ run }: { run: Run }) {
  if (run.status === 'running') return <StepRing fraction={1} glyph="active" />;
  if (run.status === 'queued') return <Hourglass size={14} />;
  if (run.status === 'failed') return <span className="composer-readout-dot" />;
  const Icon = KIND_ICONS[run.kind] ?? Image;
  return <Icon size={14} />;
}

function RunItem({
  run,
  thumbnail,
  cancelling,
  onOpen,
  onCancel,
}: {
  run: Run;
  thumbnail: ReactNode;
  /** Its cancel is asked for, or nothing can be asked now. */
  cancelling: boolean;
  /** Absent where the Studio cannot be opened from. */
  onOpen?(): void;
  onCancel(): void;
}) {
  const name = nameOf(run);
  const reason = reasonOf(run);
  const going = mediaJobInFlight(run);
  const progress = run.status === 'running' ? progressOf(run) : 0;
  const cancel = t('Cancel generation');
  return (
    // biome-ignore lint/a11y/useSemanticElements: tag must stay a div; <li> would bring list styling into the row's grid
    <div className={`composer-island-agent-item${going ? ' session-outputs-row' : ''}`} role="listitem">
      <button
        type="button"
        className="schedules-row workflows-agent-summary-row agent-pool-row"
        title={name}
        disabled={!onOpen}
        onClick={onOpen}
      >
        <span className="agent-row-ring" aria-hidden="true">
          <RunSign run={run} />
        </span>
        <span className="schedules-row-copy">
          <span className="agent-pool-heading">
            <b className="agent-pool-name">{name}</b>
            {progress > 0 && (
              <span className="studio-run-meter" aria-hidden="true">
                <i style={{ width: `${progress}%` }} />
              </span>
            )}
          </span>
          {reason && (
            <small className="studio-run-reason" title={reason}>
              {reason}
            </small>
          )}
        </span>
        <span className="agent-activity-status">
          <RunState run={run} thumbnail={thumbnail} />
        </span>
      </button>
      {going && (
        <button
          type="button"
          className="session-outputs-close studio-run-cancel"
          aria-label={`${cancel}: ${name}`}
          title={cancel}
          disabled={cancelling}
          onClick={onCancel}
        >
          <X size={16} aria-hidden="true" />
        </button>
      )}
    </div>
  );
}

function RunList({ runs, readOnly, onOpen }: { runs: Run[]; readOnly: boolean; onOpen?(): void }) {
  const list = useRef<HTMLDivElement>(null);
  useWholeRowList(list);
  const inFlight = useRef(new Set<string>());
  const [asked, setAsked] = useState<ReadonlySet<string>>(new Set());
  const pictures = runs.flatMap(({ assetId, kind }) => (assetId && kind !== 'audio' ? [`${kind}:${assetId}`] : []));
  const pictured = pictures.join(' ');
  const assets = useMemo(
    () =>
      pictured
        .split(' ')
        .filter(Boolean)
        .map((entry): MediaAsset => {
          const at = entry.indexOf(':');
          const kind = entry.slice(0, at) as MediaKind;
          return { id: entry.slice(at + 1), kind, lane: '', model: '', prompt: '', mime: '', bytes: 0, createdAt: 0 };
        }),
    [pictured]
  );
  const { urlOf, onError } = useThumbnails(assets);
  const cancel = async (id: string) => {
    if (inFlight.current.has(id)) return;
    inFlight.current.add(id);
    setAsked(new Set(inFlight.current));
    try {
      const answer = (await callCapability(window.mixdogDesktop, 'cancelMediaJob', [id])) as {
        alreadySubmitted?: boolean;
      } | null;
      if (answer?.alreadySubmitted) {
        showDesktopToast(t('Could not cancel — this generation was already submitted and will be charged.'), 'error');
      }
    } catch (reason) {
      showLocalizedErrorToast(reason, { scope: `studio:cancel:${id}` });
    } finally {
      inFlight.current.delete(id);
      setAsked(new Set(inFlight.current));
    }
  };
  const thumbnailOf = ({ assetId, kind }: Run) => {
    const url = assetId && kind !== 'audio' ? urlOf(assetId) : '';
    return url && assetId ? (
      <span className="studio-run-thumb">
        <img alt="" src={url} onError={() => onError(assetId)} />
      </span>
    ) : null;
  };
  return (
    // biome-ignore lint/a11y/useSemanticElements: tag must stay a div; <ul> would bring list styling into the grid
    <div
      ref={list}
      className="composer-island-pbody composer-island-jobs composer-island-agents schedules-list agent-pool-list"
      role="list"
      aria-label={t('Studio')}
    >
      {runs.map((run) => (
        <RunItem
          key={run.id}
          run={run}
          thumbnail={thumbnailOf(run)}
          cancelling={readOnly || asked.has(run.id)}
          onOpen={onOpen}
          onCancel={() => void cancel(run.id)}
        />
      ))}
    </div>
  );
}

/** The Studio's runs, from any window's Studio: the ones under way, and what the last ones left. */
export default function StudioPanel({ readOnly, close }: ComposerPanelProps) {
  const active = useSurfaceActive();
  const { generating, failed } = useStudioRuns(active);
  const entries = useSectionEntries('mediaJobs');
  const done = entries.flatMap(({ value }) => {
    const run = value as Run | null;
    return run?.status === 'done' && run.id ? [run] : [];
  });
  useMinuteTick(active && done.length > 0);
  const studio = useComposerElementActions()?.descriptors.get('studio');
  // A conversation's own window has no Studio to bring forward: its descriptor's onActivate does nothing.
  const show = separateSelf() ? undefined : studio?.onActivate;
  const open = () => {
    close();
    show?.(false);
  };
  const runs = inOrder(generating, failed, done);
  return (
    <>
      <IslandPanelHead
        chip={
          <>
            <Palette size={14} className="composer-island-seg-icon" aria-hidden="true" />
            {t('Studio')}
            <HeadFigures count={generating.length} mark={<StateMark working />} />
          </>
        }
        onClose={close}
      />
      {runs.length > 0 ? (
        <RunList runs={runs} readOnly={readOnly} onOpen={show && open} />
      ) : (
        <div className="composer-island-pbody">{t('No works yet.')}</div>
      )}
    </>
  );
}
