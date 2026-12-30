// "Add my picture": after choosing a file the user marks the picture's subject
// (the app keeps chat text off it) and picks the accent, then applies.
import { useState } from 'react';
import { commitCustomSkin, type PreparedSkinImage } from '../desktop-skin';
import { t } from '../i18n';
import { usePressTrigger } from '../immediate-overlay';
import { focalOfPoint } from '../skin-color';
import { Dialog } from '../ui/dialog';
import { Group, Row } from '../ui/group';
import { Slider } from '../ui/slider';
import './skin-panel.css';

const percent = (value: number) => `${value}%`;

export function SkinCustomDialog({
  prepared,
  onClose,
  onApplied,
}: {
  prepared: PreparedSkinImage;
  onClose(): void;
  onApplied(): void;
}) {
  const [point, setPoint] = useState({ x: 0.5, y: 0.5 });
  const [accent, setAccent] = useState(prepared.accent);
  const [failed, setFailed] = useState(false);
  const mark = usePressTrigger<HTMLDivElement>((event) => {
    const box = event.currentTarget.getBoundingClientRect();
    if (!box.width || !box.height) return;
    setPoint({ x: (event.clientX - box.left) / box.width, y: (event.clientY - box.top) / box.height });
  });
  const [focalX, focalY] = focalOfPoint(point.x, point.y).split(' ');
  const axis = (title: string, key: 'x' | 'y') => (
    <Row title={title}>
      <Slider
        value={Math.round(point[key] * 100)}
        format={percent}
        onChange={(value) => setPoint((current) => ({ ...current, [key]: value / 100 }))}
      />
    </Row>
  );
  return (
    <Dialog
      size="middle"
      title={t('Make a skin from my picture')}
      text={t('Click the part of the picture to keep in view when the window crops it.')}
      onClose={onClose}
      error={failed ? t('The skin could not be applied. Try a smaller image.') : undefined}
      main={{
        label: t('Use as skin'),
        onClick: () => {
          setFailed(false);
          // A moving pick is stored first; a full store keeps the dialog open.
          commitCustomSkin({ ...prepared, accent }, point).then(onApplied, () => setFailed(true));
        },
      }}
    >
      {/* The pointer marks a point on the picture; the two sliders below set
          the same point one axis at a time, for the keyboard and screen readers. */}
      <div className="skin-focal" aria-hidden="true" data-focal={`${focalX} ${focalY}`} {...mark}>
        <img src={prepared.dataUrl} alt="" draggable={false} />
        <div className="skin-focal-safe">
          <span>{t('Where the chat sits')}</span>
        </div>
        <div className="skin-focal-pin" style={{ left: focalX, top: focalY }} />
      </div>
      <Group title={t('Subject position')}>
        {axis(t('Horizontal position'), 'x')}
        {axis(t('Vertical position'), 'y')}
        <Row title={t('Accent colors from the picture')} layout="auto">
          <div className="skin-swatches">
            {prepared.swatches.map((color) => (
              <button
                type="button"
                key={color}
                className="skin-swatch"
                style={{ background: color }}
                aria-label={color}
                aria-pressed={accent === color}
                onClick={() => setAccent(color)}
              />
            ))}
          </div>
        </Row>
      </Group>
    </Dialog>
  );
}
