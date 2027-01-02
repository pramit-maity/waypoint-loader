//! Asynchronous HTTP(S) requests for a browser. Reuse a Loader across navigations.
//!
//! ```no_run
//! # async fn example() -> Result<(), browser_loader::LoadError> {
//! use browser_loader::{Loader, resolve_link};
//! let loader = Loader::new()?;
//! let page = loader.get("example.com").await?;
//! let image_url = resolve_link(&page.final_url, "images/logo.png")?;
//! let image = loader.load(image_url).await?;
//! println!("{} bytes", image.body.len());
//! # Ok(()) }
//! ```

mod address;
mod cache;
mod crypto;
mod decode;
mod form;
#[cfg(test)]
mod quic;
mod session;
mod transport;

pub use address::{parse_url_reference, parse_web_address, resolve_web_link};
pub use cache::CacheStatus;
use cache::{Cache, Lookup};
pub use form::{Post, Upload};
use http::{
    Version,
    header::{COOKIE, SET_COOKIE},
};
use session::Jar;
use std::{
    io,
    path::Path,
    sync::{Arc, Mutex},
};
use tokio::io::AsyncWriteExt;
const USER_AGENT: &str = "Waypoint/0.6.0";

#[cfg(test)]
mod transport_tests;

pub use address::{AddressError, parse_address, resolve_link};
pub use url::Url;

use encoding_rs::{Encoding, UTF_8};
use reqwest::{
    Client, ClientBuilder, StatusCode,
    header::{CONTENT_TYPE, HeaderMap, LOCATION},
    redirect::Policy,
};
use std::{collections::HashSet, time::Duration};
use thiserror::Error;

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Limit on the decoded response, including when compressed or chunked.
    pub max_bytes: usize,
    pub max_redirects: usize,
    /// One deadline covers all redirects and the entire response body.
    pub timeout: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 16 * 1024 * 1024,
            max_redirects: 10,
            timeout: Duration::from_secs(30),
        }
    }
}

#[derive(Debug, Error)]
pub enum LoadError {
    #[error("Blocked subresource")]
    BlockedAsset,
    #[error("no trusted root certificates were loaded")]
    NoRoots,
    #[error("TLS configuration error: {0}")]
    TlsConfig(rustls::Error),
    #[error("file operation failed: {0}")]
    Io(#[from] io::Error),
    #[error("invalid browser-loader session file")]
    Session,
    #[error("invalid POST content type or multipart data")]
    InvalidPost,
    #[error("refusing to resend a POST body to a different origin")]
    CrossOriginPost,
    #[error("HTTP/3 failed: {0}")]
    Http3(String),
    #[error("unsupported or invalid HTTP content encoding")]
    Encoding,
    #[error("error decoding HTTP content: {0}")]
    Decode(#[source] io::Error),
    #[error("response size did not match Content-Length")]
    InvalidLength,
    #[error("download failed with HTTP {0}")]
    HttpStatus(StatusCode),
    #[error(transparent)]
    Address(#[from] AddressError),
    #[error("network or TLS error: {0}")]
    Network(#[source] reqwest::Error),
    #[error("the request timed out")]
    Timeout,
    #[error("redirect loop detected")]
    RedirectLoop,
    #[error("redirect limit exceeded")]
    TooManyRedirects,
    #[error("redirect location is invalid")]
    InvalidLocation,
    #[error("automatic redirect from HTTPS to insecure HTTP blocked")]
    Downgrade,
    #[error("response exceeds the {0}-byte limit")]
    TooLarge(usize),
}

impl From<reqwest::Error> for LoadError {
    fn from(error: reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout
        } else {
            Self::Network(error.without_url())
        }
    }
}

/// HTTP errors are responses too. A browser can display a server's own 404 page.
#[derive(Debug)]
pub struct Resource {
    pub version: Version,
    pub cache_status: CacheStatus,
    /// Decompressed byte count. When saving to disk, body stays empty.
    pub bytes_received: usize,
    pub final_url: Url,
    /// Previous URLs in order, excluding the final URL.
    pub redirected_from: Vec<Url>,
    pub status: StatusCode,
    pub headers: HeaderMap,
    /// The body after transport decompression, before character decoding.
    pub body: Vec<u8>,
}

impl Resource {
    pub fn content_type(&self) -> Option<mime::Mime> {
        self.headers.get(CONTENT_TYPE)?.to_str().ok()?.parse().ok()
    }

    /// For text resources only. Prefer a Unicode BOM, then HTTP charset, then UTF-8.
    /// HTML meta tags belong to the document parser.
    pub fn text(&self) -> std::borrow::Cow<'_, str> {
        let (encoding, skip) = Encoding::for_bom(&self.body).unwrap_or_else(|| {
            let encoding = self.content_type().and_then(|mime| {
                Encoding::for_label(mime.get_param(mime::CHARSET)?.as_str().as_bytes())
            });
            (encoding.unwrap_or(UTF_8), 0)
        });
        encoding.decode_without_bom_handling(&self.body[skip..]).0
    }
}

#[derive(Default)]
struct State {
    jar: Jar,
    cache: Cache,
}

#[derive(Clone)]
struct AssetPolicy {
    page: Url,
    accept: http::HeaderValue,
    allowed: fn(&Url, &Url) -> bool,
}
#[derive(Clone)]
pub struct Loader {
    asset: Option<AssetPolicy>,
    client: Client,
    limits: Limits,
    state: Arc<Mutex<State>>,
    quic: Option<Arc<rustls::ClientConfig>>,
    revalidate: bool,
    use_cache: bool,
    normalize: bool,
}
impl std::fmt::Debug for Loader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Loader")
            .field("limits", &self.limits)
            .field("http3", &self.quic.is_some())
            .finish_non_exhaustive()
    }
}

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

