import { memo, type ReactNode, useRef } from 'react';
import { ComposerModelPicker, type ComposerModelControlProps, ServerAccountBadge } from './ComposerFooter';
import { useComposerElementActions } from './composer-element-actions';
import { COMPOSER_EXTRA_ELEMENTS } from './composer-extra-elements';
import { isElement, type Place, placeOf, usageFaceOf, type Zone, ZONES } from './composer-layout';
import { ComposerRouteLabel, routeLabelParts } from './composer-route-label';
import { type ComposerView, isPinned, QUOTA_RESUME, SERVER_ACCOUNT } from './composer-surface-layout';
import { ReadoutPartContext } from './composer-usage-readout';
import { UsageFaceView } from './composer-usage-face';
import { CapsuleItems, ItemElsewhere, type ItemNodes } from './composer-zones';
import { useZoneFit } from './composer-zone-fit';
import { t } from './i18n';
import { ContextFaceContext } from './transcript-status';
import { type ModelInUse, useProviderUsage } from './use-provider-usage';

/** A new task's pickers, or the conversation's branch while the panel beside it hides its own. */
export type ComposerPickers = Partial<Record<'project' | 'route' | 'branch', ReactNode>>;

export type ComposerZoneSource = ComposerModelControlProps & {
  usageReadout?: ReactNode;
  pickers?: ComposerPickers;
  /** A group room: each member has its own model, so neither the model nor its context shows. */
  room?: boolean;
  /** The provider account the route is pinned to; its limits are the ones that count. */
  account?: string | null;
  projectPath: string;
  projectLabel: string;
};

const READOUT_PARTS = { tokens: 'total', speed: 'speed', cache: 'hit' } as const;

/** The edge of its place a menu lines up with, so it opens into the composer. */
const sheetAlign = (place: Place) => (place.endsWith('left') || place === 'island-start' ? 'start' : 'end');

/** The usage of one provider, or of the one the model in use belongs to. */
function UsageElement({ id, view, inUse }: { id: string; view: ComposerView; inUse: ModelInUse }) {
  const usage = useProviderUsage(id === 'usage' ? null : id.slice('usage:'.length), inUse);
  const actions = useComposerElementActions();
  if (!usage) return null;
  return (
    <button type="button" className="composer-usage-element" title={t('Open usage')} onClick={actions?.openUsage}>
      <UsageFaceView usage={usage} face={usageFaceOf(view.layout, usage.subscription)} />
    </button>
  );
}

/** Both forms stand in the zone, so its fit reads either: the words, and the icon with its figure. */
function ExtraElement({
  id,
  ...props
}: {
  id: keyof typeof COMPOSER_EXTRA_ELEMENTS;
  sessionId: string;
  projectPath: string;
  projectLabel: string;
}) {
  // Read here, not at module load: the record's modules import the island's.
  const Element = COMPOSER_EXTRA_ELEMENTS[id];
  return (
    <>
      <span className="composer-words">
        <Element compact={false} {...props} />
      </span>
      <span className="composer-figures">
        <Element compact {...props} />
      </span>
    </>
  );
}

function itemNodes({ view, ...source }: ComposerZoneSource & { view: ComposerView }): ItemNodes {
  const { usageReadout, pickers, room, account, projectPath, projectLabel, modelAside, ...controls } = source;
  const { layout } = view;
  return (id, place) => {
    switch (id) {
      case 'route': {
        if (pickers?.route) return pickers.route;
        const parts = routeLabelParts(controls.sessionChoices);
        return (
          parts && (
            <ComposerRouteLabel
              parts={parts}
              choices={controls.sessionChoices}
              modelBeside={placeOf(layout, 'model') === place}
            />
          )
        );
      }
      case SERVER_ACCOUNT:
        return room ? null : <ServerAccountBadge />;
      case 'model':
        return room ? null : <ComposerModelPicker {...controls} sheetAlign={sheetAlign(place)} />;
      case 'context':
        return !room && modelAside ? (
          <ContextFaceContext.Provider value={layout.context}>
            <span className="composer-model-aside">{modelAside}</span>
          </ContextFaceContext.Provider>
        ) : null;
      case 'tokens':
      case 'speed':
      case 'cache':
        return (
          usageReadout && (
            <ReadoutPartContext.Provider value={READOUT_PARTS[id]}>{usageReadout}</ReadoutPartContext.Provider>
          )
        );
      case 'branch':
        return pickers?.branch;
      case 'project':
        if (pickers?.project) return pickers.project;
        break;
      case 'goal':
      case 'agents':
      case 'shells':
      case 'files':
      case 'git':
      case QUOTA_RESUME:
        return undefined;
    }
    if (id === 'usage' || id.startsWith('usage:')) {
      return (
        <UsageElement id={id} view={view} inUse={{ provider: controls.provider, model: controls.model, account }} />
      );
    }
    return (
      <ExtraElement
        id={id as keyof typeof COMPOSER_EXTRA_ELEMENTS}
        sessionId={controls.sessionId ?? ''}
        projectPath={projectPath}
        projectLabel={projectLabel}
      />
    );
  };
}

/** The bottom row inside the field (`composer`), or the slim line under it (`below`), as the layout has them. */
export const ComposerZone = memo(function ComposerZone({
  zone,
  view,
  ...source
}: ComposerZoneSource & { zone: Exclude<Zone, 'island'>; view: ComposerView }) {
  const ref = useRef<HTMLDivElement>(null);
  useZoneFit(ref, zone, view);
  const nodeOf = itemNodes({ view, ...source });
  return (
    <div ref={ref} className={`composer-zone${zone === 'below' ? ' composer-model-line' : ''}`} data-zone={zone}>
      {ZONES[zone].map((place) => (
        <div key={place} className="composer-place" data-place={place} data-capsule="">
          <CapsuleItems capsule={view.layout.places[place].flat()} place={place} nodeOf={nodeOf} />
        </div>
      ))}
    </div>
  );
});

/** The model picker of a layout without one, unseen: /model, a send without a model and a failed turn's "Switch model"
 *  still open it, at the field's end. */
export const ComposerUnseenModel = memo(function ComposerUnseenModel(controls: ComposerModelControlProps) {
  const { modelAside: _aside, ...picker } = controls;
  return (
    <span className="composer-unseen-model">
      <ComposerModelPicker {...picker} sheetAlign="end" />
    </span>
  );
});

/** The composer's own elements that the layout puts in the island. */
export const ComposerIslandItems = memo(function ComposerIslandItems({
  view,
  ...source
}: ComposerZoneSource & { view: ComposerView }) {
  const nodeOf = itemNodes({ view, ...source });
  return ZONES.island.flatMap((place) =>
    view.layout.places[place]
      .flat()
      .filter((id) => isElement(id) || isPinned(id))
      .map((id) => {
        const node = nodeOf(id, place);
        return (
          node && (
            <ItemElsewhere key={id} id={id}>
              {node}
            </ItemElsewhere>
          )
        );
      })
  );
});
