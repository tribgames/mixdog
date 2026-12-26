// Settings → Composer: what shows around the message field of a conversation and of a new task, each arranged in a preview
// of it. Every change applies at once.
import {
  type CSSProperties,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
  useEffect,
  useLayoutEffect,
  useRef,
  useState,
} from 'react';
import {
  applyPreset,
  type ComposerLayout,
  isUsage,
  type LayoutScene,
  moveItem,
  NEW_TASK_KEPT,
  placeOf,
  type PresetId,
  presetOf,
  SCENE_PRESETS,
  separatorKind,
  setComposerLayout,
  spareSeparator,
  type Zone,
} from '../composer-layout';
import { routeLabelParts } from '../composer-route-label';
import { useComposerLayout } from '../composer-zones';
import { resolveContextDisplayUsage } from '../context-usage';
import { t } from '../i18n';
import { useMobileBack } from '../mobile-back';
import { useMobileRemoteSurface } from '../mobile-surface';
import { useDraftRouteChoices } from '../model-controls';
import { record } from '../record-utils';
import { type ProviderUsage, useProviderUsage, useProviderUsages } from '../use-provider-usage';
import { useStableCallback } from '../use-stable-callback';
import { ToggleRow } from './capability-controls';
import type { PanelContext } from './capability-data';
import { useElementDrag, useGlide, useRankDrag } from './composer-studio-drag';
import {
  elementName,
  elementNote,
  gripOf,
  isDrawn,
  PIECE,
  Piece,
  type StudioData,
  TrayFace,
} from './composer-studio-elements';
import { StudioFaces } from './composer-studio-faces';
import { StudioHiding } from './composer-studio-hiding';
import { firstEnd, stepAcross, stepWithin } from './composer-studio-moves';
import { StudioPreview, useStageSize } from './composer-studio-preview';
import { portaledMenuOpen } from './dialog-modality';
import './composer-studio.css';
import { Group } from '../ui/group';

const TRAY: readonly string[] = [
  'goal',
  'agents',
  'shells',
  'outputs',
  'time',
  'others',
  'schedule',
  'studio',
  'project',
  'route',
  'model',
  'branch',
  'files',
  'git',
  'pull',
  'context',
  'tokens',
  'speed',
  'cache',
];
const OPENERS: readonly string[] = ['open:terminal', 'open:browser', 'open:files', 'open:visualize'];

/** Shown until a conversation has filled some. */
const SAMPLE_CONTEXT: StudioData['context'] = { percent: 42, used: 84_000, limit: 200_000 };

/** The page tells the workflow and the mode; it does not change them. */
const readOnly = () => undefined;

const MOVES: Record<string, (layout: ComposerLayout, id: string, isShown: (id: string) => boolean) => ComposerLayout> =
  {
    ArrowLeft: (layout, id, isShown) => stepWithin(layout, id, -1, isShown),
    ArrowRight: (layout, id, isShown) => stepWithin(layout, id, 1, isShown),
    ArrowUp: (layout, id) => stepAcross(layout, id, -1),
    ArrowDown: (layout, id) => stepAcross(layout, id, 1),
  };

/** Its button in the preview, or its chip in the tray; one line or dot out of use stands in for another. */
function focusOf(id: string): string {
  const kind = separatorKind(id);
  const chip = kind ? `button[data-studio-id^="${kind}:"]` : `button[data-studio-id="${id}"]`;
  return `[data-studio-id="${id}"] > .composer-studio-face, ${chip}`;
}

/** Settings keeps its page mounted while it is closed, yet opens afresh: closed, there is nothing here to keep. */
export function ComposerStudioPanel({ snapshot, active = true }: PanelContext) {
  return active ? <ComposerStudio snapshot={snapshot} /> : null;
}

/** A limit whose reset has passed counts as 0% until it is read again: here, with no word of that beside it, it stays
 *  untold. */
const withKnownShares = (usage: ProviderUsage): ProviderUsage => ({
  ...usage,
  limits: usage.limits.map((limit) => (limit.resetOverride === null ? limit : { ...limit, percent: null })),
});

