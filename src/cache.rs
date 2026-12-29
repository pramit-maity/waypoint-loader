//! Bounded, private, in-memory cache for anonymous GETs.
use crate::Url;
use http::{HeaderMap, Version, header::*};
use std::{
    collections::VecDeque,
    time::{Instant, SystemTime},
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CacheStatus {
    Bypass,
    Miss,
    Hit,
    Revalidated,
}

#[derive(Clone)]
pub(crate) struct Entry {
    key: Url,
    quic: bool,
    pub headers: HeaderMap,
    pub version: Version,
    pub body: Vec<u8>,
    inserted: Instant,
    fresh_for: u64,
    age: u64,
}
#[derive(Default)]
pub(crate) struct Cache {
    entries: VecDeque<Entry>,
    pub generation: u64,
}
pub(crate) enum Lookup {
    Fresh(Entry),
    Validate(Entry),
    Miss,
}

fn date(h: &HeaderMap, name: HeaderName) -> Option<SystemTime> {
    httpdate::parse_http_date(h.get(name)?.to_str().ok()?).ok()
}
fn freshness(h: &HeaderMap) -> Option<(u64, u64)> {
    if h.contains_key(SET_COOKIE)
        || h.contains_key(CONTENT_RANGE)
        || h.get_all(VARY)
            .iter()
            .any(|v| !v.as_bytes().eq_ignore_ascii_case(b"accept-encoding"))
    {
        return None;
    }
    let mut ttl = None;
    let mut validate = false;
    for line in h.get_all(CACHE_CONTROL) {
        for directive in line.to_str().ok()?.split(',') {
            let (key, val) = directive
                .trim()
                .split_once('=')
                .unwrap_or((directive.trim(), ""));
            match key.trim().to_ascii_lowercase().as_str() {
                "no-store" | "private" | "must-understand" => return None,
                "no-cache" => validate = true,
                "max-age" if ttl.is_some() => return None,
                "max-age" => ttl = Some(val.trim().trim_matches('"').parse::<u64>().ok()?),
                _ => (),
            }
        }
    }
    let now = SystemTime::now();
    let issued = date(h, DATE).unwrap_or(now);
    let mut age = now.duration_since(issued).unwrap_or_default().as_secs();
    if let Some(v) = h.get(AGE) {
        age = age.max(v.to_str().ok()?.parse::<u64>().ok()?);
    }
    let ttl = ttl
        .or_else(|| {
            date(h, EXPIRES).map(|d| d.duration_since(issued).unwrap_or_default().as_secs())
        })
        .unwrap_or(0);
    let fresh = if validate { 0 } else { ttl.saturating_sub(age) };
    if fresh == 0 && !(h.contains_key(ETAG) || h.contains_key(LAST_MODIFIED)) {
        return None;
    }
    Some((fresh, age))
}

impl Entry {
    pub fn apply_304(&mut self, headers: &HeaderMap) {
        // Preserve representation metadata. The 304 carries no response body.
        self.headers.remove(AGE);
        self.headers.remove(DATE);
        for k in headers.keys() {
            if matches!(
                *k,
                CONNECTION | TRANSFER_ENCODING | CONTENT_LENGTH | CONTENT_ENCODING | CONTENT_RANGE
            ) {
                continue;
            }
            self.headers.remove(k);
            for value in headers.get_all(k) {
                self.headers.append(k.clone(), value.clone());
            }
        }
    }
}

impl Cache {
    pub fn clear(&mut self) {
        self.entries.clear();
        self.generation = self.generation.wrapping_add(1);
    }
    pub fn lookup(&mut self, key: &Url, quic: bool, headers: &mut HeaderMap) -> Lookup {
        let Some(i) = self
            .entries
            .iter()
            .position(|e| e.key == *key && e.quic == quic)
        else {
            return Lookup::Miss;
        };
        let mut e = self.entries.remove(i).unwrap();
        let elapsed = e.inserted.elapsed().as_secs();
        if elapsed < e.fresh_for {
            self.entries.push_back(e.clone());
            e.headers.insert(AGE, e.age.saturating_add(elapsed).into());
            Lookup::Fresh(e)
        } else if let Some(tag) = e.headers.get(ETAG) {
            headers.insert(IF_NONE_MATCH, tag.clone());
            Lookup::Validate(e)
        } else if let Some(date) = e.headers.get(LAST_MODIFIED) {
            headers.insert(IF_MODIFIED_SINCE, date.clone());
            Lookup::Validate(e)
        } else {
            Lookup::Miss
        }
    }
    pub fn store(
        &mut self,
        key: Url,
        quic: bool,
        version: Version,
        headers: &HeaderMap,
        body: &[u8],
        generation: u64,
    ) {
        if generation != self.generation {
            return;
        }
        self.entries.retain(|e| e.key != key || e.quic != quic);
        if body.len() > 4 * 1024 * 1024 || key.as_str().len() > 8192 {
            return;
        }
        let Some((fresh_for, age)) = freshness(headers) else {
            return;
        };
        while self.entries.len() >= 128
            || self.entries.iter().map(|e| e.body.len()).sum::<usize>() + body.len()
                > 32 * 1024 * 1024
        {
            self.entries.pop_front();
        }
        self.entries.push_back(Entry {
            key,
            quic,
            headers: headers.clone(),
            version,
            body: body.to_vec(),
            inserted: Instant::now(),
            fresh_for,
            age,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn anonymous_cache_policy() {
        let mut h = HeaderMap::new();
        h.insert(CACHE_CONTROL, "public, max-age=60".parse().unwrap());
        h.insert(AGE, "50".parse().unwrap());
        assert_eq!(freshness(&h), Some((10, 50)));
        for (key, value) in [
            (CACHE_CONTROL, "no-store"),
            (VARY, "*"),
            (VARY, "Cookie"),
            (SET_COOKIE, "a=b"),
            (CACHE_CONTROL, "private"),
        ] {
            let mut x = h.clone();
            x.append(key, value.parse().unwrap());
            assert_eq!(freshness(&x), None);
        }
        h.insert(ETAG, "\"x\"".parse().unwrap());
        h.append(CACHE_CONTROL, "no-cache".parse().unwrap());
        assert_eq!(freshness(&h), Some((0, 50)));
    }
}
