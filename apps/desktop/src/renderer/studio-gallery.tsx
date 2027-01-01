import {
  AlertTriangle,
  AudioLines,
  Ban,
  Check,
  Download,
  Ellipsis,
  Hourglass,
  Image as ImageIcon,
  ImagePlus,
  Paperclip,
  RotateCcw,
  SquareCheck,
  Trash2,
  Video,
  X,
  Zap,
} from 'lucide-react';
import { openConnectorsTab, openDreaminaSettings } from './connector-connect';
import { openProviderSettings } from './open-provider-settings-event';
import { emptyStateHost } from './empty-state-host';
import { ErrorNotice } from './ErrorNotice';
import { studioNoProviderText } from './studio-composer-notice';
import {
  type CSSProperties,
  type DragEvent,
  Fragment,
  type ReactNode,
  type RefObject,
  type UIEvent,
  useCallback,
  useEffect,
  useMemo,
  useState,
} from 'react';
import {
  elementMenuPoint,
  isContextMenuKey,
  pointerMenuPoint,
  ScmContextMenu,
  type ScmContextMenuItem,
  type ScmContextMenuState,
} from './ScmContextMenu';
import { useMobileBack } from './mobile-back';
import { useScrollProgress } from './scroll-progress';
import { usePhoneSurfaceMarked } from './mobile-surface';
import { isSshConnectionWindow } from './desktop-connection';
import type { StudioBoard } from './studio-boards';
import type { StudioGridSection } from './studio-pane-layout';

import { ProgressSpinner } from './ProgressSpinner';
import { BrandTile } from './WorkspaceEmptyState';
import { t } from './i18n';
import { type JustifiedTile, mediaFrameRatio, studioGridColumns } from './studio-gallery-layout';
import type { StudioMediaJob } from './studio-media-types';
import type { StudioActionState } from './studio-pane-asset-routes';
import {
  assetLabel,
  creditsLeftText,
  mediaCountLabel,
  mediaJobCount,
  mediaKindLabel,
  studioClock,
  studioQueueText,
  type MediaAsset,
  type MediaKind,
} from './studio-support';
import { emptyRowStyle, useStudioRowWindow } from './studio-row-window';
import type { StudioSharpPicture } from './studio-sharp-pictures';
import { StudioThumbnail } from './studio-thumbnail';
import { byFinger } from './touch-gestures';
import { Slider } from './ui/slider';

function tileStyle(tile: JustifiedTile, lastRow: boolean, gridWidth: number): CSSProperties {
  // Flex ratios make every tile follow a live pane resize in the same frame;
  // the trailing row keeps proportional widths instead of filling the line.
  // Shares that add up to less than 1 would leave part of the line empty.
  const ratio = Number((tile.height > 0 ? tile.width / tile.height : 1).toFixed(4));
  return lastRow
    ? {
        width: `${Number(((tile.width / Math.max(1, gridWidth)) * 100).toFixed(3))}%`,
        aspectRatio: String(ratio),
      }
    : { flexGrow: Math.round(ratio * 1e4), flexBasis: 0, aspectRatio: String(ratio) };
}

function tileSizeBucket(width: number): 'tiny' | 'compact' | 'wide' {
  if (width < 130) return 'tiny';
  return width < 210 ? 'compact' : 'wide';
}

function pendingBox(tile: JustifiedTile, entry: StudioMediaJob, rowHeight: number) {
  const width = Math.floor(tile.width || rowHeight * mediaFrameRatio(entry));
  return { width, size: tileSizeBucket(width) };
}

function jobProgress(entry: StudioMediaJob): number {
  return entry.status === 'running' ? Math.max(0, Math.min(100, Number(entry.progress) || 0)) : 0;
}

function jobElapsed(entry: StudioMediaJob): string {
  const seconds = Math.floor(Math.max(0, entry.startedAt ? Date.now() - entry.startedAt : 0) / 1_000);
  return studioClock(seconds);
}

