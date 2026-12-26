export function normalizeUpdaterDevFeed(value: unknown): string | null {
  const input = String(value ?? '').trim();
  if (!input) return null;

  let url: URL;
  try {
    url = new URL(input);
  } catch {
    return null;
  }
  const loopback = url.hostname === '127.0.0.1' || url.hostname === '::1' || url.hostname === '[::1]';
  if (url.protocol !== 'http:' || !loopback || url.username || url.password) return null;
  return url.toString();
}

/** A smoke or a rehearsal of a released app: it runs on a feed or in a profile of its own, and is no PC of a person.
 *  `userData` is the installed app's profile, which it names to its core and so to the shells an app is started from. */
export function isRehearsal(devFeed: string | null, env: NodeJS.ProcessEnv, userData: string): boolean {
  const named = env.MIXDOG_DESKTOP_USER_DATA;
  return devFeed !== null || (Boolean(named) && named !== userData);
}
