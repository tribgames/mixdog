/** Mirrors public/sw.js. A worker is a standalone script that cannot import
 *  renderer modules, so both carry these names and a test asserts they agree. */
export const APP_STATE_CACHE_NAME = 'mixdog-app-state-v1';
export const UI_LANGUAGE_ENTRY = '/__mixdog-app__/ui-language';

export interface AppStateEnvironment {
  caches?: CacheStorage;
  now?: number;
}

export function appStateStorage(environment: AppStateEnvironment): CacheStorage | undefined {
  return environment.caches ?? (typeof caches !== 'undefined' ? caches : undefined);
}

/** Tell the worker which language to speak. Published on every launch, so a
 *  language changed in Settings (which reloads the window) reaches it too. */
export async function publishUiLanguage(language: string, environment: AppStateEnvironment = {}): Promise<void> {
  const store = appStateStorage(environment);
  if (!store || !language) return;
  try {
    const cache = await store.open(APP_STATE_CACHE_NAME);
    await cache.put(
      UI_LANGUAGE_ENTRY,
      new Response(language, {
        headers: { 'Content-Type': 'text/plain; charset=utf-8' },
      })
    );
  } catch {
    // Without storage the worker falls back to the phone's system language,
    // which is still this device rather than the desktop's.
  }
}
