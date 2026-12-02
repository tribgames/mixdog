import type { MediaJob, MediaKind, StudioClip, StudioEdit } from './studio-support';

export interface StudioReference {
  base64: string;
  mime: string;
  url: string;
  /** The gallery work the picture was read from. */
  assetId?: string;
}

export function studioReferenceChip(reference: Omit<StudioReference, 'url'>): StudioReference {
  return { ...reference, url: `data:${reference.mime};base64,${reference.base64}` };
}

export interface QueuedMediaRequest {
  lane: string;
  kind: MediaKind;
  model: string;
  prompt: string;
  options: Record<string, unknown>;
  references: StudioReference[];
  /** The video and audio clips the run follows or reworks. */
  clips?: StudioClip[];
  /** The board the result joins ('' = none); unset takes the open board. */
  boardId?: string;
  /** The run edits a studio picture instead of making a new one. */
  edit?: StudioEdit;
}

export type StudioMediaJob = MediaJob & {
  prompt?: string;
  boardId?: string;
  request?: QueuedMediaRequest;
};
