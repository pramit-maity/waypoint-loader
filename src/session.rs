//! Cookie state for top-level navigations. There is no ambient browser profile.
use crate::{LoadError, Url};
use cookie_store::{Cookie, CookieDomain};
use http::{HeaderMap, HeaderValue, header::SET_COOKIE};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Read, Write},
    path::Path,
};

const MAX_SIZE: u64 = 8 * 1024 * 1024;
const MAX_COUNT: usize = 1024;
const FORMAT: &str = "browser-loader-session-v1";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Saved {
    format: String,
    cookies: Vec<Cookie<'static>>,
}

#[derive(Default)]
pub(crate) struct Jar(Vec<Cookie<'static>>);

fn permitted(c: &Cookie<'_>) -> bool {
    let secure = c.secure() == Some(true);
    let name = c.name().to_ascii_lowercase();
    if c.partitioned() == Some(true)
        || ((name.starts_with("__host-")
            || name.starts_with("__secure-")
            || c.same_site().is_some_and(|s| s.is_none()))
            && !secure)
        || (name.starts_with("__host-") && (c.domain().is_some() || c.path() != Some("/")))
        || ((name.starts_with("__http-") || name.starts_with("__host-http-"))
            && (!secure || c.http_only() != Some(true)))
        || name.is_empty()
        || name.contains([';', '=', ' ', '\t', '\r', '\n'])
        || c.value().contains([';', '\r', '\n'])
    {
        return false;
    }
    match &c.domain {
        CookieDomain::Suffix(s) => {
            psl::domain_str(s).is_some()
                && !s.ends_with('.')
                && s.parse::<std::net::IpAddr>().is_err()
        }
        CookieDomain::HostOnly(s) => !s.is_empty(),
        _ => false,
    }
}

pub(crate) fn same_site(a: &Url, b: &Url) -> bool {
    fn site(u: &Url) -> &str {
        let host = u.host_str().unwrap_or_default();
        if u.domain().is_some() {
            psl::domain_str(host).unwrap_or(host)
        } else {
            host
        }
    }
    a.scheme() == b.scheme() && site(a) == site(b)
}

impl Jar {
    pub fn receive(&mut self, url: &Url, headers: &HeaderMap) {
        self.0.retain(|c| !c.is_expired());
        for value in headers.get_all(SET_COOKIE) {
            if value.len() > 4096 {
                continue;
            }
            let Ok(raw) = value.to_str() else { continue };
            let Ok(c) = Cookie::parse(raw, url) else {
                continue;
            };
            if !permitted(&c) {
                continue;
            }
            if url.scheme() != "https"
                && (c.secure() == Some(true)
                    || self.0.iter().any(|old| {
                        old.secure() == Some(true)
                            && old.name() == c.name()
                            && old.domain.matches(url)
                    }))
            {
                continue;
            }
            let old = self.0.iter().position(|old| {
                old.name() == c.name()
                    && *old.path == *c.path
                    && old.domain.as_cow() == c.domain.as_cow()
            });
            if let Some(i) = old {
                if c.is_expired() {
                    self.0.remove(i);
                } else {
                    self.0[i] = c.into_owned();
                }
            } else if !c.is_expired() {
                if self
                    .0
                    .iter()
                    .filter(|old| old.domain.as_cow() == c.domain.as_cow())
                    .count()
                    >= 128
                    && let Some(i) = self
                        .0
                        .iter()
                        .position(|old| old.domain.as_cow() == c.domain.as_cow())
                {
                    self.0.remove(i);
                }
                if self.0.len() >= MAX_COUNT {
                    self.0.remove(0);
                }
                self.0.push(c.into_owned());
            }
        }
    }

    pub fn header(&self, url: &Url, crossed_site: bool, is_post: bool) -> Option<HeaderValue> {
        self.values(url, crossed_site, is_post, false)
    }
    pub fn visible(&self, url: &Url) -> String {
        self.values(url, false, false, true)
            .and_then(|v| v.to_str().ok().map(str::to_owned))
            .unwrap_or_default()
    }
    /// Host-only document writes cannot overwrite or evict HTTP-only state.
    pub fn document_write(&mut self, url: &Url, raw: &str) {
        if raw.len() > 4096
            || !matches!(url.scheme(), "http" | "https")
            || raw.contains(['\r', '\n', '\0'])
        {
            return;
        }
        let Ok(c) = Cookie::parse(raw, url) else {
            return;
        };
        if !permitted(&c)
            || c.http_only() == Some(true)
            || !matches!(&c.domain, CookieDomain::HostOnly(_))
            || !c.matches(url)
        {
            return;
        }
        if self
            .0
            .iter()
            .any(|o| o.http_only() == Some(true) && o.name() == c.name() && o.domain.matches(url))
        {
            return;
        }
        if self.0.len() >= MAX_COUNT
            || self
                .0
                .iter()
                .filter(|o| o.domain.as_cow() == c.domain.as_cow())
                .count()
                >= 128
        {
            return;
        }
        let Ok(value) = HeaderValue::from_str(raw) else {
            return;
        };
        let mut headers = HeaderMap::new();
        headers.insert(SET_COOKIE, value);
        self.receive(url, &headers);
    }
    fn values(
        &self,
        url: &Url,
        crossed_site: bool,
        is_post: bool,
        script: bool,
    ) -> Option<HeaderValue> {
        let mut matches: Vec<_> = self
            .0
            .iter()
            .filter(|c| {
                !c.is_expired()
                    && (!script || c.http_only() != Some(true))
                    && c.matches(url)
                    && (c.secure() != Some(true) || url.scheme() == "https")
                    && (!crossed_site
                        || c.same_site().is_some_and(|s| s.is_none())
                        || (!is_post && !c.same_site().is_some_and(|s| s.is_strict())))
            })
            .collect();
        matches.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        let mut value = String::new();
        for c in matches {
            if value.len() + c.name().len() + c.value().len() + 3 > 16 * 1024 {
                continue;
            }
            if !value.is_empty() {
                value.push_str("; ");
            }
            value.push_str(c.name());
            value.push('=');
            value.push_str(c.value());
        }
        if value.is_empty() {
            return None;
        }
        let mut v = HeaderValue::from_str(&value).ok()?;
        v.set_sensitive(true);
        Some(v)
    }
    pub fn read(path: &Path) -> Result<Self, LoadError> {
        let meta = fs::symlink_metadata(path)?;
        if !meta.is_file() || meta.len() > MAX_SIZE {
            return Err(LoadError::Session);
        }
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(MAX_SIZE + 1)
            .read_to_end(&mut bytes)?;
        if bytes.len() as u64 > MAX_SIZE {
            return Err(LoadError::Session);
        }
        let mut saved: Saved = serde_json::from_slice(&bytes).map_err(|_| LoadError::Session)?;
        if saved.format != FORMAT
            || saved.cookies.len() > MAX_COUNT
            || saved.cookies.iter().any(|c| !permitted(c))
        {
            return Err(LoadError::Session);
        }
        saved.cookies.retain(|c| !c.is_expired());
        Ok(Jar(saved.cookies))
    }
    pub fn encoded(&self) -> Result<Vec<u8>, LoadError> {
        let saved = Saved {
            format: FORMAT.to_owned(),
            cookies: self.0.iter().filter(|c| !c.is_expired()).cloned().collect(),
        };
        let bytes = serde_json::to_vec(&saved).map_err(|_| LoadError::Session)?;
        if bytes.len() as u64 > MAX_SIZE {
            return Err(LoadError::Session);
        }
        Ok(bytes)
    }
    pub fn write(path: &Path, bytes: &[u8]) -> Result<(), LoadError> {
        let existing = match Self::read(path) {
            Ok(_) => true,
            Err(LoadError::Io(e)) if e.kind() == io::ErrorKind::NotFound => false,
            Err(e) => return Err(e),
        };
        let mut tmp = tempfile::NamedTempFile::new_in(crate::parent(path))?;
        tmp.write_all(bytes)?;
        tmp.as_file().sync_all()?;
        if existing {
            tmp.persist(path)
        } else {
            tmp.persist_noclobber(path)
        }
        .map_err(|e| e.error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn apply(j: &mut Jar, url: &str, raw: &str) {
        let mut h = HeaderMap::new();
        h.insert(SET_COOKIE, raw.parse().unwrap());
        j.receive(&Url::parse(url).unwrap(), &h)
    }
    #[test]
    fn domain_and_path_cookie_rules() {
        let mut j = Jar::default();
        let base = "https://one.example.co.uk/a/file";
        for raw in [
            "host=1; Path=/",
            "n=0; Domain=example.co.uk; Path=/",
            "n=1; Path=/a",
            "bad=1; Domain=co.uk",
            "bad=2; Domain=abc.org",
            "gone=3; Max-Age=0",
            "unpartitioned=no; Secure; Partitioned",
        ] {
            apply(&mut j, base, raw)
        }
        let get = |s: &str| {
            j.header(&Url::parse(s).unwrap(), false, false)
                .map(|v| v.to_str().unwrap().to_owned())
        };
        assert_eq!(get(base).as_deref(), Some("n=1; host=1; n=0"));
        assert_eq!(get("https://two.example.co.uk/").as_deref(), Some("n=0"));
        assert_eq!(
            get("https://one.example.co.uk/abc").as_deref(),
            Some("host=1; n=0")
        );
        assert!(get("https://other.co.uk/").is_none());
    }
    #[test]
    fn secure_and_cross_site_rules() {
        let mut j = Jar::default();
        let base = "https://example.org/";
        for raw in [
            "__Host-s=ok; Secure; HttpOnly; Path=/; SameSite=Strict",
            "__Host-bad=1; Secure",
            "other=2; SameSite=None",
            "lax=y; SameSite=Lax",
            "x=y; Secure; SameSite=None",
        ] {
            apply(&mut j, base, raw)
        }
        apply(&mut j, "http://example.org/", "x=evil");
        let u = Url::parse(base).unwrap();
        assert_eq!(
            j.header(&u, false, false).unwrap(),
            "__Host-s=ok; lax=y; x=y"
        );
        assert_eq!(j.header(&u, true, false).unwrap(), "lax=y; x=y");
        assert_eq!(j.header(&u, true, true).unwrap(), "x=y");
        assert_eq!(
            j.header(&Url::parse("http://example.org/").unwrap(), false, false)
                .unwrap(),
            "lax=y"
        );
    }
}
