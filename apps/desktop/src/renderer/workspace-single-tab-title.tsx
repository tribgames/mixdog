import { type ReactNode, useEffect, useRef, useState } from 'react';
import { ChevronDown } from 'lucide-react';
import type { DesktopSessionSummary } from '../shared/contract';
import type { WorkspaceTab } from './nav-types';
import { t } from './i18n';
import { isAgentChatSession } from './agent-chat-mode';
import { ScmContextMenu, type ScmContextMenuItem, type ScmContextMenuState } from './ScmContextMenu';
import { afterMenu, copyMenuItem } from './session-sidebar-menus';
import type { TabRename } from './workspace-tab-strip-state';
import { tabGlyph } from './workspace-tab-glyphs';

type FavoriteSession = ((sessionId: string, favorite: boolean) => Promise<void>) | undefined;

/** The tab a pane's title names: the new task the + was just tapped for (named before its navigation commits),
 *  else the active tab. */
export function titledTab(tabs: WorkspaceTab[], activeKey: string, pendingNewTask: boolean): WorkspaceTab | undefined {
  if (pendingNewTask) return { key: '', title: t('New task'), selection: { kind: 'new' } };
  return tabs.find((tab) => tab.key === activeKey) ?? tabs[0];
}

/** The single-tab title's actions on a session, each the app's own: rename in
 *  place, favorite, and copies of the working directory and session id. */
function singleTitleMenuItems(
  tab: WorkspaceTab,
  sessionId: string,
  session: DesktopSessionSummary | undefined,
  rename: TabRename | null,
  onFavoriteSession: FavoriteSession,
  /** The tab as it is now: the catalog may retitle it while the menu is open. */
  liveTab: () => WorkspaceTab | undefined
): ScmContextMenuItem[] {
  const items: ScmContextMenuItem[] = [];
  if (rename) {
    items.push({
      id: 'rename',
      label: t('Rename'),
      onSelect: afterMenu(() => {
        const current = liveTab();
        if (current?.key === tab.key) rename.start(current);
      }),
    });
  }
  if (session && onFavoriteSession && session.archived !== true) {
    items.push({
      id: 'favorite',
      label: session.favorite ? t('Remove from favorites') : t('Add to favorites'),
      onSelect: () => void onFavoriteSession(sessionId, !session.favorite).catch(() => {}),
    });
  }
  if (session?.cwd) items.push(copyMenuItem('copy-working-directory', t('Copy working directory'), session.cwd));
  items.push(copyMenuItem('copy-session-id', t('Copy session ID'), sessionId));
  return items;
}

/** The compact title's in-place name field (the single-tab header and the
 *  phone's pill): Enter saves, Escape keeps the old name, leaving it saves.
 *  `onKeyboardEnd` runs when Enter or Escape closes it. */
export function CompactTitleField({
  tab,
  rename,
  glyph,
  glyphKind,
  onKeyboardEnd,
}: {
  tab: WorkspaceTab;
  rename: TabRename;
  glyph: ReactNode;
  glyphKind?: string;
  onKeyboardEnd?(): void;
}) {
  return (
    <div className="workspace-tab-compact-current editing" data-glyph={glyphKind}>
      {glyph}
      <input
        // biome-ignore lint/a11y/noAutofocus: the field opens from an explicit Rename or title tap and must take the caret.
        autoFocus
        className="workspace-tab-compact-title-input"
        value={rename.draft ?? ''}
        maxLength={100}
        aria-label={t('Rename {{name}}', { name: tab.title })}
        onFocus={(event) => event.currentTarget.select()}
        onInput={(event) => rename.change(event.currentTarget.value)}
        onKeyDown={(event) => {
          event.stopPropagation();
          if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
            event.preventDefault();
            onKeyboardEnd?.();
            rename.commit(tab);
          } else if (event.key === 'Escape') {
            event.preventDefault();
            onKeyboardEnd?.();
            rename.cancel();
          }
        }}
        onBlur={() => rename.commit(tab)}
      />
    </div>
  );
}

/** Desktop single-tab header: a session's title is a button (its glyph, its
 *  name and a ⌄) that opens the session's actions; Rename turns
 *  the name into a field in place. A New task draft's title is a button that
 *  names the draft in place. A bot chat's title opens its profile; any
 *  other tab's title is plain text. */
