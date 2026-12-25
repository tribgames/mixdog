// An element's own settings: how usage and context show, a choice box for each part in the order the parts stand in; and
// on a phone the way to take any element out.
import { ArrowLeft, GripVertical } from 'lucide-react';
import { type ReactNode, useId } from 'react';
import {
  CONTEXT_TOKENS,
  type ComposerLayout,
  type ContextFace,
  type ContextPart,
  editContextFace,
  editUsageFace,
  USAGE_AMOUNTS,
  USAGE_GRAPHS,
  USAGE_NAMES,
  USAGE_RESETS,
  type UsageFace,
  usageFaceOf,
  type UsageGraph,
  type UsageName,
  type UsagePart,
  type UsageReset,
} from '../composer-layout';
import {
  ContextTokensPart,
  shownUsageLimits,
  UsageAmountPart,
  UsageGraphPart,
  UsageNamePart,
  UsageResetPart,
} from '../composer-usage-face';
import { t } from '../i18n';
import { OpenSelect } from '../OpenSelect';
import { usePointerReorder } from '../pointer-reorder';
import { ProviderIcon } from '../provider-display';
import { usageCompact } from '../usage-format';
import { displayUsagePercent } from '../usage-percent';
import type { ProviderUsage } from '../use-provider-usage';
import { ActionButton, CompactSwitch } from './capability-controls';
import { elementName, gripOf, type StudioData, usageOf } from './composer-studio-elements';

type Part = UsagePart | ContextPart;

const PART_NAMES: Record<Part, string> = {
  logo: t('Logo'),
  name: t('Limit name'),
  graph: t('Graph'),
  amount: t('Figure'),
  reset: t('Reset time'),
  tokens: t('Tokens'),
};
const GRAPH_NAMES: Record<UsageGraph, string> = {
  bar: t('Bar'),
  thick: t('Thick bar'),
  blocks: t('Segmented bar'),
  dots: t('Dots'),
  steps: t('Rising bars'),
  column: t('Upright bar'),
  ring: t('Ring'),
  pie: t('Pie'),
  half: t('Half ring'),
};
const FORM_NAMES: Record<UsageName | UsageReset, string> = {
  words: t('Written out'),
  letters: t('Abbreviation'),
  mark: t('Written out'),
  'mark-letters': t('Abbreviation'),
  clock: t('Time of day'),
};
const NONE = 'none';

interface Choice {
  value: string;
  label: string;
  /** As the part would look; its label only names it to a screen reader when `plain`. */
  face?: ReactNode;
  plain?: boolean;
}

const graphChoices = (percent: number | null, of: 'usage' | 'context'): Choice[] =>
  USAGE_GRAPHS.map((graph) => ({
    value: graph,
    label: GRAPH_NAMES[graph],
    face: <UsageGraphPart graph={graph} percent={percent} of={of} />,
  }));

function amountChoices(percent: number | null): Choice[] {
  const used = displayUsagePercent(percent) ?? 0;
  return USAGE_AMOUNTS.map((form) => ({
    value: form,
    label: form === 'used' ? t('{{percent}}% used', { percent: used }) : t('{{left}} left', { left: `${100 - used}%` }),
    face: <UsageAmountPart percent={percent} form={form} />,
    plain: true,
  }));
}

function usageChoices(usage: ProviderUsage, face: UsageFace): Record<Exclude<UsagePart, 'logo'>, Choice[]> {
  const shown = shownUsageLimits(usage.limits, face.limits);
  const timed = shown.find((limit) => limit.resetAt !== null);
  const percent = shown[0]?.percent ?? null;
  return {
    name: USAGE_NAMES.map((form) => ({
      value: form,
      label: FORM_NAMES[form],
      face: <UsageNamePart name={shown[0]?.name ?? ''} form={form} />,
    })),
    graph: graphChoices(percent, 'usage'),
    amount: amountChoices(percent),
    reset: USAGE_RESETS.map((form) => ({
      value: form,
      label: FORM_NAMES[form],
      face: timed && <UsageResetPart limit={timed} form={form} />,
    })),
  };
}

