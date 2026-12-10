import { Columns2, Copy, FileText as FileIcon, FolderOpen, ListTree, PanelTop, Pin, Save, X } from 'lucide-react';
import { useCallback, useEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';
import { t } from './i18n';
import { sideFileKey, type PaneSideDockFile } from './side-file-tabs';
import { editorViewModeLabel, type EditorViewControls } from './editor-view-switch';
import { DockHeaderRow, type DockAction, type DockExternalOpen } from './pane-dock-chrome';
import { useMobileBack } from './mobile-back';
import { PhoneSheetHead, usePhoneSheet } from './phone-sheet';
import { useZoomBarVisible, zoomBarAction } from './zoom-bar-pref';
import { markTabStripFades, scrollTabStripByWheel, useTabStripFades } from './tab-strip-fades';
import './tab-strip.css';

/** What the side-dock file editor reports upward so the dock can draw the
 *  actions in its own strip instead of the editor's breadcrumb row. */
export interface SideFileChrome extends EditorViewControls {
  /** False for previews, binaries and read-only files: no Save / Problems. */
  editable: boolean;
  /** An image/SVG/PDF/Office preview with a zoom bar: ⋯ carries its toggle. */
  zoomable?: boolean;
  dirty: boolean;
  saving: boolean;
  /** Rendered CSV/TSV table: body rows × columns, shown on the footer's right. */
  tableSize?: { rows: number; columns: number };
  save(): void;
  /** Host-only (undefined on a remote surface, which offers `copyPath`). */
  reveal?(): void;
  copyPath?(): void;
  /** Previews and binaries: hand the file to the OS default app. */
  openDefault?(): void;
  /** Remote surfaces: download the host file to this device (and share it). */
  download?(): void;
  /** Editor readout for the footer row: problem counts (toggling the
   *  Problems split), cursor and language, plus the document formatter
   *  (a ⋯ action) when the language server offers one. */
  problems?: { errors: number; warnings: number; onToggle(): void };
  /** `short` is the compact "12:1"; `label` the full tooltip. */
  cursor?: { label: string; short: string; onGoto(): void };
  language?: string;
  format?(): void;
}

/** The ONE strip every side-dock surface shows under the dock header: the
 *  shared browser/terminal tab toolbar with the surface's subject as its
 *  single active chip, optional leading control, and actions at the right. */
export function SideChipStrip({
  label,
  name,
  title,
  icon: Glyph = FileIcon,
  leading,
  children,
}: {
  label: string;
  name: string;
  title: string;
  icon?: typeof FileIcon;
  leading?: ReactNode;
  children?: ReactNode;
}) {
  return (
    <div className="browser-tab-toolbar" data-side-dock-strip="">
      {leading}
      <div className="browser-tab-list" role="tablist" aria-label={label}>
        <div className="browser-tab is-active">
          <button type="button" role="tab" aria-selected="true" className="browser-tab-select" title={title}>
            <Glyph size={14} aria-hidden="true" />
            <span>{name}</span>
          </button>
        </div>
      </div>
      <span className="browser-tab-trailing side-file-strip-actions">{children}</span>
    </div>
  );
}

/** The file header's open-outside button: the OS default app on the host, a
 *  download (and share) on a paired device; dimmed until the editor reports. */
export function sideFileExternal(chrome: SideFileChrome | null): DockExternalOpen {
  if (chrome?.download) return { label: t('Download / Share'), onOpen: chrome.download };
  return { label: t('Open in default app'), onOpen: chrome?.openDefault };
}

/** File dock ⋯ actions, in the approved order: the view switch (Preview /
 *  Rich / Source) and the outline, Save, the file's places (reveal, copy
 *  path, main tab, keep open), then formatting and the zoom bar. Status
 *  (problems, cursor, language) lives in the footer row, not here. */
export function sideFileActions(
  chrome: SideFileChrome | null,
  /** Absent with a single tab: the pane has no main tab for the file. */
  onOpenInMain: (() => void) | undefined,
  onKeepOpen?: () => void
): DockAction[] {
  const actions: DockAction[] = [];
  const toggle = chrome?.viewToggle;
  if (toggle) {
    for (const mode of toggle.modes) {
      actions.push({
        id: `view-${mode}`,
        label: editorViewModeLabel(toggle, mode),
        checked: toggle.value === mode,
        onSelect: () => toggle.onChange(mode),
      });
    }
  }
  if (chrome?.toc) {
    actions.push({
      id: 'toc',
      label: t('Table of contents'),
      icon: ListTree,
      checked: chrome.toc.open,
      checkbox: true,
      separatorBefore: actions.length > 0,
      onSelect: chrome.toc.onToggle,
    });
  }
  if (chrome?.sideBySide) {
    actions.push({
      id: 'preview-side',
      label: t('Open Preview to the Side'),
      icon: Columns2,
      separatorBefore: actions.length > 0 && !chrome.toc,
      onSelect: chrome.sideBySide.onOpen,
    });
  }
  if (chrome?.editable) {
    actions.push({
      id: 'save',
      label: t('Save'),
      icon: Save,
      detail: 'Ctrl+S',
      separatorBefore: actions.length > 0,
      onSelect: chrome.save,
      disabled: !chrome.dirty || chrome.saving,
    });
  }
  const places = actions.length;
  if (chrome?.reveal) {
    actions.push({ id: 'reveal', label: t('Reveal in Explorer'), icon: FolderOpen, onSelect: chrome.reveal });
  }
  if (chrome?.copyPath) {
    actions.push({ id: 'copy-path', label: t('Copy path'), icon: Copy, onSelect: chrome.copyPath });
  }
  if (onOpenInMain) {
    actions.push({ id: 'open-main', label: t('Open in main tab'), icon: PanelTop, onSelect: onOpenInMain });
  }
  if (onKeepOpen) actions.push({ id: 'keep-open', label: t('Keep Open'), icon: Pin, onSelect: onKeepOpen });
  if (places > 0 && actions.length > places) actions[places] = { ...actions[places], separatorBefore: true };
  if (chrome?.format) {
    actions.push({
      id: 'format',
      label: t('Format Document'),
      separatorBefore: actions.length > 0,
      onSelect: chrome.format,
    });
  }
  if (chrome?.zoomable) actions.push(zoomBarAction(actions.length > 0 && !chrome.format));
  return actions;
}

/** Right-click menu of one file tab, portalled at the pointer. */
function SideFileTabMenu({
  x,
  y,
  preview,
  onKeepOpen,
  onCloseTab,
  onDismiss,
}: {
  x: number;
  y: number;
  preview: boolean;
  onKeepOpen(): void;
  onCloseTab(): void;
  onDismiss(): void;
}) {
  const menu = useRef<HTMLDivElement | null>(null);
  useMobileBack(true, onDismiss);
  const sheet = usePhoneSheet(true, onDismiss);
  useEffect(() => {
    menu.current?.querySelector<HTMLButtonElement>('button')?.focus();
    const dismiss = (event: PointerEvent) => {
      if (event.target instanceof Node && menu.current?.contains(event.target)) return;
      onDismiss();
    };
    const keydown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') onDismiss();
    };
    document.addEventListener('pointerdown', dismiss, true);
    document.addEventListener('keydown', keydown);
    return () => {
      document.removeEventListener('pointerdown', dismiss, true);
      document.removeEventListener('keydown', keydown);
    };
  }, [onDismiss]);
  const choose = (run: () => void) => () => {
    onDismiss();
    run();
  };
  return createPortal(
    <div
      ref={menu}
      className="dock-header-menu"
      role="menu"
      aria-label={t('File tab')}
      data-phone-sheet={sheet ? '' : undefined}
      style={sheet ? undefined : { left: x, top: y }}
    >
      {sheet && <PhoneSheetHead title={t('File tab')} />}
      {preview && (
        <button type="button" role="menuitem" onClick={choose(onKeepOpen)}>
          <span className="dock-header-menu-glyph" />
          <span>{t('Keep Open')}</span>
        </button>
      )}
      <button type="button" role="menuitem" onClick={choose(onCloseTab)}>
        <span className="dock-header-menu-glyph" />
        <span>{t('Close tab')}</span>
      </button>
    </div>,
    document.body
  );
}

