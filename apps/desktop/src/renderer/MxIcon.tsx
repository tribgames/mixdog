import { createElement, type ComponentType, type SVGProps } from 'react';
import {
  createLucideIcon,
  AlertTriangle,
  ArrowLeftRight,
  Bot,
  Check,
  CircleAlert,
  MessageSquare,
  Pause,
  Target,
  FileDiff,
  Bug,
  Circle,
  CircleDot,
  CirclePause,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  ChevronsUpDown,
  Copy,
  Crosshair,
  Clock,
  FileClock,
  FileText,
  FlaskConical,
  Folder,
  History,
  Image,
  ListChecks,
  LoaderCircle,
  Merge,
  MoreHorizontal,
  Pencil,
  Play,
  Plus,
  RefreshCw,
  RotateCcw,
  Search,
  SkipForward,
  Square,
  StepForward,
  Terminal,
  Trash2,
  Undo2,
  X,
  Zap,
} from 'lucide-react';

// The island's shell glyph: a compact chevron with a short underscore close to it,
// optically centred on the 24-unit grid so it carries the same weight as the
// agent and file glyphs (lucide's Terminal spreads the two marks apart).
const ShellPrompt = createLucideIcon('ShellPrompt', [
  ['path', { d: 'm4 5 7 7-7 7', key: 'chevron' }],
  ['path', { d: 'M13 19h7', key: 'underscore' }],
]);

// Slim triangles with softened corners: 10px high at size 16, their stroke included.
const TriangleLeft = createLucideIcon('TriangleLeft', [
  ['path', { d: 'M16.8 6.3Q16.8 4.7 15.5 5.6L7.9 11.1Q6.6 12 7.9 12.9L15.5 18.4Q16.8 19.3 16.8 17.7Z', key: 'left' }],
]);
const TriangleRight = createLucideIcon('TriangleRight', [
  ['path', { d: 'M7.2 6.3Q7.2 4.7 8.5 5.6L16.1 11.1Q17.4 12 16.1 12.9L8.5 18.4Q7.2 19.3 7.2 17.7Z', key: 'right' }],
]);

// Built with createElement, not JSX, so the vite build and the tsx test harness agree on the runtime without a React global.
const GLYPHS: Record<string, ComponentType<SVGProps<SVGSVGElement> & { size?: number | string }>> = {
  agent: Bot,
  // Goal segment state glyphs: the shape, not only the tint, names the state.
  'goal-active': Target,
  'goal-paused': Pause,
  'goal-blocked': CircleAlert,
  'goal-waiting': MessageSquare,
  check: Check,
  'file-diff': FileDiff,
  breakpoint: CircleDot,
  debug: Bug,
  'check-small': Check,
  'chevron-down': ChevronDown,
  'chevron-grabber-vertical': ChevronsUpDown,
  'chevron-left': ChevronLeft,
  'chevron-right': ChevronRight,
  clock: Clock,
  'close-small': X,
  copy: Copy,
  continue: Play,
  delete: Trash2,
  edit: Pencil,
  'file-clock': FileClock,
  folder: Folder,
  goal: Crosshair,
  history: History,
  'in-progress': CircleDot,
  loading: LoaderCircle,
  merge: Merge,
  'magnifying-glass': Search,
  more: MoreHorizontal,
  'open-file': FileText,
  paused: CirclePause,
  pending: Circle,
  photo: Image,
  plus: Plus,
  output: Terminal,
  play: Play,
  refresh: RefreshCw,
  reset: RotateCcw,
  restore: Undo2,
  'step-in': StepForward,
  'step-out': SkipForward,
  'step-over': StepForward,
  stop: Square,
  swap: ArrowLeftRight,
  tasks: ListChecks,
  terminal: Terminal,
  'shell-prompt': ShellPrompt,
  tests: FlaskConical,
  'triangle-left': TriangleLeft,
  'triangle-right': TriangleRight,
  warning: AlertTriangle,
  zap: Zap,
};

/** The glyphs drawn filled; everything else stays stroked. */
const FILLED = new Set(['stop', 'triangle-left', 'triangle-right']);

export function MxIcon({
  name,
  size = 16,
  className = '',
  ...rest
}: {
  name: string;
  size?: number;
} & SVGProps<SVGSVGElement>) {
  const Glyph = GLYPHS[name];
  if (!Glyph) return null;
  return createElement(Glyph, {
    size,
    fill: FILLED.has(name) ? 'currentColor' : 'none',
    'aria-hidden': 'true',
    focusable: 'false',
    className: `mx-icon ${className}`.trim(),
    ...rest,
  });
}
