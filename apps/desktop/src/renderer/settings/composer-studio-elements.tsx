// The composer's elements as its settings page shows them: with sample values, but usage and context with the user's own.
// In the preview each is drawn as its control in the composer, so what folds it there folds it here.
import {
  Bot,
  ChevronDown,
  CircleCheck,
  CircleDollarSign,
  CircleGauge,
  Clock,
  Cpu,
  DatabaseZap,
  FileDiff,
  Folder,
  FolderTree,
  Gauge,
  GitBranch,
  GitPullRequest,
  Globe,
  ListTodo,
  type LucideIcon,
  MessagesSquare,
  Package,
  Palette,
  SquareTerminal,
  Timer,
} from 'lucide-react';
import type { ReactNode } from 'react';
import { ElementCount, ElementSegment } from '../composer-element-parts';
import { ScheduleValue } from '../composer-element-schedule';
import { StudioValue } from '../composer-element-studio';
import {
  appearsIn,
  type ComposerLayout,
  type ElementId,
  isUsage,
  type LayoutScene,
  separatorKind,
  usageFaceOf,
} from '../composer-layout';
import { ContextFaceView, mostUsedLimit, UsageAmountPart, UsageFaceView, UsageLogoPart } from '../composer-usage-face';
import { ComposerRouteLabel, RouteLabelFace, type RouteLabelParts } from '../composer-route-label';
import {
  Coin,
  ComposerReadout,
  costReadoutItem,
  ReadoutPartContext,
  readoutVariants,
  usageReadoutParts,
} from '../composer-usage-readout';
import { Separator, ZoneForms } from '../composer-zones';
import { t } from '../i18n';
import { IslandSegLabel, StateMark } from '../island-marks';
import { MxIcon } from '../MxIcon';
import { OrchestrationModeSelect, WorkflowSelect } from '../model-controls';
import { OpenSelect } from '../OpenSelect';
import { ModelRouteLabel, ProviderIcon } from '../provider-display';
import { GoalRing } from '../SessionGoalIsland';
import { formatCompactElapsed, formatTurnDuration } from '../text-format';
import { ContextGauge, isContextRing } from '../transcript-status';
import { FilesFigures } from '../turn-review-parts';
import { usageMoney } from '../usage-format';
import type { ProviderUsage } from '../use-provider-usage';
import { VisualizeIcon } from '../visualize-icon';

export interface StudioData {
  /** Every connected provider that reports limits. */
  usages: readonly ProviderUsage[];
  /** The provider the `usage` element shows. */
  own: ProviderUsage | null;
  context: { percent: number | null; used: number | null; limit: number };
  /** The workflow and the delegation mode as the composer would tell them now; null while no mode is known. */
  route: RouteLabelParts | null;
}

export function usageOf(id: string, data: StudioData): ProviderUsage | null {
  if (id === 'usage') return data.own;
  return data.usages.find((usage) => id === `usage:${usage.subscription}`) ?? null;
}

/** Whether an element has something to show; an id this version does not know has not. */
export function isDrawn(id: string, scene: LayoutScene, data: StudioData): boolean {
  if (!appearsIn(id, scene)) return false;
  if (isUsage(id)) return usageOf(id, data) !== null;
  if (id === 'route') return data.route !== null;
  return id === 'context' || id in ELEMENTS;
}

const SAMPLE = { project: 'mixdog', branch: 'main' };
// 4.5B tokens, 84 tok/s, a 98.0% cache hit.
const READOUT = usageReadoutParts({
  input: 89_900_000,
  cacheRead: 4_405_000_000,
  cacheWrite: 0,
  cacheHitShare: 0.98,
  output: 5_100_000,
  speedOutputTokens: 84_000,
  speedMs: 1_000_000,
});

const MINUTE = 60_000;
const noop = () => undefined;

function Mark({ icon: Icon }: { icon: LucideIcon }) {
  return <Icon size={14} className="composer-island-seg-icon" aria-hidden="true" />;
}

const Word = ({ children }: { children: ReactNode }) => <span className="composer-island-seg-word">{children}</span>;

interface StudioElement {
  name(): string;
  /** What it tells, where its name does not. */
  note?(): string;
  /** Before its name in the order of hiding; without one its face stands there. */
  mark?: ReactNode;
  /** What it tells, for a chip that says no more. */
  face(data: StudioData): ReactNode;
  /** Its control in the composer; `picker`: a new task's, chosen before the first message. */
  control(data: StudioData, picker: boolean): ReactNode;
  /** Its face says no words of its own, so the tray names it. */
  named?: boolean;
}

