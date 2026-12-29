//! The `HttpOnly` cookies of the page a phone draws, which its browser never sees (docs/remote-web-page.md §4). Every other cookie
//! lives in the browser's own store. Parsing and path matching are RFC 6265's, without `Domain` and `Secure`.

use std::sync::Mutex;
use std::sync::PoisonError;

use serde_json::Value;
use serde_json::json;

/// What Chrome keeps of one host's cookies; past it the oldest goes.
const MAX_KEPT: usize = 180;
/// The largest name and value together a browser takes (RFC 6265bis §5.6).
const MAX_COOKIE_BYTES: usize = 4096;

struct Cookie {
    name: String,
    value: String,
    path: String,
    /// Unix milliseconds, `None` for the session.
    expires: Option<i64>,
}

#[derive(Default)]
pub struct Jar(Mutex<Vec<Cookie>>);

/// One `Set-Cookie` line.
struct Line {
    cookie: Cookie,
    same_site: &'static str,
    http_only: bool,
}

impl Line {
    fn gone(&self, now: i64) -> bool {
        self.cookie.expires.is_some_and(|at| at <= now)
    }

    /// The cookie for the browser's own store; `deleted`: whatever it holds under this name and path goes.
    fn for_browser(&self, deleted: bool) -> Value {
        let Cookie { name, value, path, expires } = &self.cookie;
        json!({
            "name": name,
            "value": if deleted { "" } else { value },
            "path": path,
            "expires": if deleted { Some(0) } else { *expires },
            "sameSite": self.same_site,
        })
    }
}

/// The directory of `path`, a cookie's path when the server names none (RFC 6265 §5.1.4).
fn default_path(path: &str) -> &str {
    let path = path.split('?').next().unwrap_or_default();
    match path.rfind('/') {
        None | Some(0) => "/",
        Some(end) => &path[..end],
    }
}

fn path_matches(request: &str, cookie: &str) -> bool {
    let request = request.split('?').next().unwrap_or_default();
    request.strip_prefix(cookie).is_some_and(|rest| rest.is_empty() || cookie.ends_with('/') || rest.starts_with('/'))
}

fn read(line: &str, request_path: &str, now: i64) -> Option<Line> {
    let mut parts = line.split(';');
    let (name, value) = parts.next()?.split_once('=')?;
    let (name, value) = (name.trim(), value.trim());
    if name.is_empty() || name.len() + value.len() > MAX_COOKIE_BYTES {
        return None;
    }
    let (mut path, mut same_site, mut http_only, mut date, mut age) = (default_path(request_path).to_owned(), "lax", false, None, None);
    for part in parts {
        let (attribute, value) = part.split_once('=').unwrap_or((part, ""));
        let value = value.trim();
        match attribute.trim().to_ascii_lowercase().as_str() {
            "path" => path = if value.starts_with('/') { value.to_owned() } else { default_path(request_path).to_owned() },
            "httponly" => http_only = true,
            "samesite" => {
                same_site = match value.to_ascii_lowercase().as_str() {
                    "strict" => "strict",
                    "none" => "none",
                    _ => "lax",
                }
            }
            "expires" => {
                let at = mixdog_js::time::date_parse(value);
                date = at.is_finite().then_some(at as i64).or(date);
            }
            "max-age" => {
                let digits = value.strip_prefix('-').unwrap_or(value);
                if !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit()) {
                    // A number of seconds past an `i64` is as far away as one can say.
                    let seconds = value.parse::<i64>().unwrap_or(if value.starts_with('-') { 0 } else { i64::MAX });
                    age = Some(if seconds <= 0 { 0 } else { now.saturating_add(seconds.saturating_mul(1000)).min(FAR_MS) });
                }
            }
            _ => {}
        }
    }
    Some(Line {
        cookie: Cookie { name: name.to_owned(), value: value.to_owned(), path, expires: age.or(date).map(|at| if at <= now { 0 } else { at }) },
        same_site,
        http_only,
    })
}

/// The last moment a JavaScript date can name.
const FAR_MS: i64 = 8_640_000_000_000_000;