impl Loader {
    pub fn new() -> Result<Self, LoadError> {
        Self::with_limits(Limits::default())
    }
    pub fn with_limits(limits: Limits) -> Result<Self, LoadError> {
        Self::build(Client::builder(), limits)
    }
    fn build(builder: ClientBuilder, limits: Limits) -> Result<Self, LoadError> {
        Self::build_with_roots(builder, limits, crypto::roots()?)
    }
    fn build_with_roots(
        builder: ClientBuilder,
        limits: Limits,
        roots: rustls::RootCertStore,
    ) -> Result<Self, LoadError> {
        let client = builder
            .tls_backend_preconfigured(crypto::client(roots, false)?)
            .no_gzip()
            .no_brotli()
            .no_deflate()
            .no_zstd()
            .user_agent(USER_AGENT)
            .redirect(Policy::none())
            .connect_timeout(Duration::from_secs(10))
            .build()?;
        Ok(Self {
            client,
            limits,
            state: Arc::default(),
            quic: None,
            revalidate: false,
            use_cache: true,
            normalize: false,
            asset: None,
        })
    }
    /// Select direct HTTP/3 over QUIC. Requires HTTPS and direct UDP connectivity.
    pub fn with_http3(mut self) -> Result<Self, LoadError> {
        self.quic = Some(transport::config()?);
        Ok(self)
    }
    /// Refresh from the origin even when an intermediary has a fresh copy.
    pub fn with_revalidation(mut self, on: bool) -> Self {
        self.revalidate = on;
        self
    }
    pub fn with_cache(mut self, enable: bool) -> Self {
        self.use_cache = enable;
        self
    }
    pub fn with_web_urls(mut self, enable: bool) -> Self {
        self.normalize = enable;
        self
    }
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub fn document_cookies(&self, url: &Url) -> String {
        self.state().jar.visible(url)
    }
    pub fn store_document_cookies(&self, url: &Url, writes: &[String]) {
        if writes.is_empty() {
            return;
        }
        let mut state = self.state();
        for raw in writes.iter().take(32) {
            state.jar.document_write(url, raw)
        }
    }
    pub fn clear_cache(&self) {
        self.state().cache.clear();
    }
    pub fn clear_session(&self) {
        let mut state = self.state();
        state.jar = Jar::default();
        state.cache.clear();
    }
    /// Restore only a trusted session you previously saved. This is a blocking file operation.
    pub fn load_session(&self, path: impl AsRef<Path>) -> Result<(), LoadError> {
        let jar = Jar::read(path.as_ref())?;
        let mut state = self.state();
        state.jar = jar;
        state.cache.clear();
        Ok(())
    }
    /// Explicitly save unexpired cookies, including session cookies, in a private plaintext file.
    pub fn save_session(&self, path: impl AsRef<Path>) -> Result<(), LoadError> {
        let bytes = self.state().jar.encoded()?;
        Jar::write(path.as_ref(), &bytes)
    }
    /// Fetch an anonymous subresource using the same HTTP pool. The host
    /// validates every hop, including redirects, before any request is sent.
    pub async fn asset(
        &self,
        page: &Url,
        url: Url,
        accept: &str,
        limit: usize,
        allowed: fn(&Url, &Url) -> bool,
    ) -> Result<Resource, LoadError> {
        let mut request = self.clone().with_cache(false);
        request.limits.max_bytes = limit;
        request.asset = Some(AssetPolicy {
            page: page.clone(),
            accept: accept.parse().map_err(|_| LoadError::BlockedAsset)?,
            allowed,
        });
        request.load(url).await
    }
    pub async fn get(&self, input: &str) -> Result<Resource, LoadError> {
        self.request(input, None, None).await
    }
    pub async fn load(&self, url: Url) -> Result<Resource, LoadError> {
        self.start(url, None, None).await
    }
    pub async fn post_form(
        &self,
        input: &str,
        fields: &[(&str, &str)],
    ) -> Result<Resource, LoadError> {
        self.request(input, Some(Post::form(fields)), None).await
    }
    pub async fn post(&self, input: &str, body: Post) -> Result<Resource, LoadError> {
        self.request(input, Some(body), None).await
    }
    /// Stream to a new file. The memory limit is replaced by the given download limit.
    pub async fn download(
        &self,
        input: &str,
        path: impl AsRef<Path>,
        max_bytes: usize,
    ) -> Result<Resource, LoadError> {
        self.request(input, None, Some((path.as_ref(), max_bytes)))
            .await
    }

