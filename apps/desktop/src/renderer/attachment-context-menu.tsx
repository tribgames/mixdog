import { useCallback, useState, type KeyboardEvent, type MouseEvent } from 'react';
import type { DesktopLocalPathEntry } from '../shared/contract';
import {
  attachmentMenuItems,
  attachmentOpenings,
  type AttachmentMenuActions,
  type AttachmentMenuSource,
  type StoredAttachment,
} from './attachment-menu';
import { showErrorToast } from './desktop-toasts';
import { startFileDownload } from './file-download-panel';
import { openConfirmedFile } from './file-launch-confirmation';
import './image-lightbox';
import { openImageLightbox } from './image-lightbox-host';
import { openAppItem } from './link-open-app-menu';
import { useLinkOpenPress } from './link-open-question';
import { isStoredViewShown } from './remote-connection-state';
import { isRemoteHostRenderer } from './remote-ui-projection';
import { t } from './i18n';
import {
  ScmContextMenu,
  elementMenuPoint,
  isContextMenuKey,
  pointerMenuPoint,
  type ScmContextMenuItem,
  type ScmContextMenuState,
} from './ScmContextMenu';
import { copyTextToClipboard } from './text-format';

// The renderer CSP blocks fetch() of data: URLs but allows them as images, so
// the image is decoded through an <img> and re-encoded as PNG for the clipboard.
async function pngBlob(dataUrl: string): Promise<Blob> {
  const image = new Image();
  image.src = dataUrl;
  await image.decode();
  const canvas = document.createElement('canvas');
  canvas.width = image.naturalWidth;
  canvas.height = image.naturalHeight;
  canvas.getContext('2d')?.drawImage(image, 0, 0);
  return new Promise<Blob>((resolve, reject) =>
    canvas.toBlob((png) => (png ? resolve(png) : reject(new Error(t('Copy failed')))), 'image/png')
  );
}

function clipboardTakesImages(): boolean {
  return typeof ClipboardItem !== 'undefined' && typeof navigator.clipboard?.write === 'function';
}

async function copyImageToClipboard(url: string): Promise<void> {
  const blob = await pngBlob(url);
  await navigator.clipboard.write([new ClipboardItem({ 'image/png': blob })]);
}

/** "Copy image" of a stored image whose original this window does not hold: it copies the host's file. */
function storedImageCopyItem(source: AttachmentMenuSource, actions: AttachmentMenuActions): ScmContextMenuItem | null {
  const read = window.mixdogDesktop?.readSessionAttachment;
  if (source.kind !== 'image' || source.dataUrl || !source.stored || !read || !clipboardTakesImages()) return null;
  const { sessionId, id } = source.stored;
  return {
    id: 'copy-image',
    label: t('Copy image'),
    onSelect: () =>
      void read(sessionId, id)
        .then((attachment) => copyImageToClipboard(attachment.dataUrl))
        .catch((error) => actions.reportError?.(error)),
  };
}

/** The menu items of `source`, Copy image of a stored image included. */
function menuItemsOf(
  source: AttachmentMenuSource,
  actions: AttachmentMenuActions,
  pressOpens: boolean
): ScmContextMenuItem[] {
  const items = attachmentMenuItems(source, actions, pressOpens);
  const copy = items.some((item) => item.id === 'copy-image') ? null : storedImageCopyItem(source, actions);
  return copy ? [...items, copy] : items;
}

/** The editor-pane opener chat file links use (`MarkdownOpenFileContext`). */
export type AttachmentOpenFile = (project: string, rel: string, line?: number, accessToken?: string) => void;

/** What opens a chip's file: an editor pane, or the OS app for a chip in a dialog, which covers the panes. */
type AttachmentOpener = AttachmentOpenFile | 'os' | null;

export function desktopAttachmentActions(opener?: AttachmentOpener): AttachmentMenuActions {
  const onOpenFile = opener === 'os' ? null : opener;
  const api = window.mixdogDesktop;
  const remote = isRemoteHostRenderer();
  const openRow = (row: DesktopLocalPathEntry | undefined) => {
    if (!row?.projectPath || !row.relPath || !onOpenFile) throw new Error(t('Action failed'));
    onOpenFile(row.projectPath, row.relPath, undefined, row.accessToken);
  };
  const readStored = async (stored: StoredAttachment, text: boolean) => {
    const attachment = await api?.readSessionAttachment?.(stored.sessionId, stored.id);
    if (!attachment) throw new Error(t('Action failed'));
    // The store keeps the type the file had (`application/x-sh`), under which the core writes no text.
    return text
      ? { ...attachment, dataUrl: attachment.dataUrl.replace(/^data:[^;,]*/, 'data:text/plain') }
      : attachment;
  };
  const launch = async (url: string, name: string, pressed?: boolean) => {
    await openConfirmedFile((confirmedPath) =>
      api!.openAttachmentFile!(url, name, confirmedPath, pressed ? 'link' : undefined)
    );
  };
  return {
    // Main writes the bytes to the session's attachment temp file and answers
    // its path; the side panel previews that file like any file link. A paired
    // device has no such file on the PC (and nothing to stage into).
    openInApp:
      !remote && api?.stageAttachmentFile && onOpenFile
        ? async (url, name) => openRow(await api.stageAttachmentFile!(url, name))
        : undefined,
    openStored: async (stored, name, text) => {
      if (remote) {
        openRow(await api?.openSessionAttachment?.(stored.sessionId, stored.id));
        return;
      }
      const attachment = await readStored(stored, text);
      if (api?.stageAttachmentFile && onOpenFile) {
        openRow(await api.stageAttachmentFile(attachment.dataUrl, attachment.name || name));
        return;
      }
      await openImageLightbox({ src: attachment.dataUrl, name });
    },
    openStoredDefault:
      !remote && api?.readSessionAttachment && api.openAttachmentFile
        ? async (stored, name, text, pressed) => {
            const attachment = await readStored(stored, text);
            await launch(attachment.dataUrl, attachment.name || name, pressed);
          }
        : undefined,
    saveStored: async (stored, name) => {
      if (remote) {
        // The download grant admits only ids this session's transcript names.
        startFileDownload({ kind: 'attachment', sessionId: stored.sessionId, attachmentId: stored.id }, name);
        return;
      }
      const attachment = await api?.readSessionAttachment?.(stored.sessionId, stored.id);
      if (!attachment || !api?.saveFileAs) throw new Error(t('Action failed'));
      await api.saveFileAs(attachment.dataUrl, attachment.name || name);
    },
    openLightbox: (url, name) => openImageLightbox({ src: url, name }),
    // The OS app is the host's: a paired device downloads instead.
    openFile: !remote && api?.openAttachmentFile ? launch : undefined,
    opensOutside: opener === 'os',
    deviceSave: remote,
    saveAs:
      api?.saveFileAs &&
      (async (source, name) => {
        await api.saveFileAs!(source, name);
      }),
    copyImage: clipboardTakesImages() ? copyImageToClipboard : undefined,
    copyText: copyTextToClipboard,
    reportError: (error) => showErrorToast(t('Action failed'), error),
  };
}

