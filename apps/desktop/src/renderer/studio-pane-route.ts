import { type Dispatch, type SetStateAction, useEffect } from 'react';
import { studioVideoWay, studioWayReworks } from './studio-request-options';
import {
  type laneSpec,
  type MediaKind,
  type MediaLane,
  modelControls,
  type StudioOptions,
} from './studio-support';

type LaneSpec = ReturnType<typeof laneSpec>;

// Snaps composer options onto the settled model's contract without touching the
// runtime default (only a completed user-started Studio generation moves defaults.json).
export function useStudioRouteSync({
  activeModel,
  kind,
  lane,
  laneId,
  lanePending = false,
  model,
  setOptions,
  spec,
}: {
  activeModel: string;
  kind: MediaKind;
  lane: MediaLane | null;
  laneId: string;
  lanePending?: boolean;
  model: string;
  setOptions: Dispatch<SetStateAction<StudioOptions>>;
  spec: LaneSpec;
}) {
  const showsRemembered = (!laneId && !model) || (lane?.id === laneId && (!model || model === activeModel));

  // Snap options onto the chosen model's contract so its chips show values it takes (a 12s clip carried onto
  // Veo shows 4s). A stand-in shown while the remembered route loads, or after its catalog failed, is not the
  // user's pick and leaves their values alone; requestOptions sends only what the shown model lists.
  useEffect(() => {
    if (lanePending || !showsRemembered) return;
    const next = modelControls(spec, activeModel);
    setOptions((current) => {
      const patch: Partial<StudioOptions> = {};
      const snap = (
        key: 'resolution' | 'aspectRatio' | 'quality' | 'size' | 'background' | 'thinking' | 'audio' | 'referenceMode',
        listed: readonly string[] | undefined
      ) => {
        if (listed?.length && !listed.includes(current[key])) patch[key] = listed[0];
      };
      snap('resolution', next.resolution);
      snap('aspectRatio', next.aspectRatio);
      // Gateway models publish their own quality tiers, often without "auto".
      snap('quality', next.quality);
      snap('size', next.size);
      snap('background', next.background);
      snap('thinking', next.thinking);
      snap('audio', next.audio);
      snap('referenceMode', next.referenceModes);
      // Speech that reads only in a listed voice starts in its first voice.
      const voices = next.voices ?? [];
      if (next.voiceRequired && voices.length && !voices.some((voice) => voice.id === current.voice)) {
        patch.voice = voices[0].id;
      }
      // Snap stored duration only to model-wide limits: conditional limits (resolution, frames, references) and
      // rework ways narrow what is shown and sent without overwriting the user's remembered length.
      if (kind !== 'image' && !studioWayReworks(next, studioVideoWay(next, kind, current))) {
        let duration: number | null = null;
        if (next.durations?.length) {
          duration = next.durations.includes(current.duration) ? current.duration : next.durations[0];
        } else if (next.durationRange) {
          const [min, max] = next.durationRange;
          duration = Math.min(max, Math.max(min, current.duration));
        }
        if (duration !== null && duration !== current.duration) {
          patch.duration = duration;
        }
      }
      return Object.keys(patch).length ? { ...current, ...patch } : current;
    });
  }, [activeModel, kind, lanePending, setOptions, showsRemembered, spec]);
}
