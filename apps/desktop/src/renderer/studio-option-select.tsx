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
import { Row } from './ui/group';
import { Segmented } from './ui/segments';
import { Select } from './ui/select';
import { Switch } from './ui/switch';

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

/** One model option: a line of the session panel (its name, then a field with its value), or a chip of its value under
 *  the card, marked with the line's icon. The aspect ratios are picked by their shapes. */
export function StudioOptionSelect({ row, chip = false }: { row: StudioOptionRow; chip?: boolean }) {
  const Icon = OPTION_ICONS[row.id] ?? Sparkle;
  const icon = <Icon size={14} aria-hidden="true" />;
  const ratio = row.id === 'aspectRatio';
  const pick = {
    menuMinWidth: ratio ? 232 : undefined,
    tiles: ratio ? 4 : undefined,
    value: row.value,
    disabled: row.disabled,
    options: ratio
      ? [...row.options].sort(byShape).map((option) => ({ ...option, leading: <RatioShape value={option.value} /> }))
      : row.options,
    onChange: row.onPick,
  };
  if (chip) {
    return (
      <OpenSelect
        {...pick}
        className="context-pill-select studio-option-chip"
        ariaLabel={row.label}
        tooltip={row.label}
        leading={icon}
        displayValue={row.valueLabel}
      />
    );
  }
  const on = row.id === 'audio' && row.options.length === 2 && row.options.find((option) => option.value !== 'off');
  if (on && row.options.some((option) => option.value === 'off')) {
    return (
      <Row size="sm" title={row.label} leading={icon} layout="auto">
        <Switch
          checked={row.value !== 'off'}
          disabled={row.disabled}
          onChange={(next) => row.onPick(next ? on.value : 'off')}
        />
      </Row>
    );
  }
  if (row.id === 'count' && row.options.length <= 4) {
    return (
      <Row size="sm" title={row.label} leading={icon} layout="auto">
        <Segmented
          size="sm"
          value={row.value}
          disabled={row.disabled}
          options={row.options.map(({ value }) => ({ value, label: value }))}
          onChange={row.onPick}
        />
      </Row>
    );
  }
  return (
    <Row size="sm" title={row.label} leading={icon}>
      <Select {...pick} size="sm" align="end" menuMinWidth={232} />
    </Row>
  );
}
