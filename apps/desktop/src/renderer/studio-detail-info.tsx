import {
  Clapperboard,
  Copy,
  Download,
  ExternalLink,
  FolderOpen,
  ImagePlus,
  Paperclip,
  PencilLine,
  RotateCcw,
  Trash2,
  Zap,
} from 'lucide-react';
import { useEffect, useLayoutEffect, useRef, useState } from 'react';

import { ProgressSpinner } from './ProgressSpinner';
import { isSshConnectionWindow } from './desktop-connection';
import { t, uiFormatLocale } from './i18n';
import type { StudioActionState } from './studio-pane-asset-routes';
import { studioValueLabel } from './studio-pane-support';
import { formatBytes, mediaJobCount, pillLabel, type MediaAsset, type StudioOptions } from './studio-support';
import { timeFormatOptions } from './time-format-preference';

/** A background the request chose; Auto, the model's own choice, is no row. */
function backgroundLabel(background: string): string {
  if (background === 'transparent') return t('Transparent');
  return background === 'opaque' ? t('Opaque') : '';
}

/** The request as it was made, in the catalog's words; unset rows are blank. */
export function assetDetails(
  asset: MediaAsset,
  providerLabel: string,
  modelLabel: string,
  voiceLabel: string
): Array<[string, string]> {
  const options = asset.options || {};
  const worded = (id: keyof StudioOptions) =>
    options[id] ? studioValueLabel(id, String(options[id]), asset.kind) : '';
  const duration = asset.durationSeconds || (asset.kind === 'video' ? Number(options.duration) || 0 : 0);
  return [
    [t('Provider'), providerLabel],
    [t('Model'), modelLabel],
    [t('Video task'), worded('videoOperation')],
    [t('Aspect'), options.aspectRatio ? pillLabel(options.aspectRatio) : ''],
    [t('Resolution'), options.resolution ? pillLabel(options.resolution) : ''],
    [t('Size'), options.size ? pillLabel(options.size) : ''],
    [t('Quality'), options.quality ? pillLabel(options.quality) : ''],
    [t('Image background'), backgroundLabel(String(options.background || ''))],
    [t('Thinking level'), options.thinking && options.thinking !== 'auto' ? pillLabel(options.thinking) : ''],
    [t('Format'), worded('format')],
    [t('Frames'), options.frames ? String(options.frames) : ''],
    [t('Google Search'), worded('search')],
    [t('Voice'), voiceLabel],
    [t('Duration'), duration ? `${duration}s` : ''],
    [t('Audio'), options.audio ? (options.audio === 'off' ? t('Off') : t('On')) : ''],
    [t('Credits used'), asset.credits ? asset.credits.toLocaleString() : ''],
    [t('File size'), formatBytes(asset.bytes)],
    [
      t('Created'),
      new Date(asset.createdAt).toLocaleString(uiFormatLocale(), {
        dateStyle: 'medium',
        timeStyle: 'short',
        ...timeFormatOptions(),
      }),
    ],
  ];
}

