// Studio's notice that no provider makes the kind asks the app shell to open
// Settings › Providers. App listens and calls openSettings('providers').
export const OPEN_PROVIDER_SETTINGS_EVENT = 'mixdog:open-provider-settings';

export function openProviderSettings(): void {
  window.dispatchEvent(new Event(OPEN_PROVIDER_SETTINGS_EVENT));
}
