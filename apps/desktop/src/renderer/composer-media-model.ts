import { useSyncExternalStore } from 'react';
import type { ComposerAttachment } from './composer-support';
import { t } from './i18n';
import { cachedModelRow, subscribeCachedModelCatalog } from './model-catalog-cache';
import { modelDisplayName } from './provider-display';

/** Why the route's model is known not to take the attached audio or video, naming both, or '' while it takes them or its
 *  listing does not say (the core decides then). */
export function mediaModelRefusal(
  attachments: readonly Pick<ComposerAttachment, 'kind' | 'mimeType' | 'name'>[],
  provider: string,
  model: string
): string {
  const media = attachments.filter((attachment) => attachment.kind === 'media');
  if (!media.length || !provider || !model) return '';
  const row = cachedModelRow(provider, model);
  const isAudio = (attachment: { mimeType: string }) => attachment.mimeType.startsWith('audio/');
  const refused = media.filter(
    (attachment) => (isAudio(attachment) ? row?.supportsAudioInput : row?.supportsVideoInput) === false
  );
  if (!refused.length) return '';
  const values = {
    model: modelDisplayName(model, provider, row?.display),
    names: refused.map(({ name }) => name).join(', '),
  };
  if (refused.every(isAudio)) {
    return t("{{model}} can't take audio. Choose another model or remove {{names}}.", values);
  }
  if (!refused.some(isAudio)) {
    return t("{{model}} can't take video. Choose another model or remove {{names}}.", values);
  }
  return t("{{model}} can't take audio or video. Choose another model or remove {{names}}.", values);
}

/** `mediaModelRefusal`, followed as the model catalog is read again. */
export function useMediaModelRefusal(...args: Parameters<typeof mediaModelRefusal>): string {
  return useSyncExternalStore(subscribeCachedModelCatalog, () => mediaModelRefusal(...args));
}
