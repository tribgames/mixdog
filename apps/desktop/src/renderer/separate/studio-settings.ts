// The settings a Studio in a window of its own asks for: the main window shows them, whether it has loaded a Studio or not.
import { openConnectorsTab, openDreaminaSettings } from '../connector-connect';
import { openProviderSettings } from '../open-provider-settings-event';

const OPEN_SETTINGS = 'studio:settings';
const SETTINGS = {
  providers: openProviderSettings,
  connectors: openConnectorsTab,
  dreamina: openDreaminaSettings,
};

export function askStudioSettings(page: keyof typeof SETTINGS): void {
  window.mixdogDesktop?.separate?.self?.tell({ name: OPEN_SETTINGS, detail: page, raise: true });
}

/** The main window's side. */
export function followStudioSettings(): () => void {
  const separate = window.mixdogDesktop?.separate;
  if (!separate || separate.self) return () => undefined;
  return separate.on((event) => {
    if (event.type !== 'message' || event.part.kind !== 'studio' || event.message.name !== OPEN_SETTINGS) return;
    const page = String(event.message.detail);
    if (Object.hasOwn(SETTINGS, page)) SETTINGS[page as keyof typeof SETTINGS]();
  });
}
