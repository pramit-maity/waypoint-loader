use crate::{LoadError, Post, USER_AGENT, Url};
use bytes::{Buf, Bytes};
use http::{HeaderMap, StatusCode, Version, header};

use std::{sync::Arc, time::Duration};

pub(crate) struct Reply {
    pub status: StatusCode,
    pub version: Version,
    pub headers: HeaderMap,
    pub length: Option<u64>,
    pub(crate) body: Body,
}

pub(crate) enum Body {
    Tcp(reqwest::Response),
    Quic(Box<QuicBody>),
}

pub(crate) struct QuicBody {
    stream: h3::client::RequestStream<h3_quinn::BidiStream<Bytes>, Bytes>,
    _sender: h3::client::SendRequest<h3_quinn::OpenStreams, Bytes>,
    _driver: Driver,
    _endpoint: quinn::Endpoint,
}
struct Driver(tokio::task::JoinHandle<()>);
impl Drop for Driver {
    fn drop(&mut self) {
        self.0.abort();
    }
}

fn error(e: impl std::fmt::Display) -> LoadError {
    LoadError::Http3(e.to_string())
}

pub(crate) fn config() -> Result<Arc<rustls::ClientConfig>, LoadError> {
    Ok(Arc::new(crate::crypto::client(
        crate::crypto::roots()?,
        true,
    )?))
}
impl Reply {
    pub async fn tcp(
        client: &reqwest::Client,
        url: &Url,
        headers: HeaderMap,
        post: Option<&Post>,
    ) -> Result<Self, LoadError> {
        let request = if let Some(p) = post {
            client.post(url.clone()).body(p.data.clone())
        } else {
            client.get(url.clone())
        };
        let mut response = request.headers(headers).send().await?;
        Ok(Self {
            status: response.status(),
            version: response.version(),
            length: response.content_length(),
            headers: std::mem::take(response.headers_mut()),
            body: Body::Tcp(response),
        })
    }

    // Explicit direct HTTP/3. Never automatically retry a POST over another transport.
    pub async fn quic(
        tls: &rustls::ClientConfig,
        url: &Url,
        mut headers: HeaderMap,
        post: Option<&Post>,
    ) -> Result<Self, LoadError> {
        if url.scheme() != "https" {
            return Err(LoadError::Http3("HTTP/3 requires HTTPS".into()));
        }
        let host = url
            .host()
            .ok_or(crate::AddressError::MissingHost)?
            .to_string();
        let host = host.trim_start_matches('[').trim_end_matches(']');
        let port = url.port().unwrap_or(443);
        let crypto =
            quinn::crypto::rustls::QuicClientConfig::try_from(tls.clone()).map_err(error)?;
        let config = quinn::ClientConfig::new(Arc::new(crypto));
        let addresses = tokio::net::lookup_host((host, port)).await.map_err(error)?;
        let mut established = None;
        let mut last = "no usable addresses".to_string();
        for addr in addresses.take(6) {
            let local = if addr.is_ipv6() {
                std::net::SocketAddr::from(([0_u16; 8], 0))
            } else {
                std::net::SocketAddr::from(([0_u8; 4], 0))
            };
            let Ok(ep) = quinn::Endpoint::client(local) else {
                continue;
            };
            let connect = ep.connect_with(config.clone(), addr, host).map_err(error)?;
            match tokio::time::timeout(Duration::from_secs(5), connect).await {
                Ok(Ok(conn)) => {
                    established = Some((ep, conn));
                    break;
                }
                Ok(Err(e)) => last = e.to_string(),
                Err(_) => last = "QUIC handshake timed out".into(),
            }
        }
        let (ep, conn) = established.ok_or(LoadError::Http3(last))?;
        let (mut driver, mut sender) = h3::client::new(h3_quinn::Connection::new(conn))
            .await
            .map_err(error)?;
        let task = Driver(tokio::spawn(async move {
            let _ = driver.wait_idle().await;
        }));
        let method = if post.is_some() { "POST" } else { "GET" };
        let mut req = http::Request::builder()
            .method(method)
            .uri(url.as_str())
            .version(Version::HTTP_3)
            .body(())
            .map_err(error)?;
        headers.insert(
            header::USER_AGENT,
            header::HeaderValue::from_static(USER_AGENT),
        );
        if let Some(p) = post {
            headers.insert(header::CONTENT_LENGTH, p.data.len().into());
        }
        *req.headers_mut() = headers;
        let mut stream = sender.send_request(req).await.map_err(error)?;
        if let Some(p) = post
            && !p.data.is_empty()
        {
            stream.send_data(p.data.clone()).await.map_err(error)?;
        }
        stream.finish().await.map_err(error)?;
        let response = loop {
            let response = stream.recv_response().await.map_err(error)?;
            if !response.status().is_informational() {
                break response;
            }
        };
        let (parts, _) = response.into_parts();
        let length = parts
            .headers
            .get(header::CONTENT_LENGTH)
            .map(|v| v.to_str().map_err(error)?.parse::<u64>().map_err(error))
            .transpose()?;
        if parts.headers.get_all(header::CONTENT_LENGTH).iter().count() > 1 {
            return Err(error("ambiguous content length"));
        }
        Ok(Self {
            status: parts.status,
            version: Version::HTTP_3,
            headers: parts.headers,
            length,
            body: Body::Quic(Box::new(QuicBody {
                stream,
                _driver: task,
                _sender: sender,
                _endpoint: ep,
            })),
        })
    }
}
impl Body {
    pub async fn chunk(&mut self) -> Result<Option<Bytes>, LoadError> {
        match self {
            Body::Tcp(res) => Ok(res.chunk().await?),
            Body::Quic(q) => Ok(q
                .stream
                .recv_data()
                .await
                .map_err(error)?
                .map(|mut b| b.copy_to_bytes(b.remaining()))),
        }
    }
}
