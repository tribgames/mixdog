import { getDomain } from 'tldts';

const BROWSER_SITE_PREFIX = 'browser_site:';
const BROWSER_UPLOAD_SITE_PREFIX = 'browser_upload_site:';
const BROWSER_SITE_LIMIT = 180;

/** A hostname's registrable domain from the public suffix list (private suffixes included), or the host itself when it
 *  has none; '' for no host. */
function registrableHost(hostname: string): string {
  const host = hostname.replace(/\.+$/, '').toLowerCase();
  return host && (getDomain(host, { allowPrivateDomains: true }) || host);
}

/** The site a page belongs to, as cards name it: its registrable domain from
 *  the public suffix list (private suffixes included, so `user.github.io` stays
 *  itself and `a.example.co.kr` reads `example.co.kr`). IP addresses, localhost
 *  and other hosts without one read as the host itself. */
export function loginSiteLabel(url: string): string {
  let parsed: URL;
  try {
    parsed = new URL(url);
  } catch {
    return url;
  }
  return registrableHost(parsed.hostname) || url;
}

/** Registrable origin (`scheme://registrable-domain[:port]`) of an `http`/`https`
 *  URL, matching `mixdog_tools::policy::action::registrable_origin`. Subdomains
 *  under the same registrable domain share one origin; non-http(s) URLs return ''. */
export function registrableOrigin(raw: string): string {
  let parsed: URL;
  try {
    parsed = new URL(raw.trim());
  } catch {
    return '';
  }
  if (parsed.protocol !== 'http:' && parsed.protocol !== 'https:') return '';
  const siteHost = registrableHost(parsed.hostname);
  if (!siteHost) return '';
  const port = parsed.port ? `:${parsed.port}` : '';
  const origin = `${parsed.protocol}//${siteHost}${port}`;
  return origin.length <= BROWSER_SITE_LIMIT ? origin : '';
}

/** Per-site browser submit/post grant key (`browser_site:<registrable-origin>`),
 *  or '' when `url` has no registrable origin. */
export function browserSiteAction(url: string): string {
  const origin = registrableOrigin(url);
  return origin ? `${BROWSER_SITE_PREFIX}${origin}` : '';
}

/** Per-site browser upload grant key (`browser_upload_site:<registrable-origin>`),
 *  separate from submit/post grants, or '' when `url` has no registrable origin. */
export function browserUploadSiteAction(url: string): string {
  const origin = registrableOrigin(url);
  return origin ? `${BROWSER_UPLOAD_SITE_PREFIX}${origin}` : '';
}
