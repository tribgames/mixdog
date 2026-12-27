import type { Dispatch, SetStateAction } from 'react';
import { t } from './i18n';
import { isSshConnectionWindow } from './desktop-connection';
import { showDesktopToast } from './desktop-toasts';
import { fileDownloadFailureNotice, saveBlobOnDevice } from './file-download-transfer';
import { downloadAndOpenServerFile, revealFileFromWindow } from './server-transfers';
import { base64Bytes, type MediaBytes, mediaFile } from './studio-pane-support';
import { callCapability, mediaUrl, type MediaAsset, type MediaAssetRead, type StudioApi } from './studio-support';
import { rawNotice, type ScreenNotice, WordedError } from './ErrorNotice';

type AssetUrl = (id: string, variant: 'original' | 'display') => string;
type MediaOpenApi = StudioApi | undefined;

/** A server window's asset lives on the server: its original's server path,
 *  resolved to a Project entry or a one-file grant like any server path. */
async function serverMediaEntry(api: MediaOpenApi, assetId: string) {
  const file = (await callCapability(api, 'resolveMediaFile', [assetId, { variant: 'original' }])) as {
    available?: unknown;
    path?: unknown;
  } | null;
  if (file?.available !== true || typeof file.path !== 'string' || !file.path) {
    throw new Error(t("Couldn't read media file."));
  }
  const [entry] = (await window.mixdogDesktop?.resolveLocalPaths?.([file.path])) ?? [];
  if (!entry?.projectPath || !entry.relPath) throw new Error(t("Couldn't read media file."));
  return { path: file.path, project: entry.projectPath, rel: entry.relPath, accessToken: entry.accessToken };
}

/** "Open": this PC's viewer in a local window; a server window downloads the
 *  asset to this PC first (asking before it does). */
export async function openMediaAssetFromWindow(api: MediaOpenApi, assetId: string): Promise<void> {
  if (isSshConnectionWindow()) {
    const { project, rel, accessToken } = await serverMediaEntry(api, assetId);
    await downloadAndOpenServerFile(project, rel, accessToken);
    return;
  }
  if (api?.openMediaAsset) await api.openMediaAsset(assetId);
  else await callCapability(api, 'openMediaAsset', [assetId]);
}

/** "Open folder": this PC's file manager in a local window. A server window
 *  reveals the asset in its own Files tree when a Project holds it, and
 *  otherwise copies its server path. */
export async function openMediaFolderFromWindow(api: MediaOpenApi, assetId: string): Promise<void> {
  if (isSshConnectionWindow()) {
    const { path, project, rel, accessToken } = await serverMediaEntry(api, assetId);
    if (!accessToken) {
      await revealFileFromWindow(project, rel);
      return;
    }
    await navigator.clipboard.writeText(path);
    showDesktopToast(t('Copied server path: {{path}}', { path }), 'success');
    return;
  }
  if (api?.openMediaFolder) await api.openMediaFolder(assetId);
  else await callCapability(api, 'openMediaFolder', [assetId]);
}

type CopySetter = Dispatch<SetStateAction<string>>;
type CopyPromptAction = (asset: MediaAsset) => Promise<void>;
const copyTimers = new WeakMap<CopySetter, number>();
const copyGenerations = new WeakMap<CopySetter, number>();
const copySetters = new WeakMap<CopyPromptAction, CopySetter>();

function clearPendingCopyTimer(setCopiedAssetId: CopySetter): void {
  const pending = copyTimers.get(setCopiedAssetId);
  if (pending !== undefined) {
    window.clearTimeout(pending);
    copyTimers.delete(setCopiedAssetId);
  }
}

function cancelCopyPromptSetter(setCopiedAssetId: CopySetter): void {
  copyGenerations.set(setCopiedAssetId, (copyGenerations.get(setCopiedAssetId) ?? 0) + 1);
  clearPendingCopyTimer(setCopiedAssetId);
}

/** Cancels any pending prompt-copied reset timer owned by `copyPrompt`'s Studio pane. */
export function clearStudioCopyPromptTimer(copyPrompt: CopyPromptAction): void {
  const setter = copySetters.get(copyPrompt);
  if (setter) cancelCopyPromptSetter(setter);
}

