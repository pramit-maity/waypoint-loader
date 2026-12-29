//! Real TCP exchanges on loopback. No public sites or machine trust-store changes.
use super::*;
use flate2::{Compression, write::GzEncoder};
use std::{io::Write, sync::Arc};
use tokio::{
    io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader},
    net::TcpListener,
    task::JoinHandle,
};
use tokio_rustls::{
    TlsAcceptor,
    rustls::{ServerConfig, pki_types::PrivatePkcs8KeyDer},
};

fn loader(limits: Limits) -> Loader {
    Loader::build(Client::builder().no_proxy(), limits).unwrap()
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(socket: S, reply: &[u8]) -> String {
    let mut socket = BufReader::new(socket);
    let mut line = String::new();
    socket.read_line(&mut line).await.unwrap();
    loop {
        let mut header = String::new();
        let n = socket.read_line(&mut header).await.unwrap();
        if n == 0 || header == "\r\n" {
            break;
        }
    }
    socket.write_all(reply).await.unwrap();
    let _ = socket.shutdown().await;
    line
}

async fn http(replies: Vec<Vec<u8>>) -> (String, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let mut requests = vec![];
        for reply in replies {
            let (socket, _) = listener.accept().await.unwrap();
            requests.push(exchange(socket, &reply).await);
        }
        requests
    });
    (address, server)
}