    /// A missing POST body selects GET. Specify a file and byte ceiling to stream the response.
    pub async fn request(
        &self,
        input: &str,
        post: Option<Post>,
        output: Option<(&Path, usize)>,
    ) -> Result<Resource, LoadError> {
        let url = if self.normalize {
            parse_web_address(input)?
        } else {
            parse_address(input)?
        };
        self.start(url, post, output).await
    }
    async fn start(
        &self,
        url: Url,
        post: Option<Post>,
        output: Option<(&Path, usize)>,
    ) -> Result<Resource, LoadError> {
        address::validate(&url)?;
        if let Some((path, _)) = output
            && path.try_exists()?
        {
            return Err(
                io::Error::new(io::ErrorKind::AlreadyExists, "output file already exists").into(),
            );
        }
        tokio::time::timeout(self.limits.timeout, self.fetch(url, post, output))
            .await
            .map_err(|_| LoadError::Timeout)?
    }

    async fn fetch(
        &self,
        mut url: Url,
        mut post: Option<Post>,
        output: Option<(&Path, usize)>,
    ) -> Result<Resource, LoadError> {
        let mut visited = HashSet::new();
        let mut redirected_from = Vec::new();
        let mut crossed_site = false;
        let quic = self.quic.is_some();
        let limit = output.map_or(self.limits.max_bytes, |(_, n)| n);
        loop {
            let mut key = url.clone();
            key.set_fragment(None);
            let mut headers = HeaderMap::new();
            headers.insert(
                http::header::ACCEPT_ENCODING,
                http::HeaderValue::from_static(decode::ACCEPT),
            );
            if self.revalidate {
                headers.insert(
                    http::header::CACHE_CONTROL,
                    http::HeaderValue::from_static("no-cache"),
                );
            }
            if let Some(policy) = &self.asset {
                if !(policy.allowed)(&policy.page, &url) {
                    return Err(LoadError::BlockedAsset);
                }
                headers.insert(http::header::ACCEPT, policy.accept.clone());
            }
            if let Some(p) = &post {
                headers.insert(CONTENT_TYPE, p.content_type.clone());
            }
            let (eligible, lookup, generation) = {
                let mut state = self.state();
                if self.asset.is_none()
                    && let Some(value) = state.jar.header(&key, crossed_site, post.is_some())
                {
                    headers.insert(COOKIE, value);
                }
                let eligible = !self.revalidate
                    && self.use_cache
                    && post.is_none()
                    && output.is_none()
                    && !headers.contains_key(COOKIE);
                let lookup = if eligible {
                    state.cache.lookup(&key, quic, &mut headers)
                } else {
                    Lookup::Miss
                };
                (eligible, lookup, state.cache.generation)
            };
            // A cookie-setting redirect can legitimately return to the same URL.
            // Keep the independent redirect limit even when a site rotates its cookies.
            if !visited.insert((post.is_some(), key.clone(), headers.get(COOKIE).cloned())) {
                return Err(LoadError::RedirectLoop);
            }
            if let Lookup::Fresh(entry) = lookup {
                return Ok(Resource {
                    final_url: url,
                    redirected_from,
                    status: StatusCode::OK,
                    version: entry.version,
                    cache_status: CacheStatus::Hit,
                    headers: entry.headers,
                    bytes_received: entry.body.len(),
                    body: entry.body,
                });
            }
            let mut reply = if let Some(tls) = &self.quic {
                transport::Reply::quic(tls, &key, headers, post.as_ref()).await?
            } else {
                transport::Reply::tcp(&self.client, &key, headers, post.as_ref()).await?
            };
            let status = reply.status;
            if self.asset.is_none() && reply.headers.contains_key(SET_COOKIE)
                || (post.is_some() && (status.is_success() || status.is_redirection()))
            {
                let mut state = self.state();
                state.jar.receive(&key, &reply.headers);
                state.cache.clear();
            }
            if status == StatusCode::NOT_MODIFIED
                && let Lookup::Validate(mut cached) = lookup
            {
                cached.apply_304(&reply.headers);
                self.state().cache.store(
                    key,
                    quic,
                    reply.version,
                    &cached.headers,
                    &cached.body,
                    generation,
                );
                return Ok(Resource {
                    final_url: url,
                    redirected_from,
                    status: StatusCode::OK,
                    version: reply.version,
                    cache_status: CacheStatus::Revalidated,
                    headers: cached.headers,
                    bytes_received: cached.body.len(),
                    body: cached.body,
                });
            }
            if matches!(status.as_u16(), 301 | 302 | 303 | 307 | 308)
                && let Some(loc) = reply.headers.get(LOCATION)
            {
                if reply.headers.get_all(LOCATION).iter().nth(1).is_some() {
                    return Err(LoadError::InvalidLocation);
                }
                if redirected_from.len() >= self.limits.max_redirects {
                    return Err(LoadError::TooManyRedirects);
                }
                let location =
                    std::str::from_utf8(loc.as_bytes()).map_err(|_| LoadError::InvalidLocation)?;
                let mut next = if self.normalize {
                    resolve_web_link(&url, location)?
                } else {
                    resolve_link(&url, location)?
                };
                if url.scheme() == "https" && next.scheme() == "http" {
                    return Err(LoadError::Downgrade);
                }
                if matches!(status.as_u16(), 301..=303) {
                    post = None;
                }
                if post.is_some() && url.origin() != next.origin() {
                    return Err(LoadError::CrossOriginPost);
                }
                crossed_site |= !session::same_site(&url, &next);
                if next.fragment().is_none() {
                    next.set_fragment(url.fragment());
                }
                redirected_from.push(url);
                url = next;
                continue;
            }
            if output.is_some() && !status.is_success() {
                return Err(LoadError::HttpStatus(status));
            }
            let mut stream =
                decode::Stream::open(reply.body, &mut reply.headers, &mut reply.length, status)
                    .await?;
            if reply.length.is_some_and(|n| n > limit as u64) {
                return Err(LoadError::TooLarge(limit));
            }
            let mut body = Vec::new();
            let mut disk = if let Some((path, _)) = output {
                let (file, temp) = tempfile::NamedTempFile::new_in(parent(path))?.into_parts();
                Some((
                    tokio::io::BufWriter::with_capacity(
                        128 * 1024,
                        tokio::fs::File::from_std(file),
                    ),
                    temp,
                    path,
                ))
            } else {
                None
            };
            let mut received = 0;
            while let Some(chunk) = stream.chunk().await? {
                if chunk.len() > limit - received {
                    return Err(LoadError::TooLarge(limit));
                }
                received += chunk.len();
                if let Some((file, _, _)) = &mut disk {
                    file.write_all(&chunk).await?;
                } else {
                    body.extend_from_slice(&chunk);
                }
            }
            if reply.length.is_some_and(|n| n != received as u64)
                && status != StatusCode::NOT_MODIFIED
            {
                return Err(LoadError::InvalidLength);
            }
            if let Some((mut file, temp, path)) = disk {
                file.flush().await?;
                file.get_ref().sync_all().await?;
                drop(file);
                temp.persist_noclobber(path).map_err(|e| e.error)?;
            }
            if eligible && status == StatusCode::OK {
                self.state().cache.store(
                    key,
                    quic,
                    reply.version,
                    &reply.headers,
                    &body,
                    generation,
                );
            }
            return Ok(Resource {
                final_url: url,
                redirected_from,
                status,
                version: reply.version,
                headers: reply.headers,
                cache_status: if eligible {
                    CacheStatus::Miss
                } else {
                    CacheStatus::Bypass
                },
                bytes_received: received,
                body,
            });
        }
    }
}
