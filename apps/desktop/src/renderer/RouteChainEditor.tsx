import { GripVertical, X } from 'lucide-react';
import type { DesktopModelOption, DesktopModelSelection } from '../shared/contract';
import { canonicalJson } from '../shared/remote-view-resume';
import type { RecordValue } from './desktop-types';
import { ModelRouteEditor } from './ModelRouteEditor';
import { t } from './i18n';
import {
  canonicalRouteProvider,
  routeChain,
  routeIdentity,
} from '../shared/core-src/runtime/shared/model-route-chain.mjs';
import { usePointerReorder } from './pointer-reorder';
import { type ControlSize, Field, FieldNote } from './ui/field';
import { Row } from './ui/group';
import { Button, IconButton } from './ui/primitives';
import './route-chain-editor.css';

// The shared route helpers are untyped (.mjs): a model option or selection is read as the route record they take.
const asRoute = (value: DesktopModelOption | DesktopModelSelection) => value as unknown as RecordValue;

export function routeChainComplete(route: RecordValue) {
  return routeChain(route).every((entry) => Boolean(entry.provider && entry.model));
}

/** The route to submit: its fallback list goes only when the rows differ from the
 *  loaded ones. A primary-only edit omits it, so the stored list (which may hold
 *  a fallback that is inactive on the new main provider) is kept as it is. */
export function routeWithEditedFallbacks<T extends RecordValue>(route: T, loaded: RecordValue): T {
  // Compared by content, row order kept: rows rebuilt with another key order are unchanged.
  if (canonicalJson(routeChain(route).slice(1)) !== canonicalJson(routeChain(loaded).slice(1))) return route;
  const { fallbacks: _unchanged, ...rest } = route;
  return rest as T;
}

/** A route's models in the order they are tried: a line of a `Group`, or (`sm`) a field of a side panel. */
export function RouteChainEditor({
  route,
  models,
  disabled,
  composerParity,
  ignoreSavedEffort = false,
  label,
  fallbacks: allowFallbacks = true,
  providerNames,
  accountPin = false,
  size = 'md',
  onChange,
}: {
  /** The primary row offers the account pin (sessions and agents run on it; Web Search does not). */
  accountPin?: boolean;
  route: RecordValue;
  models: DesktopModelOption[];
  /** Setup-derived custom provider names (customProviderDisplayNames), keyed by provider id. */
  providerNames?: Record<string, string>;
  disabled: boolean;
  composerParity: boolean;
  ignoreSavedEffort?: boolean;
  label: string;
  /** false for single-model routes: no fallback UI, and the saved value is a plain selection. */
  fallbacks?: boolean;
  size?: ControlSize;
  onChange(route: RecordValue): void;
}) {
  const rows = allowFallbacks ? routeChain(route) : routeChain(route).slice(0, 1);
  const save = (next: RecordValue[]) => {
    const [primary, ...rest] = next;
    // A pin belongs to the primary: a row moved down leaves it behind.
    const fallbacks = rest.map(({ account: _pin, ...leaf }) => leaf);
    onChange(allowFallbacks ? { ...primary, fallbacks } : primary);
  };
  const moved = (from: number, to: number) => {
    const next = [...rows];
    const [entry] = next.splice(from, 1);
    next.splice(to, 0, entry);
    return next;
  };
  const { listRef, beginDrag, keyDown, rowMarks, refusedId } = usePointerReorder<HTMLOListElement>({
    ids: rows.map((_, index) => String(index)),
    disabled: disabled || !allowFallbacks || rows.length < 2,
    onReorder: (from, to) => save(moved(from, to)),
    // Follow-Main is a primary-only choice.
    accepts: (from, to) =>
      !moved(from, to)
        .slice(1)
        .some((row) => row.provider === 'default'),
    touch: true,
  });
  const occupied = new Set(rows.filter((entry) => entry.provider && entry.model).map((entry) => routeIdentity(entry)));
  const hasAvailableProvider = models.some(
    (model) => model.provider !== 'default' && !occupied.has(routeIdentity(asRoute(model)))
  );
  const canAdd = routeChainComplete(route) && hasAvailableProvider;
  const title = t('Model');
  const about = allowFallbacks ? t('The first model is used first. If it fails, the next model is used.') : undefined;
  const add = allowFallbacks && (
    <Button variant="quiet" size={size} icon="plus" disabled={disabled || !canAdd} onClick={() => save([...rows, {}])}>
      {t('Add fallback model')}
    </Button>
  );
  const chain = (
    <>
      <ol className="route-chain-list" ref={listRef}>
        {rows.map((entry, index) => (
          <li
            className="route-chain-row"
            // biome-ignore lint/suspicious/noArrayIndexKey: fallback entries have no id; rows are positional (reordered by index) and edits save the whole list.
            key={index}
            data-route-index={index}
            {...rowMarks(index)}
          >
            {allowFallbacks && (
              <IconButton
                size="xs"
                icon={<GripVertical size={14} aria-hidden="true" />}
                label={t('Reorder model {{number}}', { number: index + 1 })}
                data-tooltip={t('Drag or use Alt + arrow keys to reorder')}
                disabled={disabled || rows.length < 2}
                aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
                data-drag-handle={disabled || rows.length < 2 ? undefined : 'grip touch'}
                data-drag-invalid={refusedId === String(index) ? '' : undefined}
                onPointerDown={(event) => beginDrag(event, String(index))}
                onKeyDown={(event) => keyDown(event, String(index))}
              />
            )}
            <ModelRouteEditor
              ariaLabel={`${label} ${index + 1}`}
              size={size}
              disabled={disabled}
              composerParity={composerParity}
              ignoreSavedEffort={ignoreSavedEffort}
              providerNames={providerNames}
              // One model may sit on two rows (API key and subscription).
              providerLabel
              accountPin={accountPin && index === 0}
              // A chain row sits in a narrow panel or dialog column: the picker
              // drops down under its field, and its panes open beside it only where they fit.
              dropdown
              value={entry as unknown as DesktopModelSelection}
              models={models.filter((model) => {
                const provider = canonicalRouteProvider(model.provider);
                const identity = routeIdentity(asRoute(model));
                return (
                  (index === 0 || provider !== 'default') &&
                  (!occupied.has(identity) || identity === routeIdentity(entry))
                );
              })}
              onChange={(selection) => save(rows.map((row, at) => (at === index ? asRoute(selection) : row)))}
            />
            {rows.length > 1 && (
              <IconButton
                size="sm"
                icon={<X size={14} aria-hidden="true" />}
                label={t('Remove model {{number}}', { number: index + 1 })}
                disabled={disabled}
                onClick={() => save(rows.filter((_, at) => at !== index))}
              />
            )}
          </li>
        ))}
      </ol>
      {rows.length > 1 && !routeChainComplete(route) && (
        <FieldNote>{t('Each combination of provider and model can appear only once.')}</FieldNote>
      )}
      {allowFallbacks && !hasAvailableProvider && (
        <FieldNote>
          <span role="status">{t('No other models are available to add.')}</span>
        </FieldNote>
      )}
    </>
  );
  if (size === 'sm') {
    return (
      <Field label={title} help={about}>
        {chain}
        {add && <div>{add}</div>}
      </Field>
    );
  }
  return (
    <Row title={title} description={about} layout="wide" side={add}>
      {chain}
    </Row>
  );
}
