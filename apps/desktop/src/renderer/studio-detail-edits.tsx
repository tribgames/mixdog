import { Brush, Eraser, Expand, Film, Gauge, ImageUpscale, Layers, type LucideIcon } from 'lucide-react';

import { OpenSelect } from './OpenSelect';
import { t } from './i18n';
import { byShape, RatioShape } from './studio-option-select';
import {
  pillLabel,
  STUDIO_EDIT_DEPTH,
  STUDIO_EDIT_INTERPOLATE,
  STUDIO_EDIT_PROMOTE,
  STUDIO_EDIT_UPSCALE,
  studioEditEngineKey,
  type MediaAsset,
  type StudioEdit,
  type StudioEditEngine,
} from './studio-support';

const VIDEO_UPSCALE_SIZES = ['2K', '4K'] as const;
const MOTION_RATES = ['30', '60'] as const;
const DEPTH_SIZES = ['480p', '720p'] as const;

/** One rework that runs at a size or a rate: its choices side by side, or one menu where the rail is
 *  narrow. */
function StudioDetailEditChoice({
  icon: Icon,
  label,
  values,
  valueLabel = (value) => value,
  choiceLabel,
  onPick,
}: {
  icon: LucideIcon;
  label: string;
  values: readonly string[];
  valueLabel?: (value: string) => string;
  /** The words a screen reader hears for one choice. */
  choiceLabel: (value: string) => string;
  onPick: (value: string) => void;
}) {
  return (
    <div className="studio-detail-edit">
      <Icon size={15} aria-hidden="true" />
      <span>{label}</span>
      <span className="studio-detail-edit-sizes">
        {values.map((value) => (
          <button key={value} type="button" aria-label={choiceLabel(valueLabel(value))} onClick={() => onPick(value)}>
            {valueLabel(value)}
          </button>
        ))}
      </span>
      <OpenSelect
        className="studio-detail-edit-pick"
        ariaLabel={label}
        leading={<Icon size={15} aria-hidden="true" />}
        displayValue={label}
        value=""
        options={values.map((value) => ({ value, label: valueLabel(value) }))}
        onChange={onPick}
      />
    </div>
  );
}

/** Dreamina's reworks of a finished video: upscaled, smoothed to a frame rate, turned into a depth video,
 *  or a draft rendered in full. Each is a run of its own that lands in the gallery, bounded by the per-run
 *  credit limit. */
export function StudioDetailEdits({
  asset,
  creditLimit,
  onEdit,
}: {
  asset: MediaAsset;
  creditLimit: number | null;
  onEdit: (asset: MediaAsset, model: string, options: Record<string, string>) => void;
}) {
  const run = (model: string, option: string) => (value: string) => onEdit(asset, model, { [option]: value });
  const draftSizes = asset.dreaminaDraft?.resolutions ?? [];
  return (
    <section className="studio-detail-block studio-detail-block--edits">
      <div className="studio-detail-block-head">
        <span>{t('POST-PROCESSING')}</span>
      </div>
      {draftSizes.length ? (
        <StudioDetailEditChoice
          icon={Film}
          label={t('Full render')}
          values={draftSizes}
          valueLabel={pillLabel}
          choiceLabel={(size) => t('Full render ({{size}})', { size })}
          onPick={run(STUDIO_EDIT_PROMOTE, 'resolution')}
        />
      ) : null}
      <StudioDetailEditChoice
        icon={ImageUpscale}
        label={t('Upscale')}
        values={VIDEO_UPSCALE_SIZES}
        choiceLabel={(size) => t('Upscale to {{size}}', { size })}
        onPick={run(STUDIO_EDIT_UPSCALE, 'resolution')}
      />
      <StudioDetailEditChoice
        icon={Gauge}
        label={t('Smooth motion')}
        values={MOTION_RATES}
        valueLabel={(fps) => `${fps} fps`}
        choiceLabel={(rate) => t('Smooth motion ({{rate}})', { rate })}
        onPick={run(STUDIO_EDIT_INTERPOLATE, 'fps')}
      />
      <StudioDetailEditChoice
        icon={Layers}
        label={t('Depth video')}
        values={DEPTH_SIZES}
        choiceLabel={(size) => t('Depth video at {{size}}', { size })}
        onPick={run(STUDIO_EDIT_DEPTH, 'resolution')}
      />
      {creditLimit !== null ? (
        <p className="studio-detail-edit-note">
          {t('Dreamina · up to {{credits}} credits', { credits: creditLimit })}
        </p>
      ) : null}
    </section>
  );
}