/** A segment of the island, whichever zone it stands in. */
function segment(className: string, face: () => ReactNode): Pick<StudioElement, 'face' | 'control'> {
  return {
    face,
    control: () => (
      <button type="button" className={`composer-island-seg ${className}`}>
        {face()}
      </button>
    ),
  };
}

/** One of the readouts under the composer. */
function readout(part: keyof typeof READOUT): Pick<StudioElement, 'face' | 'control'> {
  return {
    face: () => <Word>{READOUT[part]?.word}</Word>,
    control: () => (
      <ReadoutPartContext.Provider value={part}>
        <ComposerReadout variants={readoutVariants({ [part]: READOUT[part] })} onClick={noop} title="" />
      </ReadoutPartContext.Provider>
    ),
  };
}

/** An element that stands on its own (composer-extra-elements.tsx). */
function extra(
  icon: LucideIcon | undefined,
  tell: (compact: boolean) => ReactNode,
  compactIcon: LucideIcon | null = icon ?? null
): Pick<StudioElement, 'face' | 'control'> {
  return {
    face: () => (
      <>
        {icon && <Mark icon={icon} />}
        {tell(false)}
      </>
    ),
    control: () => (
      <ZoneForms
        form={(compact) => (
          <ElementSegment compact={compact} title="" icon={(compact ? compactIcon : icon) ?? undefined}>
            {tell(compact)}
          </ElementSegment>
        )}
      />
    ),
  };
}

function opener(name: () => string, icon: LucideIcon): StudioElement {
  return { name, mark: <Mark icon={icon} />, ...extra(icon, (compact) => !compact && <span>{name()}</span>) };
}

const goalRing = <GoalRing kind="active" progress={{ completed: 1, total: 10 }} />;
const goalProgress = <span className="session-goal-progress">1/10</span>;
const project = extra(
  Folder,
  (compact) => !compact && <span className="composer-island-seg-text">{SAMPLE.project}</span>
);
const branch = segment('composer-island-seg-branch', () => (
  <>
    <Mark icon={GitBranch} />
    <span className="composer-island-seg-text">
      <span className="composer-island-seg-label">{SAMPLE.branch}</span>
    </span>
  </>
));
const modelLabel = () => <ModelRouteLabel model="Claude Opus 5.6" effort="xhigh" />;
const inert = { disabled: false, invokeResult: async () => undefined, applySnapshot: noop, onDraftChange: noop };

