// The composer's elements as its settings page shows them: with sample values, but usage and context with the user's own.
import {
  Bot,
  CircleCheck,
  CircleDollarSign,
  CircleGauge,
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
  SquareTerminal,
  Timer,
} from 'lucide-react';
import type { ReactNode } from 'react';
import { type ComposerLayout, type ElementId, separatorKind, usageFaceOf } from '../composer-layout';
import { ContextFaceView, mostUsedLimit, UsageAmountPart, UsageFaceView, UsageLogoPart } from '../composer-usage-face';
import { RouteLabelFace, type RouteLabelParts } from '../composer-route-label';
import { Coin, type ReadoutItem, usageReadoutParts } from '../composer-usage-readout';
import { DiffStats } from '../diff-stats';
import { t } from '../i18n';
import { IslandSegLabel, StateMark } from '../island-marks';
import { MxIcon } from '../MxIcon';
import { ModelRouteLabel, ProviderIcon } from '../provider-display';
import { GoalRing } from '../SessionGoalIsland';
import { formatElapsed } from '../text-format';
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

/** A conversation under way, or a new task before its first message. */
export type StudioScene = 'conversation' | 'new-task';

/** What a new task has nothing to tell of yet. */
const LATER: readonly string[] = [
  'goal',
  'agents',
  'shells',
  'outputs',
  'time',
  'files',
  'git',
  'pull',
  'tokens',
  'speed',
  'cache',
  'cost',
];
/** What is chosen before the first message. */
export const PICKERS: readonly string[] = ['project', 'route', 'branch'];

export const isUsage = (id: string) => id === 'usage' || id.startsWith('usage:');

export function usageOf(id: string, data: StudioData): ProviderUsage | null {
  if (id === 'usage') return data.own;
  return data.usages.find((usage) => id === `usage:${usage.subscription}`) ?? null;
}

/** Whether an element has something to show; an id this version does not know has not. */
export function isDrawn(id: string, scene: StudioScene, data: StudioData): boolean {
  if (isUsage(id)) return usageOf(id, data) !== null;
  if (id === 'route') return data.route !== null;
  return (id === 'context' || id in ELEMENTS) && !(scene === 'new-task' && LATER.includes(id));
}

const SAMPLE = { project: 'mixdog', branch: 'main' };
// 4.5B tokens, 84 tok/s, a 98.0% cache hit.
const READOUT = usageReadoutParts({
  input: 89_900_000,
  cacheRead: 4_405_000_000,
  cacheWrite: 0,
  output: 5_100_000,
  speedOutputTokens: 84_000,
  speedMs: 1_000_000,
});

/** The words of a readout item, and its icon and figure for a narrow zone. */
function Figure({ item }: { item: ReadoutItem | null }) {
  if (!item) return null;
  const Icon = item.icon === 'dot' ? null : item.icon;
  return (
    <>
      <span className="composer-island-seg-word">{item.word}</span>
      <span className="composer-studio-tight composer-readout-item">
        {Icon && <Icon size={12} aria-hidden="true" />}
        {item.text}
      </span>
    </>
  );
}

function Mark({ icon: Icon }: { icon: LucideIcon }) {
  return <Icon size={14} className="composer-island-seg-icon" aria-hidden="true" />;
}

const Word = ({ children }: { children: ReactNode }) => <span className="composer-island-seg-word">{children}</span>;
const Count = ({ children }: { children: ReactNode }) => <span className="composer-island-seg-count">{children}</span>;

interface StudioElement {
  name(): string;
  /** What it tells, where its name does not. */
  note?(): string;
  /** Before its name in the order of hiding; without one its face stands there. */
  mark?: ReactNode;
  face(data: StudioData): ReactNode;
  /** Its face says no words of its own, so the tray names it. */
  named?: boolean;
}