function contextChoices({ percent, used, limit }: StudioData['context']): Record<ContextPart, Choice[]> {
  const tokens = usageCompact(used ?? 0);
  return {
    graph: graphChoices(percent, 'context'),
    amount: amountChoices(percent),
    tokens: CONTEXT_TOKENS.map((form) => ({
      value: form,
      label: form === 'of' ? `${tokens} / ${usageCompact(limit)}` : tokens,
      face: <ContextTokensPart used={used ?? 0} limit={limit} form={form} />,
      plain: true,
    })),
  };
}

function Way({ choice }: { choice: Choice }) {
  return (
    <span className="composer-studio-way" data-plain={choice.plain || undefined} aria-hidden="true">
      {choice.face}
    </span>
  );
}

function PartSelect({
  part,
  value,
  choices,
  onChange,
}: {
  part: Part;
  value: string | null;
  choices: Choice[];
  onChange(value: string | null): void;
}) {
  const chosen = choices.find((choice) => choice.value === value);
  return (
    <OpenSelect
      className="settings-select composer-studio-select"
      ariaLabel={PART_NAMES[part]}
      tiles={part === 'graph' ? 3 : undefined}
      value={value ?? NONE}
      leading={chosen?.face && <Way choice={chosen} />}
      options={[
        ...choices.map((choice) => ({
          value: choice.value,
          label: choice.label,
          leading: choice.face && <Way choice={choice} />,
        })),
        { value: NONE, label: t('Not shown'), separatorBefore: true },
      ]}
      onChange={(next) => onChange(next === NONE ? null : next)}
    />
  );
}

/** Which limits show: every one, the one used the most, or those picked. */
function LimitsRow({
  usage,
  picked,
  onChange,
}: {
  usage: ProviderUsage;
  picked: UsageFace['limits'];
  onChange(limits: UsageFace['limits']): void;
}) {
  const names = new Map(usage.limits.map((limit) => [limit.key, limit.name]));
  if (names.size < 2) return null;
  const own = Array.isArray(picked) ? [...names.keys()].filter((key) => picked.includes(key)) : [];
  // Picked ones that are all gone show the one used the most.
  const mode = picked === 'all' ? 'all' : 'most';
  const choose = (value: string) => {
    if (value === 'all' || value === 'most') return onChange(value);
    onChange([...names.keys()].filter((key) => own.includes(key) !== (key === value)));
  };
  const label = mode === 'all' ? t('All limits') : t('Most used');
  return (
    <div className="composer-studio-part">
      <span className="composer-studio-part-name">{t('Limits')}</span>
      <OpenSelect
        className="settings-select composer-studio-select"
        ariaLabel={t('Limits')}
        multiple
        value={own[0] ?? mode}
        values={own.length ? own : [mode]}
        displayValue={own.length ? own.map((key) => names.get(key)).join(', ') : label}
        options={[
          { value: 'all', label: t('All limits') },
          { value: 'most', label: t('Most used') },
          ...[...names].map(([value, name], index) => ({ value, label: name, separatorBefore: index === 0 })),
        ]}
        onChange={choose}
      />
    </div>
  );
}

function PartRows<P extends Part>({
  phone,
  order,
  control,
  onOrder,
}: {
  phone: boolean;
  order: P[];
  control(part: P): ReactNode;
  onOrder(order: P[], moved: P): void;
}) {
  const { listRef, beginDrag, holdDrag, clickCapture, keyDown, rowMarks } = usePointerReorder<HTMLDivElement>({
    ids: order,
    rowSelector: '[data-studio-part]',
    touch: phone ? 'hold' : true,
    onReorder: (from, to) => onOrder(order.toSpliced(from, 1).toSpliced(to, 0, order[from]), order[from]),
  });
  return (
    <div ref={listRef}>
      {order.map((part, index) => (
        <div key={part} className="composer-studio-part" data-studio-part={part} {...rowMarks(index)}>
          <button
            type="button"
            className="composer-studio-part-name"
            data-drag-handle={gripOf(phone)}
            aria-keyshortcuts="Alt+ArrowUp Alt+ArrowDown"
            onPointerDown={(event) => beginDrag(event, part)}
            onContextMenu={holdDrag}
            onClickCapture={clickCapture}
            onKeyDown={(event) => keyDown(event, part)}
          >
            <GripVertical size={14} aria-hidden="true" />
            {PART_NAMES[part]}
          </button>
          {control(part)}
        </div>
      ))}
    </div>
  );
}