const ELEMENTS: Record<Exclude<ElementId, `usage:${string}` | 'usage' | 'context'>, StudioElement> = {
  goal: {
    name: () => t('Goal and to-do'),
    mark: <Mark icon={ListTodo} />,
    face: () => (
      <>
        <span className="session-goal-island">{goalRing}</span>
        {goalProgress}
      </>
    ),
    control: () => (
      <div className="session-goal-island">
        <button type="button" className="session-goal-trigger">
          {goalRing}
          <span className="session-goal-meta">{goalProgress}</span>
        </button>
      </div>
    ),
    named: true,
  },
  agents: {
    name: () => t('Agents'),
    mark: <Mark icon={Bot} />,
    ...segment('composer-island-seg-agents', () => (
      <>
        <IslandSegLabel text={t('Island: {{count}} agents', { count: 4 })} count={4} icon="agent" />
        <StateMark working />
      </>
    )),
  },
  shells: {
    name: () => t('Commands'),
    mark: <MxIcon name="shell-prompt" size={14} className="composer-island-seg-icon" aria-hidden="true" />,
    ...segment('composer-island-seg-shell', () => (
      <>
        <IslandSegLabel text={t('Island: {{count}} shells', { count: 1 })} count={1} icon="shell-prompt" />
        <StateMark working />
      </>
    )),
  },
  outputs: {
    name: () => t('Outputs'),
    mark: <Mark icon={Package} />,
    ...extra(Package, (compact) => (
      <ElementCount text={t('Outputs {{count}}', { count: 2 })} count={2} compact={compact} />
    )),
  },
  time: {
    name: () => t('Working time'),
    mark: <Mark icon={Timer} />,
    ...extra(Timer, (compact) => <span>{(compact ? formatCompactElapsed : formatTurnDuration)(725_000)}</span>),
  },
  others: {
    name: () => t('Other conversations'),
    note: () => t('Other conversations that run or wait for approval'),
    mark: <Mark icon={MessagesSquare} />,
    ...extra(MessagesSquare, (compact) => (
      <>
        <ElementCount text={t('Running {{count}}', { count: 2 })} count={2} compact={compact} />
        <ElementCount
          text={t('Waiting for approval {{count}}', { count: 1 })}
          count={1}
          compact={compact}
          tone="warning"
        />
      </>
    )),
  },
  schedule: {
    name: () => t('Schedules'),
    note: () => t('When the next schedule runs'),
    mark: <Mark icon={Clock} />,
    ...extra(Clock, (compact) => <ScheduleValue compact={compact} nextAt={Date.now() + 40 * MINUTE} />),
  },
  studio: {
    name: () => t('Studio'),
    note: () => t('What Studio is generating'),
    mark: <Mark icon={Palette} />,
    ...extra(Palette, (compact) => <StudioValue compact={compact} generating={2} />),
  },
  project: {
    name: () => t('Project'),
    mark: <Mark icon={Folder} />,
    face: project.face,
    control: (data, picker) =>
      picker ? (
        <div className="composer-project-context">
          <Folder size={14} />
          <OpenSelect
            className="context-pill-select project-context-select"
            ariaLabel={t('Project')}
            value=""
            displayValue={SAMPLE.project}
            options={[]}
            onChange={noop}
          />
        </div>
      ) : (
        project.control(data, picker)
      ),
    named: true,
  },
  route: {
    name: () => t('Workflow'),
    face: ({ route }) => route && <RouteLabelFace parts={route} />,
    control: ({ route }, picker) =>
      picker ? (
        <>
          <WorkflowSelect {...inert} />
          <OrchestrationModeSelect {...inert} />
        </>
      ) : (
        route && <ComposerRouteLabel parts={route} />
      ),
    named: true,
  },
  model: {
    name: () => t('Model'),
    mark: <Mark icon={Cpu} />,
    face: () => (
      <>
        {modelLabel()}
        <MxIcon name="chevron-down" size={14} aria-hidden="true" />
      </>
    ),
    control: () => (
      <div className="route-controls">
        <div className="route-editor">
          <button type="button" className="model-trigger">
            <span className="route-trigger-copy">{modelLabel()}</span>
            <ChevronDown size={14} aria-hidden="true" />
          </button>
        </div>
      </div>
    ),
  },
  branch: {
    name: () => t('Branch'),
    mark: <Mark icon={GitBranch} />,
    face: branch.face,
    control: (data, picker) =>
      picker ? (
        <div className="composer-branch-context" data-state="branch">
          <button type="button" className="branch-chip-trigger">
            <GitBranch size={14} aria-hidden="true" />
            <span className="branch-chip-label">{SAMPLE.branch}</span>
            <ChevronDown size={12} aria-hidden="true" />
          </button>
        </div>
      ) : (
        branch.control(data, picker)
      ),
  },
  files: {
    name: () => t('Files'),
    mark: <Mark icon={FileDiff} />,
    ...segment('turn-review-segment', () => (
      <FilesFigures count={22} stats={{ hasLineStats: true, additions: 9048, deletions: 175 }} />
    )),
  },
  git: {
    name: () => t('Git'),
    mark: <Mark icon={GitPullRequest} />,
    face: () => (
      <>
        <Mark icon={GitPullRequest} />
        <Word>{t('Git')}</Word>
      </>
    ),
    control: () => (
      <span className="composer-island-seg composer-island-git">
        <button type="button" className="composer-island-git-main">
          <GitPullRequest size={14} aria-hidden="true" />
          <span>{t('Git')}</span>
        </button>
      </span>
    ),
  },
  pull: {
    name: () => t('Pull request and checks'),
    mark: <Mark icon={CircleCheck} />,
    ...extra(
      GitPullRequest,
      (compact) => (
        <>
          {compact && (
            <CircleCheck size={14} className="composer-island-seg-icon" data-tone="success" aria-hidden="true" />
          )}
          <span className="composer-island-seg-count">#692</span>
          {!compact && (
            <span className="composer-element-words" data-tone="success">
              {t('Checks: Passed')}
            </span>
          )}
        </>
      ),
      null
    ),
  },
  tokens: {
    name: () => t('Tokens'),
    note: () => t('Tokens this conversation used'),
    mark: <Mark icon={Coin} />,
    ...readout('total'),
  },
  speed: {
    name: () => t('Speed'),
    note: () => t('Reply speed'),
    mark: <Mark icon={Gauge} />,
    ...readout('speed'),
  },
  cache: {
    name: () => t('Cache'),
    note: () => t('Share read from the cache'),
    mark: <Mark icon={DatabaseZap} />,
    ...readout('hit'),
  },
  cost: {
    name: () => t('API value'),
    note: () => t('API value of this conversation'),
    mark: <Mark icon={CircleDollarSign} />,
    ...extra(undefined, () => costReadoutItem(usageMoney(3.4)).text),
  },
  'open:terminal': opener(() => t('Terminal'), SquareTerminal),
  'open:browser': opener(() => t('Browser'), Globe),
  'open:files': opener(() => t('File explorer'), FolderTree),
  'open:visualize': opener(() => t('Visualize'), VisualizeIcon),
};

