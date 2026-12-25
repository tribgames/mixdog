// The browser pane's ⋯ "로그인 유지 중인 사이트" entry asks the app shell to
// open Settings › 인증 관리. App listens and calls openSettings('auth').
export const OPEN_AUTH_SETTINGS_EVENT = 'mixdog:open-auth-settings';

/** The same, from a browser in a window of its own. */
export const AUTH_SETTINGS_MESSAGE = 'open-auth-settings';

export function openAuthSettings(): void {
  const apart = window.mixdogDesktop?.separate?.self;
  if (apart) {
    apart.tell({ name: AUTH_SETTINGS_MESSAGE, raise: true });
    return;
  }
  window.dispatchEvent(new Event(OPEN_AUTH_SETTINGS_EVENT));
}
