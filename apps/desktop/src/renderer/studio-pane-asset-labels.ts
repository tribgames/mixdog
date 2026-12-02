import {
  laneSpec,
  modelControls,
  studioEditLabel,
  studioReworkLabel,
  type MediaAsset,
  type MediaLane,
} from './studio-support';

export function studioAssetModelLabel(lanes: readonly MediaLane[], asset: MediaAsset): string {
  const rework = studioReworkLabel(asset.model);
  if (rework) return rework;
  const label =
    laneSpec(lanes.find((entry) => entry.id === asset.lane) ?? null, asset.kind)?.models.find(
      (entry) => entry.id === asset.model
    )?.label || asset.model;
  return asset.edit ? `${studioEditLabel(asset.edit.id)} · ${label}` : label;
}

/** The voice a work was asked to speak in, by the name its model gives it. */
export function studioAssetVoiceLabel(lanes: readonly MediaLane[], asset: MediaAsset): string {
  const recorded = (asset.options || {}) as Record<string, unknown>;
  const voices = Array.isArray(recorded.voices) ? recorded.voices : [];
  const id = String(recorded.voice || voices[0] || '');
  if (!id) return '';
  const spec = laneSpec(lanes.find((entry) => entry.id === asset.lane) ?? null, asset.kind);
  return modelControls(spec, asset.model).voices?.find((voice) => voice.id === id)?.label || id;
}