const known = (id: string): StudioElement | undefined => ELEMENTS[id as keyof typeof ELEMENTS];

export function elementName(id: string, data: StudioData): string {
  const separator = separatorKind(id);
  if (separator) return separator === 'line' ? t('Divider') : t('Middle dot');
  if (id === 'usage') return t('Model in use');
  if (id === 'context') return t('Context');
  if (isUsage(id)) return t('{{name}} usage', { name: usageOf(id, data)?.label ?? id });
  return known(id)?.name() ?? id;
}

export function elementNote(id: string, data: StudioData): string {
  if (id === 'usage') return t('Usage that follows the model in use');
  if (id === 'context') return t('Context this conversation fills');
  return known(id)?.note?.() ?? elementName(id, data);
}

/** What an element tells. */
function ElementFace({ id, layout, data }: { id: string; layout: ComposerLayout; data: StudioData }) {
  if (id === 'context') return <ContextFaceView {...data.context} face={layout.context} />;
  if (isUsage(id)) {
    const usage = usageOf(id, data);
    return usage && <UsageFaceView usage={usage} face={usageFaceOf(layout, usage.subscription)} />;
  }
  return known(id)?.face(data) ?? null;
}

/** An element as it stands in the composer. */
export function elementControl(id: string, layout: ComposerLayout, data: StudioData, picker: boolean): ReactNode {
  if (id === 'context') {
    return (
      <span className="composer-model-aside">
        <div
          className="session-context-indicator"
          data-face={isContextRing(layout.context) ? undefined : ''}
          data-active="true"
        >
          <button type="button">
            <ContextGauge {...data.context} face={layout.context} />
          </button>
        </div>
      </span>
    );
  }
  if (isUsage(id)) {
    return (
      <button type="button" className="composer-usage-element">
        <ElementFace id={id} layout={layout} data={data} />
      </button>
    );
  }
  return known(id)?.control(data, picker) ?? null;
}

/** A handle of the page (drag-feedback.css): a finger on a phone holds it still, on a PC it drags at once. */
export const gripOf = (phone: boolean) => (phone ? 'grip hold' : 'grip touch');

/** The inside of a `PIECE`: an element out of its place shows as a capsule of its own on the island. */
export function Piece({ children }: { children: ReactNode }) {
  return (
    <span className="composer-island-pill">
      <span className="composer-island-seg">{children}</span>
    </span>
  );
}
export const PIECE = { className: 'composer-studio-chip composer-island', 'data-mode': 'pill' };

/** An element in the tray: as it will look, named where that says too little. */
export function TrayFace({ id, layout, data }: { id: string; layout: ComposerLayout; data: StudioData }) {
  const separator = separatorKind(id);
  if (separator) return <Separator id={id} />;
  if (isUsage(id)) {
    const usage = usageOf(id, data);
    const most = usage && mostUsedLimit(usage.limits);
    return (
      <>
        {id === 'usage' && elementName(id, data)}
        {usage && <UsageLogoPart provider={usage.provider} />}
        {most && <UsageAmountPart percent={most.percent} form="used" />}
      </>
    );
  }
  return (
    <>
      {(id === 'context' || known(id)?.named) && elementName(id, data)}
      <ElementFace id={id} layout={layout} data={data} />
    </>
  );
}

/** An element by its icon and its name. */
export function NamedFace({ id, data }: { id: string; data: StudioData }) {
  const usage = isUsage(id) ? usageOf(id, data) : null;
  const element = known(id);
  if (element && !element.mark) return element.face(data);
  return (
    <>
      {id === 'context' && <Mark icon={CircleGauge} />}
      {usage && <ProviderIcon provider={usage.provider} width={14} height={14} />}
      {element?.mark}
      {usage && id !== 'usage' ? usage.label : elementName(id, data)}
    </>
  );
}
