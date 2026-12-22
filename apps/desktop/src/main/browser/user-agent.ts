/** Sites treat the app and Electron tokens as an unsupported or automated browser. The brands stay the engine's own: Cloudflare Turnstile fails verification (error 600010) when they disagree with the user agent. */
export function browserPartitionUserAgent(defaultAgent: string): string {
  return defaultAgent
    .replace(/\s*\b(?:mixdog[\w-]*|Electron)\/\S+/gi, '')
    .replace(/\bChrome\/(\d+)[\d.]*/, 'Chrome/$1.0.0.0')
    .replace(/\s{2,}/g, ' ')
    .trim();
}

/** Google's sign-in refuses an embedded browser that names itself Chrome, and serves one that names its own engine. */
export const ENGINE_AGENT_ORIGIN = 'https://accounts.google.com';

type EngineVersions = { chrome: string; electron: string };

/** What the partition's agent string says of the browser, and what the engine's plain Electron agent says there. */
export function engineAgentTokens(versions: EngineVersions): [partition: string, engine: string] {
  return [
    `Chrome/${versions.chrome.split('.')[0]}.0.0.0 Safari/`,
    `Chrome/${versions.chrome} Electron/${versions.electron} Safari/`,
  ];
}

/** The engine's plain Electron agent for the partition's agent string (or its `appVersion` form). Any other string,
 *  such as one an emulation chose, comes back unchanged. */
export function engineUserAgent(agent: string, versions: EngineVersions): string {
  return agent.replace(...engineAgentTokens(versions));
}

/** Chrome's default Accept-Language for a system language list: each regional
 *  tag followed by its base language, as Chrome seeds a new profile
 *  ("ko-KR,ko,en-US,en"). */
export function browserAcceptLanguages(preferred: string[]): string {
  const languages: string[] = [];
  for (const tag of preferred) {
    const trimmed = String(tag || '').trim();
    if (!trimmed) continue;
    if (!languages.includes(trimmed)) languages.push(trimmed);
    const base = trimmed.split('-')[0];
    if (base && !languages.includes(base)) languages.push(base);
  }
  return languages.join(',');
}