export function SingleTabTitle({
  tabs,
  activeKey,
  pendingNewTask,
  sessions,
  tabRename,
  onFavoriteSession,
  onSelectTab,
}: {
  tabs: WorkspaceTab[];
  activeKey: string;
  pendingNewTask: boolean;
  sessions: readonly DesktopSessionSummary[] | undefined;
  tabRename(tab: WorkspaceTab): TabRename | null;
  onFavoriteSession: FavoriteSession;
  onSelectTab(tab: WorkspaceTab): void;
}) {
  const button = useRef<HTMLButtonElement>(null);
  const refocus = useRef(false);
  const [menu, setMenu] = useState<ScmContextMenuState | null>(null);
  const activeTab = titledTab(tabs, activeKey, pendingNewTask);
  const liveTab = useRef(activeTab);
  liveTab.current = activeTab;
  const tabKey = activeTab?.key;
  // biome-ignore lint/correctness/useExhaustiveDependencies: a menu belongs to the tab it opened on
  useEffect(() => setMenu(null), [tabKey]);
  // The glyph stays as it is while the session works: the title shows no busy state.
  const glyph = activeTab && tabGlyph(activeTab);
  const botChat =
    !pendingNewTask && activeTab?.selection.kind === 'session' && isAgentChatSession(activeTab.selection.id);
  const sessionId =
    !pendingNewTask && !botChat && activeTab?.selection.kind === 'session' ? activeTab.selection.id : '';
  const draft = !pendingNewTask && activeTab?.selection.kind === 'new';
  const rename = (sessionId || draft) && activeTab ? tabRename(activeTab) : null;
  const editing = rename?.draft != null;
  useEffect(() => {
    // A rename ended from the keyboard hands focus back to the title.
    if (editing || !refocus.current) return;
    refocus.current = false;
    button.current?.focus({ preventScroll: true });
  }, [editing]);
  const glyphKind = botChat ? 'face' : undefined;
  if (rename && activeTab && editing) {
    return (
      <CompactTitleField
        tab={activeTab}
        rename={rename}
        glyph={glyph}
        glyphKind={glyphKind}
        onKeyboardEnd={() => {
          refocus.current = true;
        }}
      />
    );
  }
  const content = (
    <>
      {glyph}
      <span>{activeTab?.title ?? ''}</span>
    </>
  );
  if (draft && rename && activeTab) {
    return (
      <button
        ref={button}
        type="button"
        className="workspace-tab-compact-current"
        data-tooltip={activeTab.title}
        aria-label={t('Rename {{name}}', { name: activeTab.title })}
        onClick={() => rename.start(activeTab)}
      >
        {content}
      </button>
    );
  }
  if (!activeTab || (!sessionId && !botChat)) {
    return (
      <div className="workspace-tab-compact-current" data-tooltip={activeTab?.title}>
        {content}
      </div>
    );
  }
  if (botChat) {
    return (
      <button
        type="button"
        className="workspace-tab-compact-current"
        data-glyph={glyphKind}
        data-tooltip={activeTab.title}
        onClick={() => {
          if (activeTab.key === activeKey) onSelectTab(activeTab);
        }}
      >
        {content}
      </button>
    );
  }
  const session = sessions?.find((row) => row.id === sessionId);
  return (
    <>
      <button
        ref={button}
        type="button"
        className="workspace-tab-compact-current"
        data-tooltip={activeTab.title}
        aria-haspopup="menu"
        aria-expanded={Boolean(menu)}
        onClick={() => {
          if (menu) {
            setMenu(null);
            return;
          }
          const box = button.current?.getBoundingClientRect();
          setMenu({
            label: t('{{title}} tab actions', { title: activeTab.title }),
            x: box?.left ?? 0,
            y: (box?.bottom ?? 0) + 4,
            flipY: box?.top,
            items: singleTitleMenuItems(
              activeTab,
              sessionId,
              session,
              rename,
              onFavoriteSession,
              () => liveTab.current
            ),
          });
        }}
      >
        {content}
        <ChevronDown size={12} className="workspace-tab-compact-chevron" aria-hidden="true" />
      </button>
      <ScmContextMenu state={menu} onClose={() => setMenu(null)} anchorRef={button} />
    </>
  );
}