/** The edits of a finished picture, made by the model picked for them: its background cut out, an
 *  upscale, a change in words to an area painted on it or to all of it, or its frame widened. Each is a
 *  run of its own that lands in the gallery. */
export function StudioDetailImageEdits({
  asset,
  engines,
  engine,
  creditLimit,
  onEdit,
  onPaint,
  onPickEngine,
}: {
  asset: MediaAsset;
  engines: readonly StudioEditEngine[];
  engine: StudioEditEngine;
  /** The most one run may spend, when the engine spends connector credits. */
  creditLimit: number | null;
  onEdit: (asset: MediaAsset, edit: Omit<StudioEdit, 'assetId'>) => void;
  onPaint: (asset: MediaAsset) => void;
  onPickEngine: (key: string) => void;
}) {
  const { cutout, upscale, area, retouch, expand } = engine.edits;
  const spend =
    creditLimit !== null ? t('Dreamina · up to {{credits}} credits', { credits: creditLimit }) : undefined;
  return (
    <section className="studio-detail-block studio-detail-block--edits studio-detail-block--image-edits">
      <div className="studio-detail-block-head">
        <span>{t('EDIT')}</span>
        {engines.length > 1 ? (
          <OpenSelect
            className="studio-detail-edit-engine"
            ariaLabel={t('Edit with')}
            tooltip={spend}
            value={studioEditEngineKey(engine)}
            displayValue={engine.label}
            options={engines.map((entry) => ({
              value: studioEditEngineKey(entry),
              label: entry.label,
              description: entry.laneLabel,
            }))}
            onChange={onPickEngine}
          />
        ) : (
          <span className="studio-detail-edit-engine" data-tooltip={spend}>
            {engine.label}
          </span>
        )}
      </div>
      {spend ? <p className="studio-detail-edit-note">{spend}</p> : null}
      <div className="studio-detail-edit-tools">
        {cutout ? (
          <button type="button" className="studio-detail-edit" onClick={() => onEdit(asset, { id: 'cutout' })}>
            <Eraser size={15} aria-hidden="true" />
            <span>{t('Remove background')}</span>
          </button>
        ) : null}
        {area || retouch ? (
          <button type="button" className="studio-detail-edit" onClick={() => onPaint(asset)}>
            <Brush size={15} aria-hidden="true" />
            <span>{t('Edit area')}</span>
          </button>
        ) : null}
        {upscale?.resolutions.length ? (
          <OpenSelect
            className="studio-detail-edit-menu"
            ariaLabel={t('Upscale')}
            leading={<ImageUpscale size={15} aria-hidden="true" />}
            displayValue={t('Upscale')}
            value=""
            options={upscale.resolutions.map((resolution) => ({ value: resolution, label: resolution }))}
            onChange={(resolution) => onEdit(asset, { id: 'upscale', resolution })}
          />
        ) : null}
        {expand?.ratios.length ? (
          <OpenSelect
            className="studio-detail-edit-menu"
            ariaLabel={t('Expand image')}
            leading={<Expand size={15} aria-hidden="true" />}
            displayValue={t('Expand image')}
            value=""
            menuMinWidth={232}
            tiles={4}
            options={expand.ratios
              .map((ratio) => ({ value: ratio, label: ratio }))
              .sort(byShape)
              .map((option) => ({ ...option, leading: <RatioShape value={option.value} /> }))}
            onChange={(ratio) => onEdit(asset, { id: 'expand', ratio })}
          />
        ) : null}
      </div>
    </section>
  );
}