fn response(code: &str, headers: &str, body: &[u8]) -> Vec<u8> {
    let mut bytes = format!("HTTP/1.1 {code}\r\nConnection: close\r\n{headers}\r\n").into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

fn redirect(code: u16, to: &str) -> Vec<u8> {
    response(
        &format!("{code} Redirect"),
        &format!("Location: {to}\r\n"),
        b"",
    )
}

#[tokio::test]
async fn follows_all_get_redirects_and_keeps_fragments_off_the_wire() {
    let (base, server) = http(vec![
        redirect(301, "../next"),
        redirect(302, "?x=1"),
        redirect(303, "/third"),
        redirect(307, "/fourth#new"),
        redirect(308, "/end?q=42"),
        response("200 OK", "Content-Type: text/html\r\n", b"<p>Hello</p>"),
    ])
    .await;
    let page = loader(Limits::default())
        .get(&format!("{base}/a/b#old"))
        .await
        .unwrap();
    assert_eq!(page.final_url.as_str(), format!("{base}/end?q=42#new"));
    assert_eq!(page.redirected_from.len(), 5);
    assert_eq!(page.redirected_from[1].fragment(), Some("old"));
    assert_eq!(page.text(), "<p>Hello</p>");
    assert_eq!(page.content_type().unwrap(), mime::TEXT_HTML);
    let requests = server.await.unwrap();
    assert_eq!(requests[0], "GET /a/b HTTP/1.1\r\n");
    assert_eq!(requests[2], "GET /next?x=1 HTTP/1.1\r\n");
    assert_eq!(requests[5], "GET /end?q=42 HTTP/1.1\r\n");
    assert!(requests.iter().all(|request| !request.contains('#')));
}

#[tokio::test]
async fn detects_fragment_only_loops_and_redirect_limit() {
    let (base, _) = http(vec![redirect(302, "#other")]).await;
    assert!(matches!(
        loader(Limits::default()).get(&base).await,
        Err(LoadError::RedirectLoop)
    ));
    let (base, _) = http(vec![redirect(301, "/b"), redirect(301, "/c")]).await;
    let limits = Limits {
        max_redirects: 1,
        ..Default::default()
    };
    assert!(matches!(
        loader(limits).get(&base).await,
        Err(LoadError::TooManyRedirects)
    ));
}

#[tokio::test]
async fn validates_targets_before_following_redirects() {
    for to in ["file:///test", "//user:pw@127.0.0.1/", "javascript:void(0)"] {
        let (base, _) = http(vec![redirect(302, to)]).await;
        assert!(matches!(
            loader(Limits::default()).get(&base).await,
            Err(LoadError::Address(_))
        ));
    }
    let file = Url::parse("file:///test").unwrap();
    assert!(matches!(
        loader(Limits::default()).load(file).await,
        Err(LoadError::Address(_))
    ));
}

#[tokio::test]
async fn rejects_ambiguous_locations_and_keeps_redirects_without_a_target() {
    let (base, _) = http(vec![
        response("302 Found", "Location: /one\r\nLocation: /two\r\n", b""),
        response("302 Found", "", b"no target"),
    ])
    .await;
    let client = loader(Limits::default());
    assert!(matches!(
        client.get(&base).await,
        Err(LoadError::InvalidLocation)
    ));
    let page = client.get(&base).await.unwrap();
    assert_eq!(page.status, StatusCode::FOUND);
    assert_eq!(page.body, b"no target");
}

#[tokio::test]
async fn returns_non_success_status_body_and_charset() {
    let (base, _) = http(vec![response(
        "404 Not Found",
        "Content-Type: text/html; charset=windows-1252\r\nX-Test: value\r\n",
        b"caf\xe9",
    )])
    .await;
    let page = loader(Limits::default()).get(&base).await.unwrap();
    assert_eq!(page.status, StatusCode::NOT_FOUND);
    assert_eq!(page.headers["x-test"], "value");
    assert_eq!(page.body, b"caf\xe9");
    assert_eq!(page.text(), "café");
}

#[tokio::test]
async fn bom_takes_priority_over_http_charset() {
    let (base, _) = http(vec![response(
        "200 OK",
        "Content-Type: text/plain; charset=windows-1252\r\n",
        "\u{feff}বাংলা".as_bytes(),
    )])
    .await;
    assert_eq!(
        loader(Limits::default()).get(&base).await.unwrap().text(),
        "বাংলা"
    );
}

#[tokio::test]
async fn preserves_binary_bytes_at_exact_limit() {
    let (base, _) = http(vec![response(
        "200 OK",
        "Content-Length: 4\r\n",
        &[0, 255, 128, 0],
    )])
    .await;
    let limits = Limits {
        max_bytes: 4,
        ..Default::default()
    };
    assert_eq!(
        loader(limits).get(&base).await.unwrap().body,
        [0, 255, 128, 0]
    );
}

#[tokio::test]
async fn enforces_limit_with_or_without_content_length() {
    let limits = Limits {
        max_bytes: 4,
        ..Default::default()
    };
    for reply in [
        response("200 OK", "Content-Length: 5\r\n", b"12345"),
        response(
            "200 OK",
            "Transfer-Encoding: chunked\r\n",
            b"3\r\n123\r\n2\r\n45\r\n0\r\n\r\n",
        ),
        response("200 OK", "", b"12345"),
    ] {
        let (base, _) = http(vec![reply]).await;
        assert!(matches!(
            loader(limits).get(&base).await,
            Err(LoadError::TooLarge(4))
        ));
    }
}

#[tokio::test]
async fn decompresses_gzip_and_caps_decoded_size() {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(&[b'a'; 2000]).unwrap();
    let compressed = gzip.finish().unwrap();
    assert!(compressed.len() < 100);
    let reply = response("200 OK", "Content-Encoding: gzip\r\n", &compressed);
    let (base, _) = http(vec![reply.clone(), reply]).await;
    let page = loader(Limits::default()).get(&base).await.unwrap();
    assert_eq!(page.body, [b'a'; 2000]);
    let limits = Limits {
        max_bytes: 100,
        ..Default::default()
    };
    assert!(matches!(
        loader(limits).get(&base).await,
        Err(LoadError::TooLarge(100))
    ));
}

#[tokio::test]
async fn fails_on_truncated_body() {
    let (base, _) = http(vec![response("200 OK", "Content-Length: 99\r\n", b"short")]).await;
    assert!(matches!(
        loader(Limits::default()).get(&base).await,
        Err(LoadError::Network(_))
    ));
}

#[tokio::test]
async fn deadline_covers_a_stalled_body() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nwait")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let limits = Limits {
        timeout: Duration::from_millis(250),
        ..Default::default()
    };
    assert!(matches!(
        loader(limits).get(&address).await,
        Err(LoadError::Timeout)
    ));
    server.abort();
}

// These self-signed fixtures are public, used only in this local test module.
pub(crate) fn fixture(
    name: &str,
) -> (
    rustls::pki_types::CertificateDer<'static>,
    PrivatePkcs8KeyDer<'static>,
) {
    let der: &[u8] = match name {
        "127.0.0.1" => include_bytes!("../tests/fixtures/local.der"),
        "other.example" => include_bytes!("../tests/fixtures/other.der"),
        _ => unreachable!(),
    };
    (
        der.to_vec().into(),
        PrivatePkcs8KeyDer::from(include_bytes!("../tests/fixtures/local-test-key.der").to_vec()),
    )
}
async fn https(reply: Vec<u8>, name: &str) -> (String, rustls::pki_types::CertificateDer<'static>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("https://{}", listener.local_addr().unwrap());
    let (cert, key) = fixture(name);
    let trust = cert.clone();
    let config = ServerConfig::builder_with_provider(Arc::new(crypto::provider(false)))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())
        .unwrap();
    let tls = TlsAcceptor::from(Arc::new(config));
    tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        if let Ok(stream) = tls.accept(socket).await {
            exchange(stream, &reply).await;
        }
    });
    (address, trust)
}