function ComposerStudio({ snapshot }: Pick<PanelContext, 'snapshot'>) {
  const phone = useMobileRemoteSurface();
  const [scene, setScene] = useState<LayoutScene>('conversation');
  const layout = useComposerLayout(scene, phone);
  const [saved, setSaved] = useState(true);
  const [width, setWidth] = useState<number | null>(null);
  const [picked, setPicked] = useState<string | null>(null);
  const [provider, setProvider] = useState<string | null>(null);
  const [focus, setFocus] = useState<{ on: string } | null>(null);
  const board = useRef<HTMLDivElement>(null);
  const stand = useRef<HTMLDivElement>(null);
  const stage = useRef<HTMLDivElement>(null);
  const [hidden, setHidden] = useState<Partial<Record<Zone, readonly string[]>>>({});
  const onHidden = useStableCallback((zone: Zone, ids: readonly string[]) =>
    setHidden((now) => (now[zone]?.join() === ids.join() ? now : { ...now, [zone]: ids }))
  );
  const { zoom, full } = useStageSize(stage, phone);
  const mark = useGlide(board, zoom);

  const route = record(snapshot);
  const inUse = {
    provider: String(route.sessionProvider ?? route.provider ?? ''),
    model: String(route.sessionModel ?? route.model ?? ''),
    account: String(route.accountPin || ''),
  };
  const usages = useProviderUsages(inUse).map(withKnownShares);
  const follows = useProviderUsage(null, inUse);
  const own = follows && withKnownShares(follows);
  const { percent, used, limit } = resolveContextDisplayUsage(route);
  const talking = scene === 'conversation';
  const choices = useDraftRouteChoices({
    workflow: talking && route.workflow ? record(route.workflow) : null,
    mode: (talking && snapshot?.orchestrationMode) || null,
    disabled: true,
    onWorkflow: readOnly,
    onMode: readOnly,
  });
  const data: StudioData = {
    usages,
    own: usages.find((usage) => usage.subscription === provider) ?? own ?? usages[0] ?? null,
    context: percent === null ? SAMPLE_CONTEXT : { percent, used, limit },
    route: routeLabelParts(choices),
  };

  const save = (next: ComposerLayout, on?: string) => {
    mark();
    setSaved(setComposerLayout(next, scene, phone));
    // A finger goes on from anywhere, and a focus moved for it would show as a ring.
    if (on && !phone) setFocus({ on });
  };
  useLayoutEffect(() => {
    if (focus) board.current?.querySelector<HTMLElement>(focus.on)?.focus({ preventScroll: true });
  }, [focus]);
  const pick = (id: string | null) => {
    mark();
    setPicked(id);
    setProvider(null);
  };
  const dropped = (next: ComposerLayout, id: string) => {
    if (next !== layout) save(next, focusOf(id));
    pick(isUsage(id) && !placeOf(layout, id) && placeOf(next, id) ? id : null);
  };
  // What never hides takes no turn.
  const isListed = (id: string) => isDrawn(id, scene, data) && (talking || !NEW_TASK_KEPT.includes(id));
  const elements = useElementDrag({ root: board, stand, phone, layout, mark, onDrop: dropped });
  const ranks = useRankDrag({ root: board, stand, phone, layout, isListed, mark, onDrop: (next) => save(next) });
  const shown = elements.held?.layout ?? ranks.held?.layout ?? layout;
  const held = elements.held?.id ?? null;
  const open = picked !== null && held === null && placeOf(layout, picked) !== null ? picked : null;
  const isShown = (id: string) => isDrawn(id, scene, data) && !Object.values(hidden).some((ids) => ids.includes(id));
  const close = () => {
    pick(null);
    if (open && !phone) setFocus({ on: focusOf(open) });
  };

  const keyDown = (event: ReactKeyboardEvent<HTMLElement>, id: string) => {
    let next = layout;
    if (event.altKey && MOVES[event.key]) next = MOVES[event.key](layout, id, isShown);
    else if (event.key === 'Delete' || event.key === 'Backspace') next = moveItem(layout, id, null);
    else return;
    event.preventDefault();
    if (next !== layout) save(next, focusOf(id));
  };
  const add = (id: string) => {
    const target = firstEnd(layout, id);
    if (target) dropped(moveItem(layout, id, target), id);
  };
  // A phone's elements have their own settings too, where they are taken out.
  const opens = (id: string) => phone || id === 'context' || isUsage(id);
  const remove = (id: string) => save(moveItem(layout, id, null), focusOf(id));

  /** A press anywhere but on the settings that are open, or on their element, closes them. */
  const closeOutside = (event: ReactPointerEvent<HTMLElement>) => {
    const target = event.target as Element;
    // A finger that scrolls the page presses it too.
    if (!open || phone || !event.currentTarget.contains(target)) return;
    if (!target.closest(`.composer-studio-faces, [data-studio-id="${open}"] > .composer-studio-face`)) pick(null);
  };
  const onEscape = useStableCallback((event: KeyboardEvent) => {
    if (event.key !== 'Escape') return;
    if (portaledMenuOpen(board.current) || board.current?.querySelector('[data-reordering-list]')) return;
    event.preventDefault();
    event.stopPropagation();
    close();
  });
  useEffect(() => {
    if (!open) return undefined;
    // Window capture runs ahead of Settings' own Escape, which would close the page.
    window.addEventListener('keydown', onEscape, true);
    return () => window.removeEventListener('keydown', onEscape, true);
  }, [open, onEscape]);

  useMobileBack(phone && open !== null, close);

  const spares: string[] = [spareSeparator(shown, 'line'), spareSeparator(shown, 'dot')];
  if (held && separatorKind(held) && !spares.includes(held)) spares.push(held);
  const usageIds = usages.length ? ['usage', ...usages.map((usage) => `usage:${usage.subscription}`)] : [];
  const isOffered = (id: string) => talking || separatorKind(id) !== null || isDrawn(id, scene, data);
  const kinds = [TRAY, [...usageIds, 'cost'], [...OPENERS, ...spares]].map((ids) =>
    ids.filter((id) => !placeOf(shown, id) && isOffered(id))
  );
  // A phone's width breaks a kind over several lines, so lines of their own no longer tell the kinds apart.
  const tray = phone ? [kinds.flat()] : kinds;
  const chip = (id: string) => (
    <button
      key={id}
      type="button"
      {...PIECE}
      data-studio-id={id}
      data-separator={separatorKind(id) ? '' : undefined}
      data-held={held === id || undefined}
      data-tooltip={elementNote(id, data)}
      data-drag-handle={gripOf(phone)}
      aria-label={elementName(id, data)}
      aria-keyshortcuts="Alt+ArrowUp"
      onPointerDown={(event) => elements.begin(event, id)}
      onContextMenu={elements.longPress}
      onClickCapture={elements.clickCapture}
      onClick={() => add(id)}
      onKeyDown={(event) => keyDown(event, id)}
    >
      <Piece>
        <TrayFace id={id} layout={shown} data={data} />
      </Piece>
    </button>
  );
  const pieces = (
    <div className="composer-studio-tray">
      {phone && <p className="composer-studio-hint">{t('Hold and drag to move. Tap to add or remove.')}</p>}
      {tray.map((ids, row) =>
        ids.length ? (
          // biome-ignore lint/suspicious/noArrayIndexKey: the three rows never change places
          <div key={row} className="composer-studio-chips">
            {ids.map(chip)}
          </div>
        ) : null
      )}
    </div>
  );
  const hiding = (
    <StudioHiding
      phone={phone}
      layout={shown}
      data={data}
      held={ranks.held?.id ?? null}
      isListed={isListed}
      isShown={isShown}
      begin={ranks.begin}
      longPress={ranks.longPress}
      clickCapture={ranks.clickCapture}
      press={pick}
      onChange={save}
    />
  );
  // An element too many for the whole width is in neither the preview nor the tray: the order of hiding shows it.
  const crowded = Object.values(hidden).some((ids) => ids.some(isListed));
  const both = (
    <>
      {pieces}
      {hiding}
    </>
  );
  let controls = hiding;
  if (width === null) controls = crowded ? both : pieces;
  if (open)
    controls = (
      <StudioFaces
        key={open}
        id={open}
        phone={phone}
        layout={layout}
        data={data}
        onProvider={(subscription) => {
          mark();
          setProvider(subscription);
        }}
        onChange={save}
        onRemove={() => {
          remove(open);
          setPicked(null);
        }}
        onBack={close}
      />
    );
  else if (phone) controls = both;

  return (
    <div
      className="composer-studio"
      style={{ '--studio-zoom': zoom, '--studio-width': `${Math.min(width ?? full, full)}px` } as CSSProperties}
      onPointerDownCapture={closeOutside}
    >
      <Group>
        <div
          ref={board}
          className="composer-studio-board"
          data-lifting={held !== null || undefined}
          data-over={elements.held?.over ?? undefined}
        >
          <StudioPreview
            stage={stage}
            phone={phone}
            opens={opens}
            layout={shown}
            onHidden={onHidden}
            data={data}
            scene={scene}
            onScene={(next) => {
              mark();
              setScene(next);
              setHidden({});
            }}
            held={held}
            picked={open}
            zoom={zoom}
            full={full}
            width={width}
            onWidth={setWidth}
            begin={elements.begin}
            longPress={elements.longPress}
            clickCapture={elements.clickCapture}
            press={(id) => opens(id) && pick(open === id ? null : id)}
            remove={remove}
            keyDown={keyDown}
          />
          {controls}
          {!saved && (
            <p className="settings-error" role="alert">
              {t('The setting could not be saved.')}
            </p>
          )}
        </div>
      </Group>
      <Group>
        <div className="mixdog-settings__row composer-studio-looks">
          <span className="mixdog-settings__row-title">{t('Basic look')}</span>
          {/* biome-ignore lint/a11y/useSemanticElements: a fieldset's default border and padding would change the row; only the group role is wanted */}
          <div role="group" aria-label={t('Basic look')}>
            {SCENE_PRESETS[scene].map((preset) => (
              <button
                key={preset}
                type="button"
                aria-pressed={presetOf(layout, scene, phone) === preset}
                onClick={() => save(applyPreset(layout, preset, scene, phone))}
              >
                <LookThumb preset={preset} talking={talking} phone={phone} />
                {LOOKS[preset].name}
              </button>
            ))}
          </div>
        </div>
        {talking && !phone && (
          <ToggleRow
            title={t('Hide the island while the side panel is open')}
            checked={layout.hideIslandBesidePanel}
            onChange={(hideIslandBesidePanel) => save({ ...layout, hideIslandBesidePanel })}
          />
        )}
      </Group>
      <div ref={stand} className="composer-studio-stand" aria-hidden="true" inert />
    </div>
  );
}

const LOOKS: Record<PresetId, { name: string; below: readonly number[] }> = {
  simple: { name: t('Simple'), below: [0, 16] },
  basic: { name: t('Normal'), below: [34, 16] },
  detail: { name: t('Detailed'), below: [34, 9, 16] },
  two: { name: t('Two rows'), below: [34, 9] },
};

function LookThumb({ preset, talking, phone }: { preset: PresetId; talking: boolean; phone: boolean }) {
  // A new task has no island, and in two rows nothing at the line's right; a phone's has its pickers over the field.
  const over = !talking && phone && preset === 'two';
  const below = talking || preset !== 'two' ? LOOKS[preset].below : LOOKS.two.below.slice(0, over ? 0 : 1);
  return (
    <span className="composer-studio-thumb" data-look={preset} aria-hidden="true">
      {(talking || over) && <i data-start={over || undefined} style={{ width: 48 }} />}
      <i data-bar="" />
      <span>
        {below.map((width) => (
          <i key={width} style={{ width }} />
        ))}
      </span>
    </span>
  );
}
