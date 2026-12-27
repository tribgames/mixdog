import type { RefObject } from 'react';

import type { StudioModelEntry, StudioOptionRow, StudioSliderRow } from './studio-route-menu-model';
import { t } from './i18n';
import { usePhoneSurfaceMarked } from './mobile-surface';
import type { StudioSlotTarget } from './studio-attachments';
import type { StudioBoard } from './studio-boards';
import { type StudioCleanupRequest, StudioSelectionBar } from './studio-cleanup';
import { StudioComposer, StudioPhoneLine } from './studio-composer';
import { type StudioNotice, StudioNoticeLine } from './studio-composer-notice';
import type { StudioReference } from './studio-media-types';
import type { StudioRecentItem } from './studio-pane-references';
import type { StudioPrice } from './studio-price';
import { StudioRail } from './studio-rail';
import type { StudioKeptItem, StudioWayChoice } from './studio-reference-ways';
import type {
  MediaControls,
  MediaKind,
  MediaLane,
  StudioClip,
  StudioInput,
  StudioOptions,
  StudioRoom,
} from './studio-support';

export function StudioPaneDock({
  active,
  activeModel,
  allChecked,
  balance,
  block,
  boardId,
  boards,
  checkedIds,
  cleanUp,
  controls,
  deselectAll,
  displayClips,
  downloadChecked,
  dropping,
  durationSlider,
  errorNotice,
  exitSelection,
  fileInput,
  focused,
  generate,
  handleAddRecent,
  handleClearKept,
  handlePickedFiles,
  handleSlotMove,
  handleSlotRemove,
  keptCount,
  keptItems,
  kind,
  kindsOffered,
  lane,
  modelEmptyText,
  modelEntries,
  moveChecked,
  moveToNewBoard,
  onAddFiles,
  onForgetRecent,
  onKindChange,
  onOpenReference,
  onPromptChange,
  onSelectBoard,
  onSelectModel,
  openAttach,
  options,
  price,
  prompt,
  promptRef,
  railHost,
  railTaken,
  recent,
  recentRefusal,
  recountBoards,
  references,
  room,
  routeRows,
  selectAll,
  selecting,
  selectingNotice,
  spend,
  visibleCount,
  warningNotice,
  wayChoice,
}: {
  active: boolean;
  activeModel: string;
  allChecked: boolean;
  /** The credits a connector account has left. */
  balance: number | string | null;
  block: StudioNotice | null;
  boardId: string;
  boards: readonly StudioBoard[];
  checkedIds: ReadonlySet<string>;
  cleanUp: StudioCleanupRequest;
  controls: MediaControls;
  deselectAll: () => void;
  displayClips: StudioClip[];
  downloadChecked: () => Promise<void>;
  dropping: boolean;
  durationSlider: StudioSliderRow | null;
  errorNotice: StudioNotice | null;
  exitSelection: () => void;
  fileInput: RefObject<HTMLInputElement | null>;
  focused: boolean;
  generate: () => Promise<boolean>;
  handleAddRecent: (entry: StudioRecentItem) => void;
  handleClearKept: () => void;
  handlePickedFiles: (files: FileList | File[]) => Promise<void>;
  handleSlotMove: (from: StudioSlotTarget, to: StudioSlotTarget, position?: 'before' | 'after') => void;
  handleSlotRemove: (target: StudioSlotTarget) => void;
  keptCount: number;
  keptItems: StudioKeptItem[];
  kind: MediaKind;
  kindsOffered: readonly MediaKind[];
  lane: MediaLane | null;
  modelEmptyText: string;
  modelEntries: StudioModelEntry[];
  moveChecked: (target: string) => void;
  moveToNewBoard: (ids: readonly string[]) => Promise<boolean>;
  onAddFiles: (files: FileList | File[], replace?: boolean, target?: StudioSlotTarget | null) => Promise<void>;
  onForgetRecent: (entry: StudioRecentItem) => void;
  onKindChange: (kind: MediaKind) => void;
  onOpenReference: (reference: StudioReference, index: number) => Promise<void>;
  onPromptChange: (value: string) => void;
  onSelectBoard: (boardId: string) => void;
  onSelectModel: (entry: StudioModelEntry) => void;
  openAttach: (target?: StudioSlotTarget) => void;
  options: StudioOptions;
  price: StudioPrice;
  prompt: string;
  promptRef: RefObject<HTMLTextAreaElement | null>;
  railHost: HTMLElement | null;
  railTaken: boolean;
  recent: StudioRecentItem[];
  recentRefusal: (input: StudioInput) => string | null;
  recountBoards: () => Promise<unknown>;
  references: (StudioReference | null)[];
  room: StudioRoom;
  routeRows: StudioOptionRow[];
  selectAll: () => Promise<void>;
  selecting: boolean;
  selectingNotice: StudioNotice | null;
  spend: StudioNotice | null;
  visibleCount: number;
  warningNotice: StudioNotice | null;
  wayChoice: StudioWayChoice | null;
}) {
  const phone = usePhoneSurfaceMarked();
  return (
    <>
      <div className={phone ? 'studio-dock composer-region' : 'studio-dock'}>
        {/* Progress AND job failures live on the pending tile; the composer's top edge holds only
              pane-level notices, over the selection bar while it has the composer's place. */}
        {selecting && (
          <>
            {selectingNotice && <StudioNoticeLine notice={selectingNotice} />}
            <StudioSelectionBar
              ownsPage={active && focused}
              boards={boards}
              selectedCount={checkedIds.size}
              visibleCount={visibleCount}
              allSelected={allChecked}
              onSelectAll={() => void selectAll()}
              onDeselectAll={deselectAll}
              onMoveToBoard={moveChecked}
              onNewBoard={() =>
                void moveToNewBoard([...checkedIds]).then((moved) => {
                  if (moved) exitSelection();
                })
              }
              onDownload={() => void downloadChecked()}
              onDelete={() =>
                void Promise.resolve(
                  cleanUp({ ids: [...checkedIds] }, (total) =>
                    t("Delete {{total}} selected items? This can't be undone.", { total })
                  )
                ).then(recountBoards)
              }
              onExit={exitSelection}
            />
            {phone ? <StudioPhoneLine /> : <div className="studio-composer-controls" />}
          </>
        )}
        <StudioComposer
          hidden={selecting}
          block={block}
          error={errorNotice}
          warning={warningNotice}
          dropping={dropping}
          fileInput={fileInput}
          keptCount={keptCount}
          kept={keptItems}
          kind={kind}
          kindsOffered={kindsOffered}
          balance={balance}
          price={price}
          priceOver={Boolean(spend)}
          lane={lane?.id || ''}
          model={activeModel}
          modelEmptyText={modelEmptyText}
          modelEntries={modelEntries}
          prompt={prompt}
          promptRef={promptRef}
          railTaken={railTaken}
          references={references}
          clips={displayClips}
          room={room}
          ways={wayChoice}
          routeRows={routeRows}
          slider={durationSlider}
          recent={recent}
          recentRefusal={recentRefusal}
          onAddRecent={handleAddRecent}
          onForgetRecent={onForgetRecent}
          onAttach={openAttach}
          onClearKept={handleClearKept}
          onKindChange={onKindChange}
          onFiles={onAddFiles}
          onPickedFiles={handlePickedFiles}
          onGenerate={() => void generate()}
          onOpenReference={onOpenReference}
          onPromptChange={onPromptChange}
          onSlotMove={handleSlotMove}
          onSlotRemove={handleSlotRemove}
          boards={boards}
          boardId={boardId}
          onSelectBoard={onSelectBoard}
          onSelectModel={onSelectModel}
        />
      </div>
      {railHost && (
        <StudioRail
          host={railHost}
          boards={boards}
          boardId={boardId}
          onSelectBoard={onSelectBoard}
          modelEntries={modelEntries}
          modelEmptyText={modelEmptyText}
          lane={lane?.id || ''}
          model={activeModel}
          onSelectModel={onSelectModel}
          rows={routeRows}
          slider={durationSlider}
          references={references}
          clips={displayClips}
          keptCount={keptCount}
          kept={keptItems}
          onClearKept={handleClearKept}
          room={room}
          ways={wayChoice}
          onAttach={openAttach}
          recent={recent}
          recentRefusal={recentRefusal}
          onAddRecent={handleAddRecent}
          onForgetRecent={onForgetRecent}
          onOpenReference={onOpenReference}
          onSlotMove={handleSlotMove}
          onSlotRemove={handleSlotRemove}
          credits={
            lane?.authType === 'connector'
              ? {
                  price,
                  count: Math.min(controls.maxCount ?? 1, Math.max(1, options.count)),
                  countLabel: routeRows.find((row) => row.id === 'count')?.valueLabel ?? '',
                  over: Boolean(spend),
                }
              : null
          }
        />
      )}
    </>
  );
}