/** Context menu and press of attachment chips. Spread `menuProps(source)` on a
 *  chip and render `menuElement` once. The source is resolved again when the
 *  menu opens (stored data may be registered after the chip first paints); a
 *  chip with no available item at that moment leaves the event alone. */
export function useAttachmentContextMenu(
  onOpenFile?: AttachmentOpener,
  /** False for chips whose press is their surface's own (Studio): the menu marks no opening and offers no choice. */
  pressOpens = true
) {
  const [menu, setMenu] = useState<ScmContextMenuState | null>(null);
  const close = useCallback(() => setMenu(null), []);
  const { question, press } = useLinkOpenPress();
  /** `load`: the source holds stand-in bytes, and the bytes are read when an item is picked (the item then acts on what
   *  `load` returns). `opens`: `pressOpens` of this chip. */
  const menuProps = (
    sourceOf: AttachmentMenuSource | (() => AttachmentMenuSource),
    { load, opens = pressOpens }: { load?: () => Promise<AttachmentMenuSource>; opens?: boolean } = {}
  ) => {
    const resolve = () => {
      const source = typeof sourceOf === 'function' ? sourceOf() : sourceOf;
      const actions = desktopAttachmentActions(onOpenFile);
      let items = menuItemsOf(source, actions, opens);
      if (load) {
        items = items.map((item) => ({
          ...item,
          onSelect: () =>
            void load().then(
              (loaded) =>
                menuItemsOf(loaded, actions, opens)
                  .find((entry) => entry.id === item.id)
                  ?.onSelect?.(),
              (error) => actions.reportError?.(error)
            ),
        }));
      }
      if (opens && attachmentOpenings(source, actions).either) items = [...items, openAppItem()];
      return items.length ? { label: source.name, items } : null;
    };
    const open = (point: { x: number; y: number }) => {
      const resolved = resolve();
      if (!resolved) return false;
      setMenu({ ...resolved, ...point });
      return true;
    };
    return {
      tabIndex: resolve() ? 0 : undefined,
      onContextMenu(event: MouseEvent<HTMLElement>) {
        if (open(pointerMenuPoint(event))) event.preventDefault();
      },
      onKeyDown(event: KeyboardEvent<HTMLElement>) {
        if (isContextMenuKey(event) && open(elementMenuPoint(event.currentTarget))) event.preventDefault();
      },
    };
  };
  /** The press of a chip: the returned function opens a source, at once or once its bytes are read. It opens where the
   *  user chose, in the one place that can show it when there is one, and as a download when there is none. */
  const pressed = (event: MouseEvent<HTMLElement>) => {
    const anchor = event.currentTarget;
    const other = event.ctrlKey || event.metaKey;
    return (source: AttachmentMenuSource): void => {
      const actions = desktopAttachmentActions(onOpenFile);
      const { inside, defaultApp, save, either } = attachmentOpenings(source, actions);
      const run = (action: Promise<unknown>) => void action.catch((error) => actions.reportError?.(error));
      // Over a stored view it only says why it cannot open.
      if (either && inside && defaultApp && !isStoredViewShown()) {
        press({ inside: () => run(inside()), defaultApp: () => run(defaultApp(true)) }, anchor, other);
      } else if (inside) run(inside());
      else if (defaultApp) run(defaultApp(true));
      else if (save) run(save());
    };
  };
  /** `pressed` for a chip whose source is at hand; undefined where neither this window nor the store has the file. */
  const pressOf = (sourceOf: () => AttachmentMenuSource) => {
    const { inside, defaultApp, save } = attachmentOpenings(sourceOf(), desktopAttachmentActions(onOpenFile));
    return inside || defaultApp || save ? (event: MouseEvent<HTMLElement>) => pressed(event)(sourceOf()) : undefined;
  };
  return {
    menuProps,
    pressed,
    pressOf,
    menuElement: (
      <>
        {menu && <ScmContextMenu state={menu} onClose={close} />}
        {question}
      </>
    ),
  };
}