/** The side-dock file header: ONE row — the file tabs (monochrome icon + name,
 *  path tooltip, a dot while unsaved; the preview tab in italics) on the left,
 *  external open, expand, ⋯ and the pane close at the right. */
export function SideFileStrip({
  files,
  activeKey,
  chrome,
  isDirty,
  onSelect,
  onCloseTab,
  onKeep,
  onOpenInMain,
  onClose,
}: {
  files: readonly PaneSideDockFile[];
  activeKey: string | null;
  chrome: SideFileChrome | null;
  /** The tab's file holds unsaved edits. */
  isDirty?(fileKey: string): boolean;
  onSelect(fileKey: string): void;
  onCloseTab(fileKey: string): void;
  onKeep(fileKey: string): void;
  onOpenInMain?(): void;
  onClose(): void;
}) {
  const [menu, setMenu] = useState<{ key: string; x: number; y: number } | null>(null);
  const dismissMenu = useCallback(() => setMenu(null), []);
  useZoomBarVisible();
  const activePreview = files.find((file) => file.preview && sideFileKey(file) === activeKey);
  const menuFile = menu ? files.find((file) => sideFileKey(file) === menu.key) : undefined;
  const strip = useRef<HTMLDivElement | null>(null);
  useTabStripFades(strip, `${activeKey}|${files.map(sideFileKey).join('|')}`);
  return (
    <>
      <DockHeaderRow
        className="side-file-header"
        left={
          <div
            ref={strip}
            className="browser-tab-list"
            role="tablist"
            aria-label={t('Files')}
            onScroll={(event) => markTabStripFades(event.currentTarget)}
            onWheel={scrollTabStripByWheel}
          >
            {files.map((file) => {
              const key = sideFileKey(file);
              const active = key === activeKey;
              const dirty = isDirty?.(key) === true;
              const name = file.rel.split('/').at(-1) ?? file.rel;
              const tabClass = `browser-tab dock-header-chip${active ? ' is-active' : ''}${file.preview ? ' is-preview' : ''}`;
              return (
                // biome-ignore lint/a11y/noStaticElementInteractions: pointer-only shortcuts (double-click keeps the preview, context menu); the child buttons are the keyboard-accessible controls.
                <div
                  key={key}
                  className={tabClass}
                  data-preview={file.preview ? 'true' : undefined}
                  onDoubleClick={file.preview ? () => onKeep(key) : undefined}
                  onContextMenu={(event) => {
                    event.preventDefault();
                    setMenu({ key, x: event.clientX, y: event.clientY });
                  }}
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={active}
                    className="browser-tab-select"
                    title={file.preview ? `${file.rel}\n${t('Preview tab — the next link replaces it')}` : file.rel}
                    onClick={() => onSelect(key)}
                  >
                    <FileIcon size={15} aria-hidden="true" />
                    <span>{name}</span>
                    {dirty && <i className="browser-tab-dirty" role="img" aria-label={t('Unsaved')} />}
                  </button>
                  <button
                    type="button"
                    className="browser-tab-close"
                    aria-label={`${t('Close tab')}: ${name}`}
                    onClick={() => onCloseTab(key)}
                  >
                    <X size={15} aria-hidden="true" />
                  </button>
                </div>
              );
            })}
          </div>
        }
        external={sideFileExternal(chrome)}
        actions={sideFileActions(
          chrome,
          onOpenInMain,
          activePreview && activeKey ? () => onKeep(activeKey) : undefined
        )}
        onClose={onClose}
      />
      {menu && menuFile && (
        <SideFileTabMenu
          x={menu.x}
          y={menu.y}
          preview={menuFile.preview === true}
          onKeepOpen={() => onKeep(menu.key)}
          onCloseTab={() => onCloseTab(menu.key)}
          onDismiss={dismissMenu}
        />
      )}
    </>
  );
}
