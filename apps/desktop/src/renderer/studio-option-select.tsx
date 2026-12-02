import {
  Brain,
  Copy,
  FileImage,
  Film,
  Globe,
  Layers,
  type LucideIcon,
  Maximize,
  Mic,
  Ratio,
  Scaling,
  Sparkle,
  Timer,
  Volume2,
} from 'lucide-react';
import { OpenSelect } from './OpenSelect';
import type { StudioOptionRow } from './studio-route-menu-model';

const OPTION_ICONS: Record<string, LucideIcon> = {
  aspectRatio: Ratio,
  resolution: Maximize,
  size: Scaling,
  quality: Sparkle,
  background: Layers,
  thinking: Brain,
  audio: Volume2,
  duration: Timer,
  count: Copy,
  format: FileImage,
  frames: Film,
  search: Globe,
  voice: Mic,
};

const RATIO = /^(\d+(?:\.\d+)?):(\d+(?:\.\d+)?)$/;

function ratioSides(value: string): [number, number] | null {
  const match = RATIO.exec(value);
  return match ? [Number(match[1]), Number(match[2])] : null;
}

/** Widest first and tallest last; a free choice ("auto") leads. */
export function byShape(a: { value: string }, b: { value: string }): number {
  const width = (value: string) => {
    const sides = ratioSides(value);
    return sides ? sides[0] / sides[1] : Number.POSITIVE_INFINITY;
  };
  return width(b.value) - width(a.value);
}

/** An aspect ratio drawn as its own outline, the longer side 18px; a free choice ("auto") is a dashed square. */
export function RatioShape({ value }: { value: string }) {
  const sides = ratioSides(value);
  if (!sides) return <span className="studio-ratio-shape" data-free="" />;
  const [width, height] = sides;
  const side = 18 / Math.max(width, height);
  return <span className="studio-ratio-shape" style={{ width: width * side, height: height * side }} />;
}

/** One model option as a select: a session panel row (its name, then its value at the row's end) or a
 *  chip of its value under the card, marked with the row's icon. The aspect ratios are picked by their shapes. */
export function StudioOptionSelect({ row, chip = false }: { row: StudioOptionRow; chip?: boolean }) {
  const Icon = OPTION_ICONS[row.id] ?? Sparkle;
  const ratio = row.id === 'aspectRatio';
  return (
    <OpenSelect
      className={chip ? 'context-pill-select studio-option-chip' : 'session-rail-select studio-rail-option'}
      menuWidth={chip ? undefined : 'anchor'}
      menuMinWidth={ratio ? 232 : undefined}
      tiles={ratio ? 4 : undefined}
      ariaLabel={row.label}
      tooltip={chip ? row.label : undefined}
      leading={<Icon size={14} aria-hidden="true" />}
      value={row.value}
      displayValue={chip ? row.valueLabel : row.label}
      trailing={chip ? undefined : <span className="studio-rail-value">{row.valueLabel}</span>}
      disabled={row.disabled}
      options={
        ratio
          ? [...row.options]
              .sort(byShape)
              .map((option) => ({ ...option, leading: <RatioShape value={option.value} /> }))
          : row.options
      }
      onChange={row.onPick}
    />
  );
}