function PendingTile({
  pending,
  tile,
  lastRow,
  gridWidth,
  rowHeight,
  onCancel,
  onDismiss,
  onRetry,
}: {
  pending: StudioMediaJob;
  tile: JustifiedTile;
  lastRow: boolean;
  gridWidth: number;
  rowHeight: number;
  onCancel: (id: string) => void;
  onDismiss: (id: string) => void;
  onRetry: (entry: StudioMediaJob) => void;
}) {
  const box = pendingBox(tile, pending, rowHeight);
  const progress = jobProgress(pending);
  const determinate = progress > 0;
  // A run waiting for its provider's free slot has no clock and no rail yet.
  const waiting = pending.status === 'queued';
  const queue = waiting ? studioQueueText(pending) : null;
  const timing = queue ? queue.state : jobElapsed(pending);
  const queuedReference = pending.request?.references[0];
  const queuedPrompt = pending.request?.prompt || pending.prompt || '';
  const count = mediaJobCount(pending);
  const stateLabel = queue ? [queue.state, queue.reason].filter(Boolean).join('. ') : t('Generating');
  const timedOut = pending.errorCode === 'MEDIA_TIMEOUT';
  return (
    <figure
      aria-live="polite"
      className={`studio-tile studio-tile--pending${pending.status === 'failed' ? ' studio-tile--failed' : ''}${waiting ? ' studio-tile--waiting' : ''}`}
      data-studio-asset-id={pending.id}
      data-studio-prompt={queuedPrompt || undefined}
      data-size={box.size}
      style={tileStyle(tile, lastRow, gridWidth)}
    >
      {pending.status === 'failed' && (
        <div className="studio-tile-open">
          <ErrorNotice
            {...(pending.error && !pending.errorWorded
              ? { error: pending.error }
              : { summary: pending.error || t('Generation failed') })}
            {...(timedOut ? { summary: t('Timed out') } : {})}
            recovery={timedOut || pending.errorCode === 'MEDIA_CREDIT_LIMIT' ? '' : undefined}
            onRetry={pending.request ? () => onRetry(pending) : undefined}
            action={
              pending.errorCode === 'MEDIA_CREDIT_LIMIT' ? (
                <button type="button" onClick={openDreaminaSettings}>
                  {t('Change limit')}
                </button>
              ) : undefined
            }
            onDismiss={() => onDismiss(pending.id)}
          />
        </div>
      )}
      {pending.status !== 'failed' && (
        <>
          <div
            className="studio-tile-open"
            role="img"
            aria-label={queuedPrompt ? `${stateLabel}: ${queuedPrompt}` : stateLabel}
          >
            {queuedReference ? <img className="studio-pending-reference" src={queuedReference.url} alt="" /> : null}
            {/* One plate per result the run returns, side by side as they will land. */}
            {count > 1 ? (
              <span className="studio-pending-slots" aria-hidden="true">
                {Array.from({ length: count }, (_, index) => (
                  // biome-ignore lint/suspicious/noArrayIndexKey: the plates are interchangeable positions
                  <span key={index} />
                ))}
              </span>
            ) : null}
            {queue?.reason || queuedPrompt ? (
              <p className="studio-pending-prompt">{queue?.reason || queuedPrompt}</p>
            ) : null}
            {/* A lane-reported percentage gets a determinate rail;
              everything else remains honestly indeterminate. */}
            <div className="studio-pending-foot">
              <span className="studio-pending-meta">
                <span>{count > 1 ? `${mediaCountLabel(pending.kind, count)} · ${timing}` : timing}</span>
                {determinate ? <span>{progress}%</span> : null}
              </span>
              <span
                className={`studio-pending-bar${determinate || waiting ? '' : ' studio-pending-bar--idle'}`}
                role="progressbar"
                aria-valuenow={determinate ? progress : undefined}
                aria-valuemin={0}
                aria-valuemax={100}
              >
                <span style={determinate ? { width: `${progress}%` } : undefined} />
              </span>
            </div>
          </div>
          <div className="studio-pending-head">
            <span
              className="studio-pending-chip"
              role="img"
              aria-label={
                waiting
                  ? stateLabel
                  : determinate
                    ? t('Generating, {{progress}}%, {{elapsed}} elapsed', { progress, elapsed: timing })
                    : t('Generating, {{elapsed}} elapsed', { elapsed: timing })
              }
            >
              {waiting ? (
                <Hourglass size={14} aria-hidden="true" />
              ) : (
                <ProgressSpinner size={14} className="studio-spinner" aria-hidden="true" />
              )}
            </span>
            <button
              type="button"
              className="studio-pending-cancel"
              aria-label={t('Cancel generation')}
              onClick={() => onCancel(pending.id)}
            >
              <Ban size={12} aria-hidden="true" />
              <span>{t('Cancel')}</span>
            </button>
          </div>
        </>
      )}
    </figure>
  );
}

/** A tile's place among the results of one run that sit side by side in its row. */
function bundlePlace(row: readonly JustifiedTile[], index: number): 'start' | 'mid' | 'end' | undefined {
  const runOf = (at: number) => {
    const asset = row[at]?.asset;
    return asset?.jobId && asset.outputIndex !== undefined ? asset.jobId : '';
  };
  const run = runOf(index);
  if (!run) return undefined;
  const before = runOf(index - 1) === run;
  const after = runOf(index + 1) === run;
  if (before && after) return 'mid';
  if (after) return 'start';
  return before ? 'end' : undefined;
}

/** A phone's tile narrower than twice its ⋯ leaves the ⋯ out: the button would cover the picture and take the tap that
 *  opens it. The opened picture has the same actions. */
const PHONE_MORE_MIN_WIDTH = 76;

const KIND_ICONS = { image: ImageIcon, video: Video, audio: AudioLines } as const;

/** An open board that holds results of other kinds only. */
function boardLacksText(kind: MediaKind, name: string): string {
  if (kind === 'video') return t('No videos in “{{name}}” yet', { name });
  return kind === 'audio' ? t('No audio in “{{name}}” yet', { name }) : t('No images in “{{name}}” yet', { name });
}

/** The slider's stops run from many small pictures to few large ones, the sizes the other way round. */
function sizeSteps(tileSize: number, tileSizes: readonly number[], onTileSizeChange: (size: number) => void) {
  const last = tileSizes.length - 1;
  return {
    max: last,
    value: last - Math.max(0, tileSizes.indexOf(tileSize)),
    sizeAt: (stop: number) => tileSizes[last - Math.max(0, Math.min(last, stop))] ?? tileSizes[1],
    pick(stop: number) {
      const next = this.sizeAt(stop);
      if (next !== undefined) onTileSizeChange(next);
    },
  };
}

