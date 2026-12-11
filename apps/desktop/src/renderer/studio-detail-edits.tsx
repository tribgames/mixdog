import { Brush, Eraser, Expand, Film, Gauge, ImageUpscale, Layers, SlidersHorizontal, type LucideIcon } from 'lucide-react';
import { useState, type ReactNode } from 'react';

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
  type StudioRework,
} from './studio-support';

/** The upscale that keeps a picture's size: Dreamina's plain upscale beside its smart one. */
const PLAIN_UPSCALE = 'normal';

/** The upscale models Dreamina names, with Auto (its own choice) first. */
function upscaleModelOptions(models: readonly string[]) {
  return [{ value: '', label: t('Auto') }, ...models.map((model) => ({ value: model, label: model }))];
}

/** One rework that runs at a size or a rate: its choices side by side, or one menu where the rail is
 *  narrow; `setting` is a choice made before picking one (the model an upscale runs on). */
function StudioDetailEditChoice({
  icon: Icon,
  label,
  values,
  valueLabel = (value) => value,
  choiceLabel,
  setting,
  onPick,
}: {
  icon: LucideIcon;
  label: string;
  values: readonly string[];
  valueLabel?: (value: string) => string;
  /** The words a screen reader hears for one choice. */
  choiceLabel: (value: string) => string;
  setting?: ReactNode;
  onPick: (value: string) => void;
}) {
  return (
    <div className="studio-detail-edit">
      <Icon size={15} aria-hidden="true" />
      <span>{label}</span>
      {setting}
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

/** Dreamina's reworks of a finished video: upscaled (on an upscale model of its choice or the one picked),
 *  smoothed to a frame rate, turned into a depth video, or a draft rendered in full, each at the values the
 *  installed CLI accepts. Each is a run of its own that lands in the gallery, bounded by the per-run credit
 *  limit. */
export function StudioDetailEdits({
  asset,
  creditLimit,
  reworks,
  onEdit,
}: {
  asset: MediaAsset;
  creditLimit: number | null;
  reworks: readonly StudioRework[];
  onEdit: (asset: MediaAsset, model: string, options: Record<string, string>) => void;
}) {
  const [upscaleModel, setUpscaleModel] = useState('');
  const run =
    (model: string, option: string, more: Record<string, string> = {}) =>
    (value: string) =>
      onEdit(asset, model, { [option]: value, ...more });
  const rework = (model: string) => reworks.find((entry) => entry.model === model);
  const upscale = rework(STUDIO_EDIT_UPSCALE);
  const upscaleModels = upscale?.upscaleModel ?? [];
  const motionRates = rework(STUDIO_EDIT_INTERPOLATE)?.fps ?? [];
  const depthSizes = rework(STUDIO_EDIT_DEPTH)?.resolution ?? [];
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
      {upscale?.resolution?.length ? (
        <StudioDetailEditChoice
          icon={ImageUpscale}
          label={t('Upscale')}
          values={upscale.resolution}
          choiceLabel={(size) => t('Upscale to {{size}}', { size })}
          setting={
            upscaleModels.length ? (
              <OpenSelect
                className="studio-detail-edit-model"
                ariaLabel={t('Model')}
                value={upscaleModel}
                displayValue={upscaleModel || t('Auto')}
                options={upscaleModelOptions(upscaleModels)}
                onChange={setUpscaleModel}
              />
            ) : null
          }
          onPick={run(STUDIO_EDIT_UPSCALE, 'resolution', upscaleModel ? { upscaleModel } : {})}
        />
      ) : null}
      {motionRates.length ? (
        <StudioDetailEditChoice
          icon={Gauge}
          label={t('Smooth motion')}
          values={motionRates}
          valueLabel={(fps) => `${fps} fps`}
          choiceLabel={(rate) => t('Smooth motion ({{rate}})', { rate })}
          onPick={run(STUDIO_EDIT_INTERPOLATE, 'fps')}
        />
      ) : null}
      {depthSizes.length ? (
        <StudioDetailEditChoice
          icon={Layers}
          label={t('Depth video')}
          values={depthSizes}
          choiceLabel={(size) => t('Depth video at {{size}}', { size })}
          onPick={run(STUDIO_EDIT_DEPTH, 'resolution')}
        />
      ) : null}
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
  const engineKey = studioEditEngineKey(engine);
  // The upscale settings picked belong to the engine that offered them: another engine starts from its own.
  const [picked, setPicked] = useState<{ engine: string; upscaleModel: string; detail: number | null }>({
    engine: engineKey,
    upscaleModel: '',
    detail: null,
  });
  const own = picked.engine === engineKey ? picked : { engine: engineKey, upscaleModel: '', detail: null };
  const { upscaleModel, detail } = own;
  const setUpscaleModel = (value: string) => setPicked({ ...own, upscaleModel: value });
  const setDetail = (value: number) => setPicked({ ...own, detail: value });
  const detailRange = upscale?.detail;
  const shownDetail = detail ?? detailRange?.default ?? detailRange?.min ?? 0;
  const upscaleModels = upscale?.models ?? [];
  const plainUpscale = upscale?.modes?.includes(PLAIN_UPSCALE) ?? false;
  // A named upscale model takes no detail strength; a strength left where the CLI puts it is not sent.
  const upscaleTo = (value: string): Omit<StudioEdit, 'assetId'> => {
    if (value === PLAIN_UPSCALE) return { id: 'upscale', mode: PLAIN_UPSCALE };
    if (upscaleModel) return { id: 'upscale', resolution: value, upscaleModel };
    return detail !== null && detail !== detailRange?.default
      ? { id: 'upscale', resolution: value, detail }
      : { id: 'upscale', resolution: value };
  };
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
        {upscale?.resolutions.length || plainUpscale ? (
          <OpenSelect
            className="studio-detail-edit-menu"
            ariaLabel={t('Upscale')}
            leading={<ImageUpscale size={15} aria-hidden="true" />}
            displayValue={t('Upscale')}
            value=""
            options={[
              ...(plainUpscale ? [{ value: PLAIN_UPSCALE, label: t('Standard') }] : []),
              ...(upscale?.resolutions ?? []).map((resolution) => ({ value: resolution, label: resolution })),
            ]}
            onChange={(value) => onEdit(asset, upscaleTo(value))}
          />
        ) : null}
        {detailRange || upscaleModels.length ? (
          <div className="studio-detail-edit studio-detail-edit-upscale-settings">
            <SlidersHorizontal size={15} aria-hidden="true" />
            {detailRange ? (
              <label className="studio-detail-edit-detail">
                <span>{t('Detail')}</span>
                <input
                  type="range"
                  min={detailRange.min}
                  max={detailRange.max}
                  step={1}
                  value={shownDetail}
                  disabled={Boolean(upscaleModel)}
                  onChange={(event) => setDetail(Number(event.currentTarget.value))}
                />
                <span>{shownDetail}</span>
              </label>
            ) : null}
            {upscaleModels.length ? (
              <OpenSelect
                className="studio-detail-edit-model"
                ariaLabel={t('Model')}
                value={upscaleModel}
                displayValue={upscaleModel || t('Auto')}
                options={upscaleModelOptions(upscaleModels)}
                onChange={setUpscaleModel}
              />
            ) : null}
          </div>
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