fn trust_for_test(cert: rustls::pki_types::CertificateDer<'static>) -> Loader {
    let mut roots = rustls::RootCertStore::empty();
    roots.add(cert).unwrap();
    Loader::build_with_roots(Client::builder().no_proxy(), Limits::default(), roots).unwrap()
}

#[tokio::test]
async fn loads_https_with_explicit_test_trust() {
    let (base, cert) = https(response("200 OK", "", b"secure"), "127.0.0.1").await;
    assert_eq!(
        trust_for_test(cert).get(&base).await.unwrap().body,
        b"secure"
    );
}

#[tokio::test]
async fn rejects_untrusted_certificates() {
    let (base, _) = https(response("200 OK", "", b"reject"), "127.0.0.1").await;
    assert!(matches!(
        loader(Limits::default()).get(&base).await,
        Err(LoadError::Network(_))
    ));
}

#[tokio::test]
async fn rejects_a_trusted_certificate_for_another_hostname() {
    let (base, cert) = https(response("200 OK", "", b"reject"), "other.example").await;
    assert!(matches!(
        trust_for_test(cert).get(&base).await,
        Err(LoadError::Network(_))
    ));
}

#[tokio::test]
async fn rejects_https_to_http_redirects() {
    let (base, cert) = https(redirect(302, "http://127.0.0.1/"), "127.0.0.1").await;
    assert!(matches!(
        trust_for_test(cert).get(&base).await,
        Err(LoadError::Downgrade)
    ));
}

#[tokio::test]
async fn http3_tls_roundtrip_get_and_post() {
    use bytes::{Buf, Bytes};
    use quinn::crypto::rustls::QuicServerConfig;
    let (der, key) = fixture("127.0.0.1");
    let mut tls = ServerConfig::builder_with_provider(Arc::new(crypto::provider(true)))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![der.clone()], key.into())
        .unwrap();
    tls.alpn_protocols = vec![b"h3".to_vec()];
    let config =
        quinn::ServerConfig::with_crypto(Arc::new(QuicServerConfig::try_from(tls).unwrap()));
    let server = quinn::Endpoint::server(config, "127.0.0.1:0".parse().unwrap()).unwrap();
    let url = format!("https://{}/index?test=1#part", server.local_addr().unwrap());
    let handle = tokio::spawn(async move {
        // First handshake must fail: the certificate is not in the system store.
        assert!(server.accept().await.unwrap().await.is_err());
        for method in ["GET", "POST"] {
            let connection = server.accept().await.unwrap().await.unwrap();
            let mut h3 = h3::server::Connection::new(h3_quinn::Connection::new(connection))
                .await
                .unwrap();
            let (request, mut stream) = h3
                .accept()
                .await
                .unwrap()
                .unwrap()
                .resolve_request()
                .await
                .unwrap();
            assert_eq!(request.method(), method);
            assert_eq!(request.uri().path_and_query().unwrap(), "/index?test=1");
            let mut body = Vec::new();
            while let Some(mut chunk) = stream.recv_data().await.unwrap() {
                body.extend_from_slice(&chunk.copy_to_bytes(chunk.remaining()));
            }
            if method == "POST" {
                assert_eq!(body, b"topic=rust+browser");
            } else {
                assert!(body.is_empty());
            }
            stream
                .send_response(
                    http::Response::builder()
                        .header("content-length", "7")
                        .body(())
                        .unwrap(),
                )
                .await
                .unwrap();
            stream
                .send_data(Bytes::from_static(b"quic ok"))
                .await
                .unwrap();
            stream.finish().await.unwrap();
            let _ = tokio::time::timeout(Duration::from_secs(2), h3.accept()).await;
        }
    });
    let mut client = loader(Limits {
        timeout: Duration::from_secs(6),
        ..Default::default()
    })
    .with_http3()
    .unwrap();
    assert!(matches!(client.get(&url).await, Err(LoadError::Http3(_))));
    let mut roots = rustls::RootCertStore::empty();
    roots.add(der).unwrap();
    client.quic = Some(Arc::new(crypto::client(roots, true).unwrap()));
    let get = client.get(&url).await.unwrap();
    assert_eq!(get.body, b"quic ok");
    assert_eq!(get.version, Version::HTTP_3);
    let page = client
        .post_form(&url, &[("topic", "rust browser")])
        .await
        .unwrap();
    assert_eq!(page.version, Version::HTTP_3);
    assert_eq!(page.body, b"quic ok");
    handle.await.unwrap()
}