export function StudioDetailPrompt({
  asset,
  copied,
  promptOpen,
  onCopyPrompt,
  onReusePrompt,
  onTogglePrompt,
}: {
  asset: MediaAsset;
  copied: boolean;
  promptOpen: boolean;
  onCopyPrompt: (asset: MediaAsset) => void;
  onReusePrompt: (asset: MediaAsset) => void;
  onTogglePrompt: () => void;
}) {
  const [promptClamped, setPromptClamped] = useState(false);
  const promptNode = useRef<HTMLParagraphElement>(null);

  // Show all appears only when the line clamp actually cut the prompt.
  const prompt = asset.prompt;
  useLayoutEffect(() => {
    const node = promptNode.current;
    if (!node || promptOpen || !prompt) {
      if (!prompt) setPromptClamped(false);
      return undefined;
    }
    const measure = () => setPromptClamped(node.scrollHeight > node.clientHeight + 1);
    measure();
    if (typeof ResizeObserver !== 'function') return undefined;
    const observer = new ResizeObserver(measure);
    observer.observe(node);
    return () => observer.disconnect();
  }, [prompt, promptOpen]);

  return (
    <section className="studio-detail-block studio-detail-block--prompt">
      <div className="studio-detail-block-head">
        <span>{t('PROMPT')}</span>
        <span className="studio-detail-block-tools">
          {promptOpen || promptClamped ? (
            <button type="button" aria-expanded={promptOpen} onClick={onTogglePrompt}>
              {promptOpen ? t('Show less') : t('Show all')}
            </button>
          ) : null}
          <button
            type="button"
            aria-label={copied ? t('Copied') : t('Copy')}
            title={copied ? t('Copied') : t('Copy')}
            onClick={() => onCopyPrompt(asset)}
          >
            <Copy size={12} aria-hidden="true" />
            <span className="studio-detail-tool-label">{copied ? t('Copied') : t('Copy')}</span>
          </button>
          <button
            type="button"
            aria-label={t('Reuse prompt')}
            title={t('Reuse prompt')}
            onClick={() => onReusePrompt(asset)}
          >
            <PencilLine size={12} aria-hidden="true" />
            <span className="studio-detail-tool-label">{t('Reuse prompt')}</span>
          </button>
        </span>
      </div>
      {/* biome-ignore lint/a11y/useKeyWithClickEvents: pointer shortcut that expands the prompt; the full text remains readable without it */}
      <p
        ref={promptNode}
        className="studio-detail-prompt"
        data-open={promptOpen ? 'true' : undefined}
        onClick={onTogglePrompt}
      >
        {asset.prompt}
      </p>
    </section>
  );
}

let suggestionPurifier: Promise<(html: string) => string> | null = null;

/** DOMPurify of its own: other surfaces add hooks to the shared instance that would strip these links.
 *  A leading `<style>` stays only with FORCE_BODY. */
function cleanSuggestions(html: string): Promise<string> {
  suggestionPurifier ??= import('dompurify').then(({ default: DOMPurify }) => {
    const purifier = DOMPurify(window);
    return (source: string) => purifier.sanitize(source, { FORCE_BODY: true });
  });
  return suggestionPurifier.then((clean) => clean(html));
}

/** The searches Google ran for a grounded result, in the markup Google renders for them and must be shown
 *  as given: sanitized into a shadow root so its styles stay inside, each chip opening that search in the
 *  browser. */
export function StudioSearchSuggestions({ html }: { html: string }) {
  const host = useRef<HTMLDivElement>(null);
  useEffect(() => {
    let live = true;
    void cleanSuggestions(html).then((clean) => {
      const node = host.current;
      if (!live || !node) return;
      (node.shadowRoot ?? node.attachShadow({ mode: 'open' })).innerHTML = clean;
    });
    return () => {
      live = false;
    };
  }, [html]);
  return (
    // biome-ignore lint/a11y/useKeyWithClickEvents lint/a11y/noStaticElementInteractions: the chips are links in the shadow root (Enter on one clicks it); this only routes their click to the browser
    <div
      ref={host}
      className="studio-detail-suggestions"
      onClick={(event) => {
        const link = event.nativeEvent.composedPath().find((target) => target instanceof HTMLAnchorElement);
        if (!(link instanceof HTMLAnchorElement)) return;
        event.preventDefault();
        if (link.protocol === 'https:') void window.mixdogDesktop?.openExternal?.(link.href).catch(() => undefined);
      }}
    />
  );
}

/** Regenerate first, its credits beside it when the work spent any, then the work's own actions: as a
 *  reference, into a video, download, its folder, delete. */