impl Jar {
    fn cookies(&self) -> std::sync::MutexGuard<'_, Vec<Cookie>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the `Set-Cookie` lines of the answer to `request_path` at `now`: the `HttpOnly` ones are kept here, and what the
    /// browser's store has to do is returned. A name and path is on one side only: one that changes kind is deleted on the other.
    pub fn take<'a>(&self, lines: impl Iterator<Item = &'a [u8]>, request_path: &str, now: i64) -> Vec<Value> {
        let mut cookies = self.cookies();
        let mut browser = Vec::new();
        for line in lines {
            let Some(line) = read(&String::from_utf8_lossy(line), request_path, now) else { continue };
            let at = cookies.iter().position(|kept| kept.name == line.cookie.name && kept.path == line.cookie.path);
            let kept = at.map(|at| cookies.remove(at)).is_some();
            if !line.http_only {
                browser.push(line.for_browser(line.gone(now)));
                continue;
            }
            if !kept {
                browser.push(line.for_browser(true));
            }
            if !line.gone(now) {
                if cookies.len() == MAX_KEPT {
                    cookies.remove(0);
                }
                cookies.push(line.cookie);
            }
        }
        browser
    }

    /// The `cookie` header of a request for `path`: the kept cookies that match, the longest path first, and those the page's
    /// scripts can read (`readable`, `a=b; c=d`) whose names are not among them.
    pub fn header(&self, readable: &str, path: &str, now: i64) -> String {
        let mut cookies = self.cookies();
        cookies.retain(|cookie| cookie.expires.is_none_or(|at| at > now));
        let mut matching: Vec<&Cookie> = cookies.iter().filter(|cookie| path_matches(path, &cookie.path)).collect();
        matching.sort_by_key(|cookie| std::cmp::Reverse(cookie.path.len()));
        let own = readable.split(';').map(str::trim).filter(|pair| {
            let name = pair.split_once('=').map_or("", |(name, _)| name.trim());
            !pair.is_empty() && !matching.iter().any(|cookie| cookie.name == name)
        });
        let kept = matching.iter().map(|cookie| format!("{}={}", cookie.name, cookie.value));
        kept.chain(own.map(str::to_owned)).collect::<Vec<_>>().join("; ")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_800_000_000_000;

    fn take(jar: &Jar, path: &str, lines: &[&str]) -> Vec<Value> {
        jar.take(lines.iter().map(|line| line.as_bytes()), path, NOW)
    }

    #[test]
    fn a_readable_cookie_goes_to_the_browser_with_its_attributes_read() {
        let jar = Jar::default();
        let cookie = |value: &str, path: &str, expires: Value, same_site: &str| json!({ "name": "a", "value": value, "path": path, "expires": expires, "sameSite": same_site });
        for (line, expected) in [
            ("a=b", cookie("b", "/x", Value::Null, "lax")),
            (" a = b=c ; Domain=evil.example; Secure; Path=/; SameSite=Strict", cookie("b=c", "/", Value::Null, "strict")),
            ("a=b; path=relative; samesite=none", cookie("b", "/x", Value::Null, "none")),
            ("a=b; Max-Age=10; Expires=Thu, 01 Jan 1970 00:00:00 GMT", cookie("b", "/x", json!(NOW + 10_000), "lax")),
            ("a=b; Expires=Fri, 01 Jan 2100 00:00:00 GMT", cookie("b", "/x", json!(4_102_444_800_000_i64), "lax")),
            ("a=b; Expires=someday", cookie("b", "/x", Value::Null, "lax")),
            ("a=b; Max-Age=0", cookie("", "/x", json!(0), "lax")),
            ("a=b; Max-Age=-1", cookie("", "/x", json!(0), "lax")),
            ("a=b; Expires=Thu, 01 Jan 1970 00:00:00 GMT", cookie("", "/x", json!(0), "lax")),
            ("a=b; Max-Age=99999999999999999999", cookie("b", "/x", json!(FAR_MS), "lax")),
        ] {
            assert_eq!(take(&jar, "/x/y?z=/q", &[line]), [expected], "{line}");
        }
        assert!(take(&jar, "/", &["novalue", "=b", &format!("a={}", "b".repeat(4096))]).is_empty());
        assert_eq!(jar.header("a=b; c=d", "/", NOW), "a=b; c=d", "none of them is kept here");
    }

    #[test]
    fn a_name_and_path_that_changes_kind_is_deleted_on_the_other_side() {
        let jar = Jar::default();
        let deleted = json!({ "name": "s", "value": "", "path": "/", "expires": 0, "sameSite": "lax" });
        assert_eq!(take(&jar, "/", &["s=secret; HttpOnly"]), std::slice::from_ref(&deleted), "the browser may hold a readable one");
        assert!(take(&jar, "/", &["s=again; httponly"]).is_empty(), "the same kind: nothing to do there");
        assert_eq!(jar.header("s=stale; t=1", "/", NOW), "s=again; t=1", "the kept one wins");
        assert_eq!(take(&jar, "/", &["s=open"]), [json!({ "name": "s", "value": "open", "path": "/", "expires": null, "sameSite": "lax" })]);
        assert_eq!(jar.header("s=open", "/", NOW), "s=open", "no longer kept here");
        assert_eq!(take(&jar, "/", &["s=; HttpOnly; Max-Age=0"]), [deleted], "a deletion reaches a readable one too");
    }

    #[test]
    fn a_kept_cookie_goes_with_the_paths_it_matches_until_it_expires() {
        let jar = Jar::default();
        take(&jar, "/", &["r=1; HttpOnly", "a=2; HttpOnly; Path=/app", "b=3; HttpOnly; Path=/app/; Max-Age=10"]);
        assert_eq!(jar.header("", "/application", NOW), "r=1");
        assert_eq!(jar.header("", "/app?x", NOW), "a=2; r=1");
        assert_eq!(jar.header("", "/app/x", NOW), "b=3; a=2; r=1");
        assert_eq!(jar.header("", "/app/x", NOW + 10_000), "a=2; r=1");
    }

    #[test]
    fn the_jar_is_bounded() {
        let jar = Jar::default();
        for n in 0..=MAX_KEPT {
            take(&jar, "/", &[&format!("n{n}=1; HttpOnly")]);
        }
        let header = jar.header("", "/", NOW);
        assert_eq!(header.split("; ").count(), MAX_KEPT);
        assert!(!header.contains("n0=1") && header.contains(&format!("n{MAX_KEPT}=1")));
    }
}