#[tokio::test]
async fn explicit_quic_does_not_use_cleartext() {
    let client = loader(Limits::default()).with_http3().unwrap();
    assert!(matches!(
        client.get("http://127.0.0.1/").await,
        Err(LoadError::Http3(_))
    ));
}

#[tokio::test]
async fn streaming_above_16_mib_and_no_overwrite() {
    let payload = vec![73u8; 16 * 1024 * 1024 + 1234];
    let (url, s) = http(vec![response("200 OK", "", &payload)]).await;
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("large.bin");
    let client = loader(Limits::default());
    let r = client.download(&url, &file, payload.len()).await.unwrap();
    assert!(r.body.is_empty());
    assert_eq!(r.bytes_received, payload.len());
    assert_eq!(std::fs::read(&file).unwrap(), payload);
    s.await.unwrap();
    assert!(
        matches!(client.download(&url,&file,payload.len()).await,Err(LoadError::Io(e)) if e.kind()==io::ErrorKind::AlreadyExists)
    );
}

#[tokio::test]
async fn download_failure_leaves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    for reply in [
        response("200 OK", "Content-Length: 20\r\n", b"short"),
        response("200 OK", "Content-Length: 5\r\n", b"cut"),
        response("200 OK", "", b"123456"),
        response("404 Not Found", "", b"oops"),
    ] {
        let (url, _) = http(vec![reply]).await;
        let r = loader(Limits::default())
            .download(&url, dir.path().join("file"), 5)
            .await;
        assert!(r.is_err());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }
}

fn encoded_response(coding: &str, data: &[u8]) -> Vec<u8> {
    response(
        "200 OK",
        &format!(
            "Content-Length: {}\r\nContent-Encoding: {coding}\r\n",
            data.len()
        ),
        data,
    )
}
fn gzip(data: &[u8]) -> Vec<u8> {
    let mut g = GzEncoder::new(Vec::new(), Compression::default());
    g.write_all(data).unwrap();
    g.finish().unwrap()
}

#[tokio::test]
async fn concatenated_gzip_keeps_all_members_in_memory_and_on_disk() {
    let mut block = b"Testing byte preservation.".to_vec();
    block.extend(0..=255u8);
    let data = block.repeat(100);
    let packed = [gzip(&data[..555]), gzip(&data[555..])].concat();
    let msg = encoded_response("GZip", &packed);
    let (url, _) = http(vec![msg.clone(), msg]).await;
    let client = loader(Limits::default());
    let r = client.get(&url).await.unwrap();
    assert_eq!(r.body, data);
    assert!(!r.headers.contains_key("content-encoding"));
    assert!(!r.headers.contains_key("content-length"));
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("all.bin");
    let r = client.download(&url, &path, data.len()).await.unwrap();
    assert_eq!(r.bytes_received, 28200);
    assert_eq!(std::fs::read(path).unwrap(), data);
}

