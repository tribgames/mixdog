import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from 'react';
import { displayErrorMessage } from '../shared/coded-error';
import { mediaErrorCode } from '../shared/media-error-codes';
import { useAgentRoutes } from './agent-routes';
import { composerSubmitErrorText } from './composer-submit-error';
import type { ComposerAttachment } from './composer-support';
import type { RecordValue } from './desktop-types';
import { t } from './i18n';
import { cachedModelRow, subscribeCachedModelCatalog } from './model-catalog-cache';
import { modelDisplayName } from './provider-display';
import type { useComposerNotice } from './use-composer-notice';

type AttachedFile = Pick<ComposerAttachment, 'kind' | 'mimeType' | 'name'>;

const isMedia = ({ kind }: AttachedFile) => kind === 'media';
const isAudio = ({ mimeType }: AttachedFile) => mimeType.startsWith('audio/');

/** The audio and video among `attachments` that the route's model is known not to take. */
function filesNotTaken(attachments: readonly AttachedFile[], provider: string, model: string): AttachedFile[] {
  if (!provider || !model || !attachments.some(isMedia)) return [];
  const row = cachedModelRow(provider, model);
  return attachments.filter(
    (file) => isMedia(file) && (isAudio(file) ? row?.supportsAudioInput : row?.supportsVideoInput) === false
  );
}

/** The files among `sent` that the core's refusal is about. */
function refusedFiles(error: unknown, words: string, sent: readonly ComposerAttachment[]): ComposerAttachment[] {
  const code = mediaErrorCode(error) ?? '';
  if (code === 'media-file-access') {
    const named = `, ${words.split(': not sent.')[0]}, `;
    return sent.filter(({ name }) => named.includes(`, ${name}, `));
  }
  if (code.startsWith('media-pdf-')) return sent.filter(({ kind }) => kind === 'pdf');
  // The core names the stored copy that is gone, not the file.
  if (code === 'media-file-missing') return [...sent];
  return sent.filter(isMedia);
}

const namesOf = (files: readonly AttachedFile[]) => files.map(({ name }) => name).join(', ');

/** Why the route's model is known not to take the attached audio or video, naming both, or '' while it takes them or its
 *  listing does not say (the core decides then). */
export function mediaModelRefusal(attachments: readonly AttachedFile[], provider: string, model: string): string {
  const refused = filesNotTaken(attachments, provider, model);
  if (!refused.length) return '';
  const values = {
    model: modelDisplayName(model, provider, cachedModelRow(provider, model)?.display),
    names: namesOf(refused),
  };
  if (refused.every(isAudio)) {
    return t("{{model}} can't take audio. Choose another model or remove {{names}}.", values);
  }
  if (!refused.some(isAudio)) {
    return t("{{model}} can't take video. Choose another model or remove {{names}}.", values);
  }
  return t("{{model}} can't take audio or video. Choose another model or remove {{names}}.", values);
}

/** Why no member of a room who gets the message can take its audio or video, or '' while one may: a member is sent every
 *  file of the message or none, and the core tells which members were not. */
export function roomMediaRefusal(attachments: readonly AttachedFile[], routes: readonly RecordValue[]): string {
  const refused = routes.map((route) =>
    filesNotTaken(attachments, String(route.provider || ''), String(route.model || ''))
  );
  if (!refused.length || refused.some((files) => !files.length)) return '';
  const byAll = refused[0].filter((file) => refused.every((files) => files.includes(file)));
  return t('No member who gets this message can take {{names}}. Remove it, or call another member.', {
    names: namesOf(byAll.length ? byAll : attachments.filter(isMedia)),
  });
}

/** `mediaModelRefusal`, followed as the model catalog is read again. */
export function useMediaModelRefusal(...args: Parameters<typeof mediaModelRefusal>): string {
  return useSyncExternalStore(subscribeCachedModelCatalog, () => mediaModelRefusal(...args));
}

/** The composer's audio and video held back, by the listing of the models they go to (a room's `recipients`, else the
 *  route's) or by the core's refusal of these files for that same model. Another model, or a refused file taken out, ends
 *  the refusal and takes its error back. A refusal that rests on the session's rights or the stored copy, which change
 *  without the composer knowing, shows its error alike but holds nothing back: the core is asked again. */
export function useComposerMediaRefusal({
  attachments,
  provider,
  model,
  recipients,
  showNotice,
  clearNotice,
}: {
  attachments: readonly ComposerAttachment[];
  provider: string;
  model: string;
  /** The agent ids a room's message goes to; null outside a room. */
  recipients: readonly string[] | null;
} & ReturnType<typeof useComposerNotice>) {
  const routes = useAgentRoutes(
    window.mixdogDesktop,
    recipients ?? [],
    recipients !== null && attachments.some(isMedia)
  );
  const listed = useSyncExternalStore(subscribeCachedModelCatalog, () =>
    recipients ? roomMediaRefusal(attachments, routes) : mediaModelRefusal(attachments, provider, model)
  );
  const target = recipients ? recipients.join() : `${provider}/${model}`;
  const [refused, setRefused] = useState<{ reason: string; target: string; files: string[]; holds: boolean } | null>(
    null
  );
  const stands = useMemo(
    () =>
      refused?.target === target &&
      refused.files.length > 0 &&
      refused.files.every((data) => attachments.some((attachment) => attachment.data === data)),
    [refused, target, attachments]
  );
  const told = listed || (stands && refused ? refused.reason : '');
  const refusal = listed || (refused?.holds ? told : '');
  const notice = useRef<string | undefined>(undefined);
  useEffect(() => {
    if (!told) return undefined;
    return () => {
      if (notice.current) clearNotice(notice.current);
      notice.current = undefined;
      setRefused(null);
    };
  }, [told, clearNotice]);
  /** Says why a send pressed now does not go. */
  const tell = useCallback(() => {
    notice.current = showNotice(refusal, 'error', { headline: true });
  }, [refusal, showNotice]);
  /** Takes the core's refusal of a message that carried `sent`. */
  const refuse = useCallback(
    (error: unknown, sent: readonly ComposerAttachment[]) => {
      const reason = composerSubmitErrorText(error);
      // The core's own words name the file, and the model with its limit.
      const words = displayErrorMessage(error);
      const files = refusedFiles(error, words, sent).map(({ data }) => data);
      setRefused({ reason, target, files, holds: !/^media-(?:file|pdf)-/.test(mediaErrorCode(error) ?? '') });
      notice.current = showNotice(reason, 'error', { headline: true, ...(words === reason ? {} : { details: words }) });
    },
    [target, showNotice]
  );
  return { refusal, tell, refuse };
}