/** A phone's picture size: a bar under the strip, where a conversation has its find bar. */
function StudioSizeBar({
  tileSize,
  tileSizes,
  onTileSizeChange,
  onClose,
}: {
  tileSize: number;
  tileSizes: readonly number[];
  onTileSizeChange: (size: number) => void;
  onClose: () => void;
}) {
  useMobileBack(true, onClose);
  const steps = sizeSteps(tileSize, tileSizes, onTileSizeChange);
  return (
    <div className="conversation-find-anchor" data-docked="true">
      <div className="terminal-find">
        <Slider
          label={t('Thumbnail size')}
          max={steps.max}
          value={steps.value}
          format={(stop) => String(studioGridColumns(steps.sizeAt(stop) ?? tileSize, true))}
          onChange={(stop) => steps.pick(stop)}
        />
        <button
          type="button"
          className="terminal-find-button"
          aria-label={t('Close')}
          data-tooltip={t('Close')}
          onClick={onClose}
        >
          <X size={16} aria-hidden="true" />
        </button>
      </div>
    </div>
  );
}

/** A PC's row over the gallery; a phone has these in its top strip (studio-strip-tools.tsx) and its composer. */
function StudioTopbar({
  balance,
  kind,
  kindCounts,
  kindsOffered,
  selecting,
  selectable,
  tileSize,
  tileSizes,
  cleanup,
  onKindChange,
  onSelectMode,
  onTileSizeChange,
}: {
  balance: number | string | null;
  kind: MediaKind;
  /** How many results each kind holds in the open board, once its first page is read. */
  kindCounts: Partial<Record<MediaKind, number>>;
  kindsOffered: MediaKind[];
  selecting: boolean;
  selectable: boolean;
  tileSize: number;
  tileSizes: readonly number[];
  cleanup: ReactNode;
  onKindChange: (kind: MediaKind) => void;
  onSelectMode: () => void;
  onTileSizeChange: (size: number) => void;
}) {
  const steps = sizeSteps(tileSize, tileSizes, onTileSizeChange);
  return (
    <div className="studio-topbar">
      {/* Only offer what the signed-in providers can produce: one kind hides
        the toggle, none hides it entirely. */}
      {/* biome-ignore lint/a11y/useSemanticElements: tag must stay a div; a fieldset would change layout and styling */}
      <div
        className="studio-kind"
        data-empty={kindsOffered.length > 1 ? undefined : 'true'}
        role="group"
        aria-label={t('Media kind')}
        aria-hidden={kindsOffered.length > 1 ? undefined : true}
      >
        {kindsOffered.map((value) => {
          const Icon = KIND_ICONS[value];
          return (
            <button
              key={value}
              type="button"
              className={kind === value ? 'active' : ''}
              aria-pressed={kind === value}
              onClick={() => onKindChange(value)}
            >
              <Icon size={14} aria-hidden="true" />
              {mediaKindLabel(value)}
              {kindCounts[value] !== undefined && <span className="studio-kind-count">{kindCounts[value]}</span>}
            </button>
          );
        })}
      </div>
      <div className="studio-topbar-tools">
        {balance !== null && (
          <span className="studio-balance" data-tooltip={t('Dreamina credits left')}>
            <Zap size={14} aria-hidden="true" />
            {creditsLeftText(balance)}
          </span>
        )}
        <label className="studio-density" aria-label={t('Thumbnail size')}>
          <input
            type="range"
            min={0}
            max={steps.max}
            step={1}
            value={steps.value}
            onChange={(event) => steps.pick(Number(event.currentTarget.value))}
          />
        </label>
        {!selecting && (
          <button
            type="button"
            className="mx-icon-button studio-select-mode"
            aria-label={t('Select')}
            data-tooltip={t('Select')}
            disabled={!selectable}
            onClick={onSelectMode}
          >
            <SquareCheck size={16} aria-hidden="true" />
          </button>
        )}
        {cleanup}
      </div>
    </div>
  );
}