const ELEMENTS: Record<Exclude<ElementId, `usage:${string}` | 'usage' | 'context'>, StudioElement> = {
  goal: {
    name: () => t('Goal and to-do'),
    mark: <Mark icon={ListTodo} />,
    face: () => (
      <>
        <span className="session-goal-island">
          <GoalRing kind="active" progress={{ completed: 1, total: 10 }} />
        </span>
        <span className="session-goal-progress">1/10</span>
      </>
    ),
    named: true,
  },
  agents: {
    name: () => t('Agents'),
    mark: <Mark icon={Bot} />,
    face: () => (
      <>
        <IslandSegLabel text={t('Island: {{count}} agents', { count: 4 })} count={4} icon="agent" />
        <StateMark working />
      </>
    ),
  },
  shells: {
    name: () => t('Commands'),
    mark: <MxIcon name="shell-prompt" size={14} className="composer-island-seg-icon" aria-hidden="true" />,
    face: () => (
      <>
        <IslandSegLabel text={t('Island: {{count}} shells', { count: 1 })} count={1} icon="shell-prompt" />
        <StateMark working />
      </>
    ),
  },
  outputs: {
    name: () => t('Outputs'),
    mark: <Mark icon={Package} />,
    face: () => (
      <>
        <Mark icon={Package} />
        <Word>{t('Outputs')}</Word>
        <Count>2</Count>
      </>
    ),
  },
  time: {
    name: () => t('Working time'),
    mark: <Mark icon={Timer} />,
    face: () => (
      <>
        <Mark icon={Timer} />
        {formatElapsed(725_000)}
      </>
    ),
  },
  others: {
    name: () => t('Other conversations'),
    note: () => t('Other conversations that run or wait for approval'),
    mark: <Mark icon={MessagesSquare} />,
    face: () => (
      <>
        <Mark icon={MessagesSquare} />
        <Word>{t('In progress')}</Word>
        <Count>2</Count>
        <span className="composer-studio-waiting">
          <Word>{t('Approval needed')}</Word> 1
        </span>
      </>
    ),
  },
  project: {
    name: () => t('Project'),
    mark: <Mark icon={Folder} />,
    face: () => (
      <>
        <Mark icon={Folder} />
        <Word>{SAMPLE.project}</Word>
      </>
    ),
    named: true,
  },
  route: {
    name: () => t('Workflow'),
    face: ({ route }) => route && <RouteLabelFace parts={route} />,
    named: true,
  },
  model: {
    name: () => t('Model'),
    mark: <Mark icon={Cpu} />,
    face: () => (
      <>
        <ModelRouteLabel model="Claude Opus 5.6" effort="xhigh" />
        <MxIcon name="chevron-down" size={14} aria-hidden="true" />
      </>
    ),
  },
  branch: {
    name: () => t('Branch'),
    mark: <Mark icon={GitBranch} />,
    face: () => (
      <>
        <Mark icon={GitBranch} />
        <span className="composer-island-seg-label">{SAMPLE.branch}</span>
      </>
    ),
  },
  files: {
    name: () => t('Files'),
    mark: <Mark icon={FileDiff} />,
    face: () => (
      <>
        <IslandSegLabel text={t('Island: {{count}} files', { count: 22 })} count={22} icon="file-diff" />
        <DiffStats additions={9048} deletions={175} />
      </>
    ),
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
  },
  pull: {
    name: () => t('Pull request and checks'),
    mark: <Mark icon={CircleCheck} />,
    face: () => (
      <>
        <Mark icon={CircleCheck} />
        <Word>#692</Word>
        <span className="composer-studio-passed">{t('Passed')}</span>
      </>
    ),
  },
  tokens: {
    name: () => t('Tokens'),
    note: () => t('Tokens this conversation used'),
    mark: <Mark icon={Coin} />,
    face: () => <Figure item={READOUT.total} />,
  },
  speed: {
    name: () => t('Speed'),
    note: () => t('Reply speed'),
    mark: <Mark icon={Gauge} />,
    face: () => <Figure item={READOUT.speed} />,
  },
  cache: {
    name: () => t('Cache'),
    note: () => t('Share read from the cache'),
    mark: <Mark icon={DatabaseZap} />,
    face: () => <Figure item={READOUT.hit} />,
  },
  cost: {
    name: () => t('Cost'),
    note: () => t('Cost of this conversation'),
    mark: <Mark icon={CircleDollarSign} />,
    face: () => <Count>{usageMoney(3.4)}</Count>,
  },
  'open:terminal': opener(() => t('Terminal'), SquareTerminal),
  'open:browser': opener(() => t('Browser'), Globe),
  'open:files': opener(() => t('File explorer'), FolderTree),
  'open:visualize': opener(() => t('Visualize'), VisualizeIcon),
};

function opener(name: () => string, icon: LucideIcon): StudioElement {
  return {
    name,
    mark: <Mark icon={icon} />,
    face: () => (
      <>
        <Mark icon={icon} />
        <Word>{name()}</Word>
      </>
    ),
  };
}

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

/** An element as it shows in the composer. */
export function ElementFace({ id, layout, data }: { id: string; layout: ComposerLayout; data: StudioData }) {
  if (id === 'context') return <ContextFaceView {...data.context} face={layout.context} />;
  if (isUsage(id)) {
    const usage = usageOf(id, data);
    return usage && <UsageFaceView usage={usage} face={usageFaceOf(layout, usage.subscription)} />;
  }
  return known(id)?.face(data) ?? null;
}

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
  if (separator) return <span className="composer-studio-separator" data-kind={separator} />;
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
