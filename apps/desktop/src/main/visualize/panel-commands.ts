import type { DesktopVisualizeTabCommand, VisualizeCommandResult } from '../../shared/visualize';
import type { VisualizeServiceContext } from './context';
import type { SessionState, TabState } from './tab-state';
import type { HeldSlot } from './thumbnails';
import {
  dropShown,
  followShown,
  pickShown,
  publishShown,
  refusePast,
  shownAs,
  shownOfHistoryEntry,
  type TurnHold,
} from './turn-hold';
import { versionThumbnail } from './version-thumbnails';

export function createPanelCommands(
  ctx: Pick<
    VisualizeServiceContext,
    | 'deps'
    | 'views'
    | 'sessions'
    | 'versions'
    | 'tabs'
    | 'opens'
    | 'exports'
    | 'tabVersions'
    | 'problems'
    | 'leases'
    | 'reloads'
    | 'thumbnails'
    | 'publish'
    | 'holds'
  >
) {
  const { sessions } = ctx;
  /** The user selected `tab` with no turn running. */
  const select = (sessionId: string, state: SessionState, tab: TabState): void => {
    // Activating the tab already shown publishes nothing, but still captures a missing picture.
    if (state.active !== tab.id) {
      state.active = tab.id;
      ctx.publish(sessionId);
    }
    ctx.thumbnails.whenMissing(sessionId, tab);
  };
  /** The user selected `tabId` of what the session shows during a turn: no request to see the turn's work. */
  const pick = (sessionId: string, hold: TurnHold, tabId: string): void => {
    const state = sessions.get(sessionId);
    const tab = state?.tabs.find((candidate) => candidate.id === tabId);
    const live = shownAs(ctx, hold, sessionId, tabId) === 'live';
    if (live && state) state.active = tabId;
    pickShown(ctx.deps, hold, sessionId, tabId);
    if (live && tab) ctx.thumbnails.whenMissing(sessionId, tab);
  };
  /** A command during a turn, by how the session shows its tab (turn-hold.ts `shownAs`). */
  const held = async (
    command: DesktopVisualizeTabCommand,
    hold: TurnHold
  ): Promise<VisualizeCommandResult | undefined> => {
    const { sessionId } = command;
    if (command.action === 'history') {
      const entry =
        hold.shown.history.find((candidate) => candidate.id === command.entry) ??
        sessions.get(sessionId)?.history.find((candidate) => candidate.id === command.entry);
      if (!entry) throw new Error("that visual is no longer in this session's list");
      // A visual the session shows is selected; one it does not, or shows as the running turn's own, is the user's
      // own open (as a reopen is), which decides how it is seen.
      const shown = shownOfHistoryEntry(hold, entry);
      if (shown) pick(sessionId, hold, shown);
      else {
        const content = entry.content?.deferred
          ? (sessions
              .get(sessionId)
              ?.history.find((candidate) => candidate.id === entry.id || candidate.key === entry.key)?.content ??
            entry.content)
          : entry.content;
        await ctx.opens.reopen(sessionId, entry.targets, content, entry.label, entry.cwd);
      }
      return;
    }
    const as = shownAs(ctx, hold, sessionId, command.tabId);
    if (!as) return;
    if (command.action === 'activate') {
      pick(sessionId, hold, command.tabId);
      return;
    }
    if (as === 'past') {
      // A picture from before the running turn's change: it can go, nothing else can be done to it.
      if (command.action !== 'close') refusePast(ctx, sessionId, command.tabId);
      dropShown(hold, command.tabId);
      publishShown(ctx.deps, hold, sessionId);
      return;
    }
    try {
      return await run(command);
    } finally {
      const current = ctx.holds.get(sessionId);
      if (current && command.action !== 'export') {
        followShown(ctx, current, sessionId, command.tabId);
        publishShown(ctx.deps, current, sessionId);
      }
    }
  };
  const run = async (command: DesktopVisualizeTabCommand): Promise<VisualizeCommandResult | undefined> => {
    if (command.action === 'close') {
      ctx.tabs.closeTab(command.sessionId, command.tabId);
      return;
    }
    if (command.action === 'reopen') {
      await ctx.opens.reopen(
        command.sessionId,
        command.targets,
        command.content,
        command.label,
        undefined,
        command.tabId
      );
      return;
    }
    if (command.action === 'history') {
      const state = sessions.get(command.sessionId);
      const entry = state?.history.find((candidate) => candidate.id === command.entry);
      if (!state || !entry) throw new Error("that visual is no longer in this session's list");
      const live = state.tabs.find((candidate) => candidate.key === entry.key && !candidate.url && !candidate.verify);
      if (live) {
        select(command.sessionId, state, live);
        return;
      }
      await ctx.opens.reopen(command.sessionId, entry.targets, entry.content, entry.label, entry.cwd);
      return;
    }
    const state = sessions.get(command.sessionId);
    const tab = state?.tabs.find((candidate) => candidate.id === command.tabId && !candidate.url);
    if (!state || !tab) return;
    if (command.action === 'restore') {
      await ctx.tabVersions.restoreVersion(command.sessionId, tab, command.version, command.assets ?? []);
      return;
    }
    if (command.action === 'render') {
      ctx.problems.reportInlineRender(command.sessionId, tab, command.pane, command.renderId, command.error);
      return;
    }
    if (command.action === 'ready') {
      if (command.revision === null) ctx.thumbnails.clearReady(tab);
      else ctx.thumbnails.onTabReady(command.sessionId, tab, command.revision);
      return;
    }
    if (command.action === 'blocked') {
      ctx.problems.reportRemoteBlockedNetwork(command.sessionId, tab, command.pane, command.url, command.resource);
      return;
    }
    if (command.action === 'export')
      return ctx.exports.exportTab(command.sessionId, tab, command.format, command.pane ?? 0);
    if (command.action === 'network') {
      if (!!tab.allowNetwork === command.allow) return;
      tab.allowNetwork = command.allow;
      tab.undrawn = undefined;
      ctx.leases.updatePolicy(command.sessionId, tab);
      // Inline pages are held in memory, not reloaded from files: remount them.
      if (tab.shown || tab.inline) {
        // A kept version is on screen: remount its pages under the new policy;
        // the thumbnail is captured once the renderer reports the new revision ready.
        ctx.thumbnails.invalidate(tab);
        tab.problems = [];
        tab.problemSeq += 1;
        ctx.publish(command.sessionId);
      } else {
        await ctx.reloads.reload(command.sessionId, tab);
      }
      return;
    }
    if (command.action === 'version') {
      await ctx.tabVersions.selectVersion(command.sessionId, tab, command.version, command.compare === true);
      await ctx.tabVersions.afterSelect(command.sessionId, tab);
      return;
    }
    select(command.sessionId, state, tab);
  };
  return {
    /** `slot`: the render slot the caller holds for this card's picture. */
    async command(command: DesktopVisualizeTabCommand, slot?: HeldSlot): Promise<VisualizeCommandResult | undefined> {
      // A card's picture is a read: it changes nothing the panel shows and never lifts a hold. One never taken is
      // drawn now, off screen, since a card asks only while it is on screen.
      if (command.action === 'thumbnail') {
        const { sessionId, version } = command;
        const tab = sessions.get(sessionId)?.tabs.find((candidate) => candidate.id === command.tabId);
        if (!tab || tab.url) return {};
        const kept = await versionThumbnail(ctx, sessionId, tab, version);
        if (kept) return { thumbnail: kept };
        const offline = await ctx.thumbnails.draw(sessionId, tab, version, slot);
        const thumbnail = await versionThumbnail(ctx, sessionId, tab, version);
        if (thumbnail) return { thumbnail };
        return offline ? { thumbnail: offline, thumbnailOffline: true } : {};
      }
      // No command lifts a running turn's hold. A pane's own reports name the tab the page was drawn from, and a
      // reopen is decided where its file is resolved (open-actions.ts).
      const hold = ctx.holds.get(command.sessionId);
      const reports =
        command.action === 'render' ||
        command.action === 'ready' ||
        command.action === 'blocked' ||
        command.action === 'reopen';
      return hold && !reports ? held(command, hold) : run(command);
    },
  };
}
