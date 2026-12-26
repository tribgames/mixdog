import type { CSSProperties } from 'react';
import { type ControlNameProps, useControlName } from './field';
import './slider.css';

/** A value along a track, with its figure at the end. */
export function Slider({
  value,
  min = 0,
  max = 100,
  step = 1,
  format = String,
  disabled,
  onChange,
  ...named
}: ControlNameProps & {
  value: number;
  min?: number;
  max?: number;
  step?: number;
  /** The figure as it is read ("60%", "8s"). */
  format?(value: number): string;
  disabled?: boolean;
  onChange(value: number): void;
}) {
  const name = useControlName(named);
  const text = format(value);
  return (
    <span className="mx-slider">
      <input
        {...name}
        type="range"
        min={min}
        max={max}
        step={step}
        value={value}
        disabled={disabled}
        aria-valuetext={text}
        style={{ '--at': (value - min) / (max - min || 1) } as CSSProperties}
        onChange={(event) => onChange(Number(event.currentTarget.value))}
      />
      <output>{text}</output>
    </span>
  );
}