// Per-asset actions of the detail viewer and the tile hover: reading original
// bytes, saving/sharing, opening in the OS, copying the prompt, hover preview.
export function createStudioMediaActions({
  api,
  assetUrl,
  setCopiedAssetId,
  setError,
  setHoverId,
}: {
  api: StudioApi | undefined;
  assetUrl: AssetUrl;
  /** The work whose prompt was just copied ('' = none). */
  setCopiedAssetId: CopySetter;
  setError: (notice: ScreenNotice) => void;
  setHoverId: (id: string) => void;
}) {
  /** Original bytes: the byte lane (`mixdog-media://` on desktop, encrypted
   *  HTTP on a paired device) whenever it answers; only images may fall back
   *  to inline RPC because whole clips can exceed the core WebSocket cap.
   *  A playback codec error marks `assetUrl` broken, so fall back to the direct
   *  byte-lane URL here rather than letting unplayable video block saving. */
  const readOriginalMedia = async (asset: MediaAsset): Promise<MediaBytes> => {
    const url = assetUrl(asset.id, 'original') || mediaUrl(api, asset.id, 'original');
    if (url) {
      try {
        const response = await fetch(url);
        if (response.ok) {
          const mime = (response.headers.get('content-type') || '').split(';')[0]?.trim();
          return { bytes: await response.arrayBuffer(), mime: mime || asset.mime };
        }
      } catch {
        // Images fall through to RPC below; clips fail instead of pulling an original over RPC.
      }
    }
    if (asset.kind !== 'image') {
      throw new WordedError(t("Couldn't read media file."));
    }
    const result = (await callCapability(api, 'readMediaAsset', [
      asset.id,
      { variant: 'original' },
    ])) as MediaAssetRead | null;
    if (!result?.base64) throw new WordedError(t("Couldn't read media file."));
    return { bytes: base64Bytes(result.base64), mime: result.mime || asset.mime };
  };

  /** A picture in the size the detail view shows, as a Blob address of its bytes: the byte lane's, which no cache keeps,
   *  else over RPC, whose answer '' says there is none. */
  const readDisplayPicture = async (asset: MediaAsset): Promise<string> => {
    const url = assetUrl(asset.id, 'display');
    const lane = url ? await fetch(url).catch(() => null) : null;
    if (lane?.ok) return URL.createObjectURL(await lane.blob());
    const result = (await callCapability(api, 'readMediaAsset', [
      asset.id,
      { variant: 'display', allowOriginal: false },
    ])) as MediaAssetRead | null;
    if (!result?.base64) return '';
    return URL.createObjectURL(new Blob([base64Bytes(result.base64)], { type: result.mime || asset.mime }));
  };

  // Web app Save: the phone app's native save, else the device share sheet
  // (Photos and Files on a phone) or a download link.
  const saveAsset = async (asset: MediaAsset) => {
    try {
      const file = mediaFile(asset, await readOriginalMedia(asset));
      await saveBlobOnDevice(file, file.name);
    } catch (reason) {
      setError(fileDownloadFailureNotice(reason, t("Couldn't save file.")));
    }
  };

  const openAsset = async (asset: MediaAsset) => {
    try {
      await openMediaAssetFromWindow(api, asset.id);
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };

  const openAssetFolder = async (asset: MediaAsset) => {
    try {
      await openMediaFolderFromWindow(api, asset.id);
    } catch (reason) {
      setError(rawNotice(reason));
    }
  };

  /** Play the hovered clip inline through the byte lane; without one the
   *  still stays in place instead of pulling the full clip over RPC. */
  const hoverPreview = async (asset: MediaAsset) => {
    setHoverId(asset.id);
  };

  const copyPrompt: CopyPromptAction = async (asset) => {
    const generation = (copyGenerations.get(setCopiedAssetId) ?? 0) + 1;
    copyGenerations.set(setCopiedAssetId, generation);
    clearPendingCopyTimer(setCopiedAssetId);
    try {
      if (typeof navigator.clipboard?.writeText !== 'function') {
        throw new Error('Clipboard unavailable');
      }
      await navigator.clipboard.writeText(asset.prompt);
      if (copyGenerations.get(setCopiedAssetId) !== generation) return;
      clearPendingCopyTimer(setCopiedAssetId);
      setCopiedAssetId(asset.id);
      const timer = window.setTimeout(() => {
        if (copyTimers.get(setCopiedAssetId) === timer) copyTimers.delete(setCopiedAssetId);
        setCopiedAssetId((current) => (current === asset.id ? '' : current));
      }, 1_500);
      copyTimers.set(setCopiedAssetId, timer);
    } catch {
      if (copyGenerations.get(setCopiedAssetId) !== generation) return;
      clearPendingCopyTimer(setCopiedAssetId);
      setCopiedAssetId('');
      showDesktopToast(t("Couldn't copy prompt."), 'error');
    }
  };
  copySetters.set(copyPrompt, setCopiedAssetId);

  const dispose = () => cancelCopyPromptSetter(setCopiedAssetId);

  return {
    copyPrompt,
    dispose,
    hoverPreview,
    openAsset,
    openAssetFolder,
    readDisplayPicture,
    readOriginalMedia,
    saveAsset,
  };
}