#[tokio::test]
async fn incomplete_second_member_never_publishes_a_file() {
    let mut broken = [gzip(&[4; 100000]), gzip(b"truncated")].concat();
    broken.pop();
    let (url, _) = http(vec![encoded_response("gzip", &broken)]).await;
    let dir = tempfile::tempdir().unwrap();
    let fail = loader(Limits::default())
        .download(&url, &dir.path().join("bad"), 200000)
        .await;
    assert!(matches!(fail, Err(LoadError::Decode(_))));
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

#[tokio::test]
async fn stacked_codings_and_raw_deflate() {
    use flate2::write::{DeflateEncoder, ZlibEncoder};
    let data = b"stacked content".repeat(10000);
    let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
    z.write_all(&gzip(&data)).unwrap();
    let z = z.finish().unwrap();
    let mut raw = DeflateEncoder::new(Vec::new(), Compression::default());
    raw.write_all(&data).unwrap();
    let raw = raw.finish().unwrap();
    let (url, _) = http(vec![
        encoded_response("GZIP, deflate", &z),
        encoded_response("gzip\r\nContent-Encoding: Deflate", &z),
        encoded_response("deflate", &raw),
        encoded_response("deflate", &raw[..raw.len() - 1]),
        encoded_response("deflate", &z[..z.len() - 1]),
    ])
    .await;
    let client = loader(Limits::default());
    for _ in 0..3 {
        assert_eq!(client.get(&url).await.unwrap().body, data);
    }
    for _ in 0..2 {
        assert!(matches!(client.get(&url).await, Err(LoadError::Decode(_))));
    }
}

#[tokio::test]
async fn zstd_multiple_frames_and_missing_tail() {
    use ruzstd::encoding::{CompressionLevel, compress_to_vec};
    let a = compress_to_vec(&b"hello "[..], CompressionLevel::Uncompressed);
    let b = compress_to_vec(&b"world"[..], CompressionLevel::Uncompressed);
    let frames = [a, b].concat();
    let (url, _) = http(vec![
        encoded_response("Zstd", &frames),
        encoded_response("zstd", &frames[..frames.len() - 1]),
    ])
    .await;
    let client = loader(Limits::default());
    assert_eq!(client.get(&url).await.unwrap().body, b"hello world");
    assert!(matches!(client.get(&url).await, Err(LoadError::Decode(_))));
}

#[tokio::test]
async fn unsupported_or_excessive_content_layers_return_errors() {
    let (url, _) = http(vec![
        encoded_response("made-up", b"not text"),
        encoded_response("gzip, gzip, gzip, gzip, gzip", b"too many"),
    ])
    .await;
    for _ in 0..2 {
        assert!(matches!(
            loader(Limits::default()).get(&url).await,
            Err(LoadError::Encoding)
        ));
    }
}

#[tokio::test]
async fn unchanged_cookie_loop_is_still_rejected() {
    let same = response(
        "302 Found",
        "Location: /\r\nSet-Cookie: pass=1; Path=/\r\n",
        b"",
    );
    let (url, _) = http(vec![same.clone(), same]).await;
    assert!(matches!(
        loader(Limits::default()).get(&url).await,
        Err(LoadError::RedirectLoop)
    ));
}

#[tokio::test]
async fn decoded_size_across_gzip_members_is_bounded() {
    let g = gzip(&[0; 32768]);
    let (url, _) = http(vec![encoded_response("gzip", &g.repeat(5))]).await;
    let client = loader(Limits {
        max_bytes: 65536,
        ..Default::default()
    });
    assert!(matches!(
        client.get(&url).await,
        Err(LoadError::TooLarge(65536))
    ));
}

#[tokio::test]
async fn deadline_cancels_stalled_compressed_download() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.unwrap();
        socket
            .write_all(
                b"HTTP/1.1 200 OK\r\nContent-Encoding: gzip\r\nContent-Length: 99\r\n\r\n\x1f\x8b",
            )
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_secs(5)).await;
    });
    let client = loader(Limits {
        timeout: Duration::from_millis(180),
        ..Default::default()
    });
    assert!(matches!(client.get(&url).await, Err(LoadError::Timeout)));
    server.abort();
}

// Use a stock AWS-LC peer constrained to one cipher so a successful handshake
// cannot hide a broken path behind a different cipher preference.
async fn check_tcp_cipher(suite: rustls::SupportedCipherSuite) {
    let (cert, key) = fixture("127.0.0.1");
    let loader = trust_for_test(cert.clone());
    let mut peer = rustls::crypto::aws_lc_rs::default_provider();
    peer.cipher_suites = vec![suite];
    let config = ServerConfig::builder_with_provider(Arc::new(peer))
        .with_protocol_versions(&[suite.version()])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert], key.into())
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("https://{}/cipher", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let stream = TlsAcceptor::from(Arc::new(config))
            .accept(socket)
            .await
            .unwrap();
        assert_eq!(
            stream
                .get_ref()
                .1
                .negotiated_cipher_suite()
                .unwrap()
                .suite(),
            suite.suite()
        );
        exchange(stream, &response("200 OK", "", b"cipher verified")).await
    });
    assert_eq!(loader.get(&address).await.unwrap().body, b"cipher verified");
    assert_eq!(server.await.unwrap(), "GET /cipher HTTP/1.1\r\n");
}

#[tokio::test]
async fn rustcrypto_chacha_interoperates_with_aws_lc_peer() {
    use rustls::crypto::aws_lc_rs::cipher_suite::*;
    check_tcp_cipher(TLS13_CHACHA20_POLY1305_SHA256).await;
    check_tcp_cipher(TLS_ECDHE_ECDSA_WITH_CHACHA20_POLY1305_SHA256).await;
}

#[tokio::test]
async fn native_aes_interoperates_with_aws_lc_peer() {
    use rustls::crypto::aws_lc_rs::cipher_suite::*;
    check_tcp_cipher(TLS13_AES_128_GCM_SHA256).await;
    check_tcp_cipher(TLS13_AES_256_GCM_SHA384).await;
    check_tcp_cipher(TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256).await;
    check_tcp_cipher(TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384).await;
}
