import { useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { InitialSurface } from './InitialSurface';
import { ComposerRouteChoices } from './composer-route-choices';
import type { RouteSessionChoice } from './route-editor-panes';
import { t } from './i18n';
import { getComposerStyle, subscribeComposerStyle } from './composer-style-preference';
import { useDraftRouteChoices } from './model-controls';
import { MxIcon } from './MxIcon';
import { routeMenuTrigger } from './route-menu-trigger';

export type RouteLabelParts = { workflow: string; mode: string };

/** This device's Display → Composer style. */
export function useComposerStyle() {
  return useSyncExternalStore(subscribeComposerStyle, getComposerStyle, () => 'detail' as const);
}

/** The label's parts once the conversation has a delegation mode; the workflow is empty while only one workflow exists
 *  (useSessionRouteChoices leaves its row out then). */
export function routeLabelParts(sessionChoices: RouteSessionChoice[] | undefined): RouteLabelParts | null {
  const labelOf = (id: string) => sessionChoices?.find((choice) => choice.id === id)?.valueLabel;
  const mode = labelOf('orchestration-mode');
  return mode ? { workflow: labelOf('workflow') || '', mode } : null;
}

/** On a phone the label shows in the composer style "detail" alone. */
export function useRouteLabelParts(sessionChoices: RouteSessionChoice[] | undefined): RouteLabelParts | null {
  const enabled = useComposerStyle() === 'detail';
  return useMemo(() => (enabled ? routeLabelParts(sessionChoices) : null), [enabled, sessionChoices]);
}

/** The label's mark and words, in the composer and on its settings page alike. */
export function RouteLabelFace({ parts }: { parts: RouteLabelParts }) {
  return (
    <>
      <svg viewBox="0 0 16 16" width="14" height="14" aria-hidden="true">
        <g fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round">
          <circle cx="8" cy="3.5" r="1.8" />
          <circle cx="3.5" cy="12.5" r="1.8" />
          <circle cx="12.5" cy="12.5" r="1.8" />
          <path d="M8 5.3v2.7M8 8L4.6 10.9M8 8l3.4 2.9" />
        </g>
      </svg>
      <span>
        {parts.workflow && <span className="composer-route-label-workflow">{`${parts.workflow} · `}</span>}
        {parts.mode}
      </span>
    </>
  );
}

/** Beside the model trigger (`modelBeside`) the label stands in for it and
 *  opens its menu. With that trigger elsewhere, or folded away, the label
 *  opens its own menu of the `choices`. `picker`: a new task's, marked as
 *  one like the project and branch beside it. */
export function ComposerRouteLabel({
  parts,
  choices,
  modelBeside = false,
  picker = false,
}: {
  parts: RouteLabelParts;
  choices?: RouteSessionChoice[];
  modelBeside?: boolean;
  picker?: boolean;
}) {
  const title = parts.workflow ? `${parts.workflow} · ${parts.mode}` : parts.mode;
  const button = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const own = !modelBeside && Boolean(choices?.length);
  return (
    <>
      <button
        ref={button}
        type="button"
        className="composer-route-label"
        data-picker={picker ? '' : undefined}
        disabled={picker && choices?.every((choice) => choice.disabled)}
        data-menu-trigger-proxy={own ? undefined : ''}
        title={title}
        aria-label={`${t('Workflow and delegation')}: ${title}`}
        aria-haspopup={own ? 'menu' : undefined}
        aria-expanded={own ? open : undefined}
        onClick={(event) => {
          const model = own ? null : routeMenuTrigger(event.currentTarget);
          if (model) model.click();
          else setOpen((value) => !value);
        }}
      >
        <RouteLabelFace parts={parts} />
        {picker && <MxIcon name="chevron-down" size={14} />}
      </button>
      {open && choices && (
        <ComposerRouteChoices
          anchor={button}
          choices={choices}
          onClose={(restoreFocus) => {
            setOpen(false);
            if (restoreFocus) button.current?.focus({ preventScroll: true });
          }}
        />
      )}
    </>
  );
}

/** A new task's workflow and delegation, picked where a conversation shows them. */
export function NewTaskRoutePicker(draft: Parameters<typeof useDraftRouteChoices>[0]) {
  const choices = useDraftRouteChoices(draft);
  const parts = routeLabelParts(choices);
  return parts ? <ComposerRouteLabel parts={parts} choices={choices} picker /> : <InitialSurface variant="control" />;
}