function StudioAssetTile({
  asset,
  tile,
  lastRow,
  gridWidth,
  assetIndex,
  eagerThumbnailCount,
  selected,
  selecting,
  checked,
  narrowPane,
  localTransport,
  mediaForeground,
  hovering,
  assetUrl,
  thumb,
  thumbFailed,
  thumbSeen,
  duration,
  bundle,
  modelLabel,
  referenceAction,
  menuOpen,
  onDelete,
  onHoverEnd,
  onHoverStart,
  onOpen,
  onOpenMenu,
  onRegenerate,
  onSave,
  onThumbnailError,
  onThumbnailLoad,
  onThumbnailStall,
  onToggleChecked,
  onUseAsReference,
  phone,
  sharp,
  dragging,
  onDragStart,
}: {
  asset: MediaAsset;
  tile: JustifiedTile;
  lastRow: boolean;
  gridWidth: number;
  assetIndex: number;
  eagerThumbnailCount: number;
  selected: boolean;
  selecting: boolean;
  checked: boolean;
  narrowPane: boolean;
  localTransport: boolean;
  mediaForeground: boolean;
  hovering: boolean;
  assetUrl: (assetId: string, variant: 'thumb' | 'original') => string;
  thumb: string | undefined;
  thumbFailed: boolean;
  thumbSeen: boolean;
  duration: number | undefined;
  /** Its place among the results of one run shown side by side in its row. */
  bundle: 'start' | 'mid' | 'end' | undefined;
  modelLabel: string;
  referenceAction: StudioActionState;
  /** Its menu is open. */
  menuOpen: boolean;
  onDelete: (asset: MediaAsset) => void;
  onHoverEnd: (assetId: string) => void;
  onHoverStart: (asset: MediaAsset) => void;
  onOpen: (asset: MediaAsset) => void;
  onOpenMenu: (asset: MediaAsset, point: { x: number; y: number }, alignEnd?: boolean) => void;
  onRegenerate: (asset: MediaAsset) => void;
  onSave: (asset: MediaAsset) => void;
  onThumbnailError: (assetId: string) => void;
  onThumbnailLoad: (asset: MediaAsset) => void;
  onThumbnailStall: (assetId: string) => void;
  /** `extend`: Shift was held, checking every work from the last one clicked. */
  onToggleChecked: (asset: MediaAsset, extend: boolean) => void;
  onUseAsReference: (asset: MediaAsset) => void;
  phone: boolean;
  /** Its picture in the size the detail view shows, for a tile drawn over its thumbnail's. */
  sharp?: StudioSharpPicture;
  dragging: boolean;
  onDragStart?: (event: DragEvent<HTMLElement>, asset: MediaAsset) => void;
}) {
  // Mount at most one local decoder. Remote hover previews would
  // stream originals repeatedly, and narrow panes keep the still
  // to avoid the renderer GPU exhaustion this guard fixed.
  const hoverPreview = !narrowPane && asset.kind === 'video' && localTransport;
  const eagerLocalImage = localTransport && asset.kind === 'image' && assetIndex < eagerThumbnailCount;
  const seconds = asset.durationSeconds || duration;
  // A tile taken out of the page under the pointer hears no leave.
  useEffect(() => (hovering ? () => onHoverEnd(asset.id) : undefined), [hovering, onHoverEnd, asset.id]);
  return (
    <figure
      className={`studio-tile ${selected ? 'selected' : ''}${checked ? ' checked' : ''}`}
      data-studio-asset-id={asset.id}
      data-size={tileSizeBucket(tile.width)}
      data-bundle={bundle}
      data-reordering={dragging ? 'true' : undefined}
      data-drag-handle={onDragStart ? '' : undefined}
      style={tileStyle(tile, lastRow, gridWidth)}
      draggable={Boolean(onDragStart)}
      onDragStart={onDragStart && ((event) => onDragStart(event, asset))}
    >
      <button
        type="button"
        className="studio-tile-open"
        // No hover tooltip: the label holds the whole prompt, which would cover the neighbouring works.
        data-tooltip=""
        onClick={(event) => (selecting ? onToggleChecked(asset, event.shiftKey) : onOpen(asset))}
        aria-pressed={selecting ? checked : undefined}
        aria-label={
          selecting
            ? t('Select {{kind}}: {{prompt}}', { kind: t(asset.kind), prompt: asset.prompt })
            : t('Open {{kind}}: {{prompt}}', { kind: t(asset.kind), prompt: asset.prompt })
        }
        onContextMenu={
          selecting
            ? undefined
            : (event) => {
                event.preventDefault();
                onOpenMenu(asset, pointerMenuPoint(event));
              }
        }
        onKeyDown={
          selecting
            ? undefined
            : (event) => {
                if (!isContextMenuKey(event)) return;
                event.preventDefault();
                onOpenMenu(asset, elementMenuPoint(event.currentTarget));
              }
        }
        onMouseEnter={hoverPreview ? (event) => !byFinger(event) && onHoverStart(asset) : undefined}
        onMouseLeave={hoverPreview ? () => onHoverEnd(asset.id) : undefined}
      >
        {mediaForeground && hoverPreview && hovering && assetUrl(asset.id, 'original') ? (
          <video src={assetUrl(asset.id, 'original')} muted loop autoPlay playsInline preload="metadata" />
        ) : null}
        {/* A sound has no picture: its tile reads the words it speaks or the music it describes. */}
        {asset.kind === 'audio' ? <span className="studio-tile-audio-text">{asset.prompt}</span> : null}
        <StudioThumbnail
          src={asset.kind === 'audio' ? '' : thumb || (eagerLocalImage ? '' : assetUrl(asset.id, 'thumb'))}
          kind={asset.kind}
          eager={assetIndex < eagerThumbnailCount}
          pending={eagerLocalImage && !thumb && !thumbFailed}
          seen={thumbSeen}
          width={tile.width}
          sharp={sharp}
          // A missing media route falls back tile-by-tile through RPC.
          onError={thumb ? undefined : () => onThumbnailError(asset.id)}
          // A cold custom-protocol rendition may still be live; start
          // local fallback without unmounting that direct request.
          onStall={
            localTransport &&
            asset.kind === 'video' &&
            assetIndex < eagerThumbnailCount &&
            !thumb &&
            assetUrl(asset.id, 'thumb')
              ? () => onThumbnailStall(asset.id)
              : undefined
          }
          onLoad={() => onThumbnailLoad(asset)}
        />
        {asset.warning ? (
          <span
            className="studio-tile-warning"
            role="note"
            aria-label={t('Warning: {{warning}}', { warning: asset.warning })}
            data-tooltip={asset.warning}
          >
            <AlertTriangle size={12} aria-hidden="true" />
            <span>{t('Warning')}</span>
          </span>
        ) : null}
        {seconds ? <span className="studio-tile-badge">{seconds}s</span> : null}
      </button>
      {selecting ? (
        <span className="studio-tile-check" aria-hidden="true">
          {checked ? <Check size={14} /> : null}
        </span>
      ) : phone && tile.width < PHONE_MORE_MIN_WIDTH ? null : (
        <div className="studio-tile-actions">
          <button
            type="button"
            aria-label={t('Use as reference')}
            aria-busy={referenceAction.busy || undefined}
            data-tooltip={
              referenceAction.busy
                ? referenceAction.reason
                : referenceAction.enabled
                  ? t('Use as reference')
                  : referenceAction.reason || t('Use as reference')
            }
            disabled={!referenceAction.enabled || Boolean(referenceAction.busy)}
            onClick={() => onUseAsReference(asset)}
          >
            {referenceAction.busy ? (
              <ProgressSpinner size={16} className="studio-spinner" aria-hidden="true" />
            ) : asset.kind === 'image' ? (
              <ImagePlus size={16} aria-hidden="true" />
            ) : (
              <Paperclip size={16} aria-hidden="true" />
            )}
          </button>
          <button
            type="button"
            aria-label={t('Regenerate')}
            data-tooltip={t('Regenerate')}
            disabled={!asset.prompt.trim()}
            onClick={() => onRegenerate(asset)}
          >
            <RotateCcw size={16} aria-hidden="true" />
          </button>
          <button type="button" aria-label={t('Download')} data-tooltip={t('Download')} onClick={() => onSave(asset)}>
            <Download size={16} aria-hidden="true" />
          </button>
          <button
            type="button"
            className="studio-tile-remove"
            aria-label={t('Delete')}
            data-tooltip={t('Delete')}
            onClick={() => onDelete(asset)}
          >
            <Trash2 size={16} aria-hidden="true" />
          </button>
          {/* Every action of the work, in a menu (a sheet on a phone): where the row above does not fit or
              nothing hovers, it is the only control on the tile. */}
          <button
            type="button"
            className="studio-tile-more"
            aria-label={t('More actions')}
            data-tooltip={t('More actions')}
            aria-haspopup="menu"
            aria-expanded={menuOpen}
            onClick={(event) => {
              const box = event.currentTarget.getBoundingClientRect();
              onOpenMenu(asset, { x: box.right, y: box.bottom + 4 }, true);
            }}
          >
            <Ellipsis size={16} aria-hidden="true" />
          </button>
        </div>
      )}
      {!selecting && (
        <span className="studio-tile-label" aria-hidden="true">
          <span className="studio-tile-label-text">
            {[seconds ? `${seconds}s` : '', modelLabel, String(asset.options?.aspectRatio || '')]
              .filter(Boolean)
              .join(' · ')}
          </span>
          {asset.credits ? (
            <span className="studio-tile-label-credits">
              <Zap size={12} aria-hidden="true" />
              {asset.credits.toLocaleString()}
            </span>
          ) : null}
        </span>
      )}
    </figure>
  );
}