export function StudioFaces({
  id,
  phone,
  layout,
  data,
  onProvider,
  onChange,
  onRemove,
  onBack,
}: {
  id: string;
  phone: boolean;
  layout: ComposerLayout;
  data: StudioData;
  /** Another provider to set, where the element follows the model in use. */
  onProvider(subscription: string): void;
  /** `focus` selects what a keyboard goes on from. */
  onChange(layout: ComposerLayout, focus?: string): void;
  /** Takes the element out: on a phone its place shows no button for it. */
  onRemove(): void;
  onBack(): void;
}) {
  const title = useId();
  const usage = usageOf(id, data);
  const focusOf = (part: Part) => `[data-studio-part="${part}"] > [data-drag-handle]`;
  let rows: ReactNode = null;
  if (usage) {
    const face = usageFaceOf(layout, usage.subscription);
    const choices = usageChoices(usage, face);
    const edit = (change: Partial<UsageFace>, focus?: string) =>
      onChange(editUsageFace(layout, usage.subscription, change), focus);
    rows = (
      <>
        <LimitsRow usage={usage} picked={face.limits} onChange={(limits) => edit({ limits })} />
        <PartRows
          phone={phone}
          order={face.order}
          onOrder={(order, moved) => edit({ order }, focusOf(moved))}
          control={(part) =>
            part === 'logo' ? (
              <CompactSwitch label={PART_NAMES.logo} checked={face.logo} onChange={(logo) => edit({ logo })} />
            ) : (
              <PartSelect
                part={part}
                value={face[part]}
                choices={choices[part]}
                onChange={(value) => edit({ [part]: value })}
              />
            )
          }
        />
      </>
    );
  } else if (id === 'context') {
    const face = layout.context;
    const choices = contextChoices(data.context);
    const edit = (change: Partial<ContextFace>, focus?: string) => onChange(editContextFace(layout, change), focus);
    rows = (
      <PartRows
        phone={phone}
        order={face.order}
        onOrder={(order, moved) => edit({ order }, focusOf(moved))}
        control={(part) => (
          <PartSelect
            part={part}
            value={face[part]}
            choices={choices[part]}
            onChange={(value) => edit({ [part]: value })}
          />
        )}
      />
    );
  }
  return (
    <section className="composer-studio-faces" aria-labelledby={title}>
      <header>
        <button type="button" className="composer-studio-back" aria-label={t('Back')} onClick={onBack}>
          <ArrowLeft size={16} aria-hidden="true" />
        </button>
        <h3 id={title}>{elementName(id, data)}</h3>
        {phone && <ActionButton onClick={onRemove}>{t('Remove')}</ActionButton>}
        {id === 'usage' && (
          // biome-ignore lint/a11y/useSemanticElements: a fieldset's default border and padding would change the segmented control; only the group role is wanted
          <div className="skin-seg" role="group" aria-label={t('Provider')}>
            {data.usages.map(({ subscription, provider, label }) => (
              <button
                key={subscription}
                type="button"
                aria-pressed={subscription === usage?.subscription}
                aria-label={label}
                data-tooltip={label}
                onClick={() => onProvider(subscription)}
              >
                <ProviderIcon provider={provider} width={14} height={14} />
                {subscription === usage?.subscription && label}
              </button>
            ))}
          </div>
        )}
      </header>
      {rows}
    </section>
  );
}
