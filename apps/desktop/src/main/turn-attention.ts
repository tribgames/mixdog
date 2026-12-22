// Taskbar attention: when a turn of a session open in the window finishes while the
// window is unfocused, flash the taskbar button (Windows/Linux urgency hint)
// or bounce the dock (macOS). Focusing the window clears the flash.

interface TurnAttentionHooks {
  isFocused(): boolean;
  /** Whether the session is open in one of the window's panes (screen-sessions.ts windowHasSessionOpen). */
  shows(sessionId: string): boolean;
  flashFrame(flag: boolean): void;
  /** macOS only, instead of the flash: flashFrame bounces the dock there too. */
  bounceDock?(): void;
  /** This PC's taskbar-flash switch, quiet hours and the session's
   *  conversation mute (notification-decision.ts allowsTaskbarFlash). */
  allows(sessionId: string): boolean;
}

export interface TurnAttention {
  onTurnEnd(sessionId: string): void;
  onFocus(): void;
}

export function createTurnAttention(hooks: TurnAttentionHooks): TurnAttention {
  let signaled = false;
  return {
    onTurnEnd(sessionId) {
      let focused = true;
      try {
        focused = hooks.isFocused();
      } catch {
        return;
      }
      if (focused || !hooks.shows(sessionId) || !hooks.allows(sessionId)) return;
      if (hooks.bounceDock) {
        try {
          hooks.bounceDock();
        } catch {
          /* dock unavailable */
        }
        return;
      }
      signaled = true;
      try {
        hooks.flashFrame(true);
      } catch {
        /* window is going away */
      }
    },
    onFocus() {
      if (!signaled) return;
      signaled = false;
      try {
        hooks.flashFrame(false);
      } catch {
        /* window is going away */
      }
    },
  };
}