export function StudioDetailActions({
  asset,
  referenceAction,
  makeVideo,
  remote,
  onMakeVideo,
  onOpenAsset,
  onOpenFolder,
  onRegenerate,
  onRemove,
  onSave,
  onUseAsReference,
}: {
  asset: MediaAsset;
  referenceAction: StudioActionState;
  /** Whether a lane makes videos from this image or follows this sound, and why when not. */
  makeVideo: StudioActionState;
  remote: boolean;
  onMakeVideo: (asset: MediaAsset) => void;
  onOpenAsset: (asset: MediaAsset) => void;
  onOpenFolder: (asset: MediaAsset) => void;
  onRegenerate: (asset: MediaAsset) => void;
  onRemove: (asset: MediaAsset) => void;
  onSave: (asset: MediaAsset) => void;
  onUseAsReference: (asset: MediaAsset) => void;
}) {
  const runCredits = asset.credits ? Math.round(asset.credits * mediaJobCount(asset)) : 0;
  return (
    <div className="studio-detail-actions">
      <button
        type="button"
        className="studio-detail-primary"
        disabled={!asset.prompt.trim()}
        onClick={() => onRegenerate(asset)}
      >
        <RotateCcw size={14} aria-hidden="true" />
        <span>{t('Regenerate')}</span>
        {runCredits ? (
          <span className="studio-detail-credits">
            <Zap size={12} aria-hidden="true" />
            {runCredits.toLocaleString()}
          </span>
        ) : null}
      </button>
      <button
        type="button"
        disabled={!referenceAction.enabled || Boolean(referenceAction.busy)}
        aria-busy={referenceAction.busy || undefined}
        data-tooltip={!referenceAction.enabled && referenceAction.reason ? referenceAction.reason : undefined}
        onClick={() => onUseAsReference(asset)}
      >
        {referenceAction.busy ? (
          <ProgressSpinner size={16} className="studio-spinner" aria-hidden="true" />
        ) : asset.kind === 'image' ? (
          <ImagePlus size={16} aria-hidden="true" />
        ) : (
          <Paperclip size={16} aria-hidden="true" />
        )}
        <span>{t('As reference')}</span>
      </button>
      {asset.kind !== 'video' ? (
        <button
          type="button"
          disabled={!makeVideo.enabled || Boolean(makeVideo.busy)}
          aria-busy={makeVideo.busy || undefined}
          data-tooltip={!makeVideo.enabled && makeVideo.reason ? makeVideo.reason : undefined}
          onClick={() => onMakeVideo(asset)}
        >
          {makeVideo.busy ? (
            <ProgressSpinner size={16} className="studio-spinner" aria-hidden="true" />
          ) : (
            <Clapperboard size={16} aria-hidden="true" />
          )}
          <span>{t('To video')}</span>
        </button>
      ) : null}
      {/* The file's own actions name themselves on the button too: a short compact bar shows their glyphs alone. */}
      <button
        type="button"
        className="studio-detail-download"
        aria-label={remote ? t('Save') : t('Download')}
        data-tooltip={remote ? undefined : t('Download')}
        onClick={() => onSave(asset)}
      >
        <Download size={16} aria-hidden="true" />
        <span>{remote ? t('Save') : t('Download')}</span>
      </button>
      {remote ? null : (
        <button
          type="button"
          className="studio-detail-open-app"
          aria-label={t('Open in default app')}
          data-tooltip={t('Open in default app')}
          onClick={() => onOpenAsset(asset)}
        >
          <ExternalLink size={16} aria-hidden="true" />
          <span>{t('Open')}</span>
        </button>
      )}
      {remote ? null : (
        <button
          type="button"
          className="studio-detail-folder"
          aria-label={isSshConnectionWindow() ? t('Reveal in Files') : t('Folder')}
          data-tooltip={isSshConnectionWindow() ? t('Reveal in Files') : t('Open folder')}
          onClick={() => onOpenFolder(asset)}
        >
          <FolderOpen size={16} aria-hidden="true" />
          <span>{isSshConnectionWindow() ? t('Reveal in Files') : t('Folder')}</span>
        </button>
      )}
      <button
        type="button"
        className="studio-detail-danger"
        aria-label={t('Delete')}
        data-tooltip={remote ? undefined : t('Delete')}
        onClick={() => onRemove(asset)}
      >
        <Trash2 size={16} aria-hidden="true" />
        <span>{t('Delete')}</span>
      </button>
    </div>
  );
}
