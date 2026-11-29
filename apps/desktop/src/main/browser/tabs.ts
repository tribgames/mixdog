import type { BrowserCommandResult } from './host-types';
import { redactBrowserText, redactBrowserUrl } from './redaction';
import type { BackgroundPage, BrowserTabsHost } from './tabs-contract';
import { createDisplayTabs } from './tabs-display';
import { createTabTargeting } from './tabs-target';

export type { BackgroundPage, BrowserTabsHost } from './tabs-contract';

export function createBrowserTabs(host: BrowserTabsHost) {
  const { visibleGuests, backgroundPages, destroyBackgroundPage, pageId: stablePageId, currentGuest } = host;
  const targeting = createTabTargeting(host);

  function listTabs(sessionId: string): BrowserCommandResult {
    const lines: string[] = [];
    visibleGuests(sessionId).forEach((guest, index) => {
      const marker = guest === currentGuest(sessionId) ? ' (active)' : '';
      lines.push(
        `- ${stablePageId(guest)} [v${index + 1}]${marker}: ` +
          `${redactBrowserText(guest.getTitle() || '(untitled)')} — ${redactBrowserUrl(guest.getURL() || 'about:blank')}`
      );
    });
    for (const [name, page] of backgroundPages(sessionId)) {
      if (page.window.isDestroyed()) continue;
      const contents = page.guest;
      const opener = page.openerPageId ? ` from ${page.openerPageId}` : '';
      const kind = page.kind === 'popup' ? `popup${opener}` : 'background';
      lines.push(
        `- ${stablePageId(contents)} ["${name}"] (${kind}): ${redactBrowserText(contents.getTitle() || '(untitled)')} ` +
          `— ${redactBrowserUrl(contents.getURL() || 'about:blank')}`
      );
    }
    if (lines.length === 0) {
      return { text: 'No tabs are open. navigate opens the visible tab; background:true opens a hidden page.' };
    }
    return { text: `Tabs:\n${lines.join('\n')}` };
  }

  function formatClosedBackgroundTabs(names: string[]): BrowserCommandResult {
    if (names.length === 0) return { text: 'No background tabs are open.' };
    if (names.length === 1) return { text: `Closed background tab "${names[0]}".` };
    return { text: `Closed ${names.length} background tabs: ${names.map((name) => `"${name}"`).join(', ')}.` };
  }

  function closeBackgroundTabs(
    sessionId: string,
    options: { tab?: string; tabs?: string[]; all?: boolean }
  ): BrowserCommandResult {
    if (options.all) {
      const disposable = [...backgroundPages(sessionId)].filter(
        ([, page]) => !page.window.isDestroyed() && page.kind !== 'user'
      );
      const closed: string[] = [];
      for (const [name, page] of disposable) {
        destroyBackgroundPage(sessionId, name, page);
        closed.push(name);
      }
      return formatClosedBackgroundTabs(closed);
    }
    const requested: string[] = [];
    if (options.tab && options.tab.trim()) requested.push(options.tab);
    if (Array.isArray(options.tabs)) {
      for (const item of options.tabs) {
        const trimmed = typeof item === 'string' ? item.trim() : '';
        if (!trimmed) throw new Error('a background tab name is required');
        requested.push(trimmed);
      }
    }
    if (requested.length === 0) throw new Error('a background tab name is required');
    const seen = new Set<string>();
    const resolved: Array<[string, BackgroundPage]> = [];
    for (const wanted of requested) {
      if (targeting.visibleTabMatches(sessionId, wanted)) {
        throw new Error(
          `"${wanted}" is the visible tab, which stays with the browser panel; navigate it elsewhere, or call hide to put the panel away.`
        );
      }
      const found = targeting.backgroundTabEntry(sessionId, wanted);
      if (!found || found[1].window.isDestroyed()) {
        throw new Error(`unknown background tab "${wanted}"; call list_tabs`);
      }
      if (!seen.has(found[0])) {
        seen.add(found[0]);
        resolved.push(found);
      }
    }
    const closed: string[] = [];
    for (const [name, page] of resolved) {
      destroyBackgroundPage(sessionId, name, page);
      closed.push(name);
    }
    return formatClosedBackgroundTabs(closed);
  }

  function closeBackgroundTab(sessionId: string, tab: string): BrowserCommandResult {
    return closeBackgroundTabs(sessionId, { tab });
  }

  return {
    resolveTargetGuest: targeting.resolveTargetGuest,
    findTabGuest: targeting.findTabGuest,
    listTabs,
    closeBackgroundTab,
    closeBackgroundTabs,
    ...createDisplayTabs(host),
  };
}