/** A work moves into any board, a new one named on the spot, or out of the one it is in. */
function boardMenuItems(
  asset: MediaAsset,
  boards: readonly StudioBoard[],
  onMoveToBoard: (asset: MediaAsset, boardId: string) => void,
  onNewBoard: (asset: MediaAsset) => void
): ScmContextMenuItem[] {
  const current = boards.some((board) => board.id === asset.boardId) ? asset.boardId : '';
  return [
    {
      id: 'board',
      label: current ? t('Move to board') : t('Add to board'),
      children: [
        ...boards.map((board) => ({
          id: `board:${board.id}`,
          label: board.name,
          checked: board.id === current,
          onSelect: () => onMoveToBoard(asset, board.id),
        })),
        {
          id: 'board:new',
          label: t('New board…'),
          separatorBefore: boards.length > 0,
          onSelect: () => onNewBoard(asset),
        },
        ...(current
          ? [
              {
                id: 'board:none',
                label: t('Remove from board'),
                separatorBefore: true,
                onSelect: () => onMoveToBoard(asset, ''),
              },
            ]
          : []),
      ],
    },
  ];
}

export function StudioGallery({
  assetUrl,
  balance,
  boards,
  openBoard,
  onMoveToBoard,
  onNewBoard,
  makeVideoState,
  onMakeVideo,
  onCopyPrompt,
  onOpenFolder,
  onSelectFrom,
  checkedIds,
  cleanup,
  durations,
  eagerThumbnailCount,
  failedThumbs,
  wasThumbLoaded,
  gridMotionReady,
  gridRef,
  gridWidth,
  hasAvailableLane,
  hoverId,
  kind,
  kindCounts,
  kindsOffered,
  layoutSections,
  loading,
  localTransport,
  mediaForeground,
  narrowPane,
  pendingJobs,
  resultsRef,
  rowHeight,
  selectedId,
  selecting,
  thumbs,
  tileSize,
  tileSizes,
  visibleAssets,
  onCancel,
  onDelete,
  onDismiss,
  onHoverEnd,
  onHoverStart,
  modelLabel,
  onKindChange,
  onOpen,
  onRegenerate,
  onResultsScroll,
  onRetry,
  onSave,
  onSelectMode,
  onThumbnailError,
  onThumbnailLoad,
  onThumbnailStall,
  onTileSizeChange,
  onToggleChecked,
  onUseAsReference,
  referenceActionState,
  sharpOf,
  sizing = false,
  onSizingEnd,
  draggingId = '',
  onTileDragStart,
}: {
  assetUrl: (assetId: string, variant: 'thumb' | 'original') => string;
  /** The credits a connector account has left, shown over the gallery. */
  balance: number | string | null;
  boards: readonly StudioBoard[];
  /** The open board, null when every result shows. */
  openBoard: StudioBoard | null;
  /** Moves `asset` into board `boardId` ('' = out of its board). */
  onMoveToBoard: (asset: MediaAsset, boardId: string) => void;
  /** Asks for a new board's name and moves `asset` into it. */
  onNewBoard: (asset: MediaAsset) => void;
  /** Whether a lane makes a video from this work, and why not when it cannot. */
  makeVideoState: (asset: MediaAsset) => StudioActionState;
  onMakeVideo: (asset: MediaAsset) => void;
  onCopyPrompt: (asset: MediaAsset) => void;
  onOpenFolder: (asset: MediaAsset) => void;
  /** Starts selecting with `asset` checked. */
  onSelectFrom: (asset: MediaAsset) => void;
  checkedIds: ReadonlySet<string>;
  cleanup: ReactNode;
  durations: Record<string, number>;
  eagerThumbnailCount: number;
  failedThumbs: Record<string, boolean>;
  wasThumbLoaded?: (assetId: string) => boolean;
  gridMotionReady: boolean;
  gridRef: RefObject<HTMLDivElement | null>;
  gridWidth: number;
  hasAvailableLane: boolean;
  hoverId: string;
  kind: MediaKind;
  kindCounts: Partial<Record<MediaKind, number>>;
  kindsOffered: MediaKind[];
  layoutSections: StudioGridSection[];
  loading: boolean;
  localTransport: boolean;
  mediaForeground: boolean;
  narrowPane: boolean;
  pendingJobs: StudioMediaJob[];
  resultsRef: RefObject<HTMLDivElement | null>;
  rowHeight: number;
  selectedId: string;
  selecting: boolean;
  thumbs: Record<string, string>;
  tileSize: number;
  tileSizes: readonly number[];
  visibleAssets: MediaAsset[];
  onCancel: (id: string) => void;
  onDelete: (asset: MediaAsset) => void;
  onDismiss: (id: string) => void;
  onHoverEnd: (assetId: string) => void;
  onHoverStart: (asset: MediaAsset) => void;
  /** The model's name as its lane lists it. */
  modelLabel: (asset: MediaAsset) => string;
  onKindChange: (kind: MediaKind) => void;
  onOpen: (asset: MediaAsset) => void;
  onRegenerate: (asset: MediaAsset) => void;
  onResultsScroll: (event: UIEvent<HTMLDivElement>) => void;
  onRetry: (entry: StudioMediaJob) => void;
  onSave: (asset: MediaAsset) => void;
  onSelectMode: () => void;
  onThumbnailError: (assetId: string) => void;
  onThumbnailLoad: (asset: MediaAsset) => void;
  onThumbnailStall: (assetId: string) => void;
  onTileSizeChange: (size: number) => void;
  /** `range`: the works in gallery order when Shift was held, to check every one from the last clicked. */
  onToggleChecked: (asset: MediaAsset, range?: readonly MediaAsset[]) => void;
  onUseAsReference: (asset: MediaAsset) => void;
  /** Shared availability, disabled reason, and busy state for "Use as reference". */
  referenceActionState?: (asset: MediaAsset) => StudioActionState;
  /** A picture in the size the detail view shows, for a phone's tile drawn over its thumbnail's. */
  sharpOf: (asset: MediaAsset) => StudioSharpPicture;
  /** A phone's size bar is open. */
  sizing?: boolean;
  onSizingEnd: () => void;
  /** The work being dragged toward the slots. */
  draggingId?: string;
  /** A work dragged toward the slots, where it joins as Use as reference adds it. */
  onTileDragStart?: (event: DragEvent<HTMLElement>, asset: MediaAsset) => void;
}) {
  useScrollProgress(resultsRef, ':scope > .transcript-scroll-fade');
  const nearRow = useStudioRowWindow(resultsRef, layoutSections);
  // The viewer gives the focus back to the tile of the work it showed last, once it has closed.
  const [viewedId, setViewedId] = useState(selectedId);
  if (selectedId && selectedId !== viewedId) setViewedId(selectedId);
  const pendingById = useMemo(() => new Map(pendingJobs.map((entry) => [entry.id, entry])), [pendingJobs]);
  const assetIndexById = useMemo(
    () => new Map(visibleAssets.map((asset, index) => [asset.id, index])),
    [visibleAssets]
  );
  const [openMenu, setOpenMenu] = useState<{ asset: MediaAsset; x: number; y: number; alignEnd?: boolean } | null>(
    null
  );
  const closeContextMenu = useCallback(() => setOpenMenu(null), []);
  const phone = usePhoneSurfaceMarked();
  const resolveReferenceAction = useCallback(
    (asset: MediaAsset): StudioActionState =>
      referenceActionState ? referenceActionState(asset) : { enabled: true, reason: '' },
    [referenceActionState]
  );
  const openAssetMenu = useCallback((asset: MediaAsset, point: { x: number; y: number }, alignEnd?: boolean) => {
    setOpenMenu({ asset, x: point.x, y: point.y, alignEnd });
  }, []);
  const contextMenu: ScmContextMenuState | null = openMenu
    ? (() => {
        const liveAsset = visibleAssets.find((entry) => entry.id === openMenu.asset.id) ?? openMenu.asset;
        const refState = resolveReferenceAction(liveAsset);
        const videoState = liveAsset.kind === 'video' ? null : makeVideoState(liveAsset);
        const look = liveAsset.kind === 'audio' ? '' : thumbs[liveAsset.id] || assetUrl(liveAsset.id, 'thumb');
        return {
          label: assetLabel(liveAsset),
          // A phone's sheet names the work by what made it, after its picture.
          heading: phone
            ? [modelLabel(liveAsset), String(liveAsset.options?.aspectRatio || '')].filter(Boolean).join(' · ') ||
              undefined
            : undefined,
          headingLeading: look ? <img className="studio-sheet-thumb" src={look} alt="" draggable={false} /> : undefined,
          x: openMenu.x,
          y: openMenu.y,
          alignEnd: openMenu.alignEnd,
          items: [
            { id: 'open', label: t('Open'), onSelect: () => onOpen(liveAsset) },
            {
              id: 'use-as-reference',
              label: refState.busy ? t('Loading original…') : t('Use as reference'),
              disabled: !refState.enabled || Boolean(refState.busy),
              title: refState.enabled ? undefined : refState.reason,
              onSelect: () => onUseAsReference(liveAsset),
            },
            ...(videoState
              ? [
                  {
                    id: 'to-video',
                    label: t('To video'),
                    disabled: !videoState.enabled || Boolean(videoState.busy),
                    title: videoState.enabled ? undefined : videoState.reason,
                    onSelect: () => onMakeVideo(liveAsset),
                  },
                ]
              : []),
            {
              id: 'regenerate',
              label: t('Regenerate'),
              disabled: !liveAsset.prompt.trim(),
              onSelect: () => onRegenerate(liveAsset),
            },
            {
              id: 'save',
              label: localTransport ? t('Download') : t('Save'),
              separatorBefore: true,
              onSelect: () => onSave(liveAsset),
            },
            // The file's folder is at hand only where the file is: this computer, or a server's Files tree.
            ...(localTransport
              ? [
                  {
                    id: 'open-folder',
                    label: isSshConnectionWindow() ? t('Reveal in Files') : t('Open folder'),
                    onSelect: () => onOpenFolder(liveAsset),
                  },
                ]
              : []),
            {
              id: 'copy-prompt',
              label: t('Copy prompt'),
              disabled: !liveAsset.prompt.trim(),
              onSelect: () => onCopyPrompt(liveAsset),
            },
            { id: 'select', label: t('Select'), onSelect: () => onSelectFrom(liveAsset) },
            ...boardMenuItems(liveAsset, boards, onMoveToBoard, onNewBoard),
            {
              id: 'delete',
              label: t('Delete'),
              danger: true,
              separatorBefore: true,
              onSelect: () => onDelete(liveAsset),
            },
          ],
        };
      })()
    : null;
  const toggleChecked = useCallback(
    (asset: MediaAsset, extend: boolean) => onToggleChecked(asset, extend ? visibleAssets : undefined),
    [onToggleChecked, visibleAssets]
  );

  const holdsTiles = (index: number, row: readonly JustifiedTile[]) =>
    nearRow(index, row) || row.some(({ asset: { id } }) => pendingById.has(id) || id === viewedId || id === draggingId);
  let rowsBefore = 0;
  const noProviderNotice = !hasAvailableLane ? (
    <>
      <p>{studioNoProviderText(kind)}</p>
      <span className="studio-blank-links">
        <button type="button" onClick={openProviderSettings}>
          {t('Connect providers')}
        </button>
        <button type="button" onClick={openConnectorsTab}>
          {t('Set up connectors')}
        </button>
      </span>
    </>
  ) : null;

  return (
    <>
      {!phone && (
        <StudioTopbar
          balance={balance}
          kind={kind}
          kindCounts={kindCounts}
          kindsOffered={kindsOffered}
          selecting={selecting}
          selectable={visibleAssets.length > 0}
          tileSize={tileSize}
          tileSizes={tileSizes}
          cleanup={cleanup}
          onKindChange={onKindChange}
          onSelectMode={onSelectMode}
          onTileSizeChange={onTileSizeChange}
        />
      )}
      {phone && sizing && (
        <StudioSizeBar
          tileSize={tileSize}
          tileSizes={tileSizes}
          onTileSizeChange={onTileSizeChange}
          onClose={onSizingEnd}
        />
      )}
      {/* The session transcript's top fade (12-transcript.css), driven by the
        results scroller's position; see 19-studio.css for where it sits. */}
      <div className="transcript-scroll-fade" aria-hidden="true" />
      {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: label names the results region without adding a role, which would change screen-reader semantics */}
      <div className="studio-results" aria-label={t('Generated media')} ref={resultsRef} onScroll={onResultsScroll}>
        {visibleAssets.length === 0 && pendingJobs.length === 0 && loading && (
          <div className="studio-blank mx-empty-state" ref={emptyStateHost} role="status" aria-label={t('Loading…')}>
            <ProgressSpinner size={20} className="studio-spinner" aria-hidden="true" />
          </div>
        )}
        {visibleAssets.length === 0 && pendingJobs.length === 0 && !loading && openBoard && (
          <div className="studio-blank studio-blank--board mx-empty-state" ref={emptyStateHost}>
            {/* A board holding other kinds only lacks this one; the provider gap still shows under it. */}
            <strong>
              {openBoard.count > 0
                ? boardLacksText(kind, openBoard.name)
                : t('“{{name}}” is empty', { name: openBoard.name })}
            </strong>
            <p>
              {t('Move items here from their menu or selection mode. New generations here are added automatically.')}
            </p>
            {noProviderNotice}
          </div>
        )}
        {visibleAssets.length === 0 && pendingJobs.length === 0 && !loading && !openBoard && (
          <div className="studio-blank mx-empty-state" ref={emptyStateHost}>
            {/* Quiet brand watermark: empty secondary surfaces carry only the
            centered letterpress. The provider gap stays visible because it is
            a blocker, not canvas guidance. */}
            <span className="welcome-logo" aria-hidden="true">
              <BrandTile crop />
            </span>
            {noProviderNotice}
          </div>
        )}
        <div className="studio-grid" ref={gridRef} data-motion-ready={gridMotionReady ? 'true' : undefined}>
          {layoutSections.map((section) => {
            const firstRow = rowsBefore;
            rowsBefore += section.rows.length;
            return (
              <Fragment key={section.id}>
                {phone ? (
                  <h3 className="transcript-day-divider">
                    <time>{section.label}</time>
                  </h3>
                ) : (
                  <h3 className="studio-day-heading">{section.label}</h3>
                )}
                {section.rows.map((row, rowIndex) => {
                  const lastRow = rowIndex === section.rows.length - 1;
                  const key = row[0]?.asset.id || rowIndex;
                  if (!holdsTiles(firstRow + rowIndex, row)) {
                    return <div className="studio-grid-row" key={key} style={emptyRowStyle(row, lastRow, gridWidth)} />;
                  }
                  return (
                    <div className="studio-grid-row" key={key}>
                      {row.map((tile) => {
                        const pending = pendingById.get(tile.asset.id);
                        if (!pending) return null;
                        return (
                          <PendingTile
                            key={pending.id}
                            pending={pending}
                            tile={tile}
                            lastRow={lastRow}
                            gridWidth={gridWidth}
                            rowHeight={rowHeight}
                            onCancel={onCancel}
                            onDismiss={onDismiss}
                            onRetry={onRetry}
                          />
                        );
                      })}
                      {row.map((tile, tileIndex) => {
                        const asset = tile.asset;
                        if (pendingById.has(asset.id)) return null;
                        return (
                          <StudioAssetTile
                            key={asset.id}
                            asset={asset}
                            bundle={bundlePlace(row, tileIndex)}
                            modelLabel={modelLabel(asset)}
                            referenceAction={resolveReferenceAction(asset)}
                            menuOpen={openMenu?.asset.id === asset.id}
                            onRegenerate={onRegenerate}
                            onSave={onSave}
                            onUseAsReference={onUseAsReference}
                            tile={tile}
                            lastRow={lastRow}
                            gridWidth={gridWidth}
                            assetIndex={assetIndexById.get(asset.id) ?? 0}
                            eagerThumbnailCount={eagerThumbnailCount}
                            selected={selectedId === asset.id}
                            selecting={selecting}
                            checked={selecting && checkedIds.has(asset.id)}
                            narrowPane={narrowPane}
                            localTransport={localTransport}
                            mediaForeground={mediaForeground}
                            hovering={hoverId === asset.id}
                            assetUrl={assetUrl}
                            thumb={thumbs[asset.id]}
                            thumbFailed={Boolean(failedThumbs[asset.id])}
                            thumbSeen={wasThumbLoaded?.(asset.id) ?? false}
                            duration={durations[asset.id]}
                            onDelete={onDelete}
                            onHoverEnd={onHoverEnd}
                            onHoverStart={onHoverStart}
                            onOpen={onOpen}
                            onOpenMenu={openAssetMenu}
                            phone={phone}
                            sharp={phone && asset.kind === 'image' ? sharpOf(asset) : undefined}
                            onThumbnailError={onThumbnailError}
                            onThumbnailLoad={onThumbnailLoad}
                            onThumbnailStall={onThumbnailStall}
                            onToggleChecked={toggleChecked}
                            dragging={draggingId === asset.id}
                            onDragStart={selecting ? undefined : onTileDragStart}
                          />
                        );
                      })}
                    </div>
                  );
                })}
              </Fragment>
            );
          })}
        </div>
      </div>
      <ScmContextMenu state={contextMenu} onClose={closeContextMenu} />
    </>
  );
}
