# Browser Loader 0.5.0 · RustCrypto and AWS-LC

**Development build.** The [rustls-rustcrypto maintainers](https://github.com/RustCrypto/rustls-rustcrypto) advise against production use. Combining it with AWS-LC does not certify the resulting provider. Use public test pages and dummy data. Keep passwords and sensitive sessions out of this build.

This standalone Rust library and Windows x64 program fetch HTTP and HTTPS resources. The HTML parser and CSS engine remain separate. The previous 0.4.0 project is unchanged.

## How the two providers work together

The Rust loader uses explicit rustls configurations for TCP and QUIC. AWS-LC provides native C and assembly code through aws-lc-rs and aws-lc-sys. Cargo downloads those sources when building. The Windows executable already includes the native cryptography library.

| Operation | Implementation |
| --- | --- |
| HTTP, URL handling, cookies, cache, downloads and TLS protocol | Rust |
| TLS 1.2 and 1.3 over TCP, ChaCha20-Poly1305 suites | RustCrypto |
| TLS 1.2 and 1.3 over TCP, AES-GCM suites | AWS-LC |
| Key exchange and certificate signature verification, including P-521 | AWS-LC through rustls and WebPKI |
| Random bytes requested via the rustls provider interface | RustCrypto using the operating system |
| HTTP/3 TLS suites, packet protection, header protection and Retry | AWS-LC through rustls and Quinn |

The peer and client negotiate one whole suite for each connection. There is no second encryption layer. The loader keeps AWS-LC's suite order. It never retries a failed certificate check with a different provider. Both transports use native trust anchors and verify the server name. HTTP/3 supports AES-128-GCM, AES-256-GCM and ChaCha20-Poly1305. The loader uses no process-wide provider override.

## Try it in Windows PowerShell

Extract the ZIP. Open PowerShell in the directory containing webload.exe. No Rust installation is needed to run the bundled executable.

~~~powershell
.\webload.exe --help
.\webload.exe https://example.com --repeat 2
.\webload.exe https://example.com --output page.html
~~~

The second command prints the final response body once. Both requests report the protocol, HTTP status, final address, decoded size, redirects and cache outcome on standard error. A repeat can be a Hit, Revalidated, Miss or Bypass depending on the response and the session. The third command saves a fresh file. Existing files are never replaced by a download.

### Images and larger files

~~~powershell
.\webload.exe "https://www.rust-lang.org/logos/rust-logo-128x128.png" --output logo.png
~~~

Use --output for byte-preserving downloads. The loader writes chunks to a temporary file beside the destination and publishes the completed file only on success. The Windows x64 CLI defaults to a 4 GiB download limit and a 30-minute total deadline. To change those limits, add arguments such as --max-bytes 8589934592 --timeout 3600. The default in-memory response limit is 16 MiB with a 30-second deadline. Both size checks apply after decompression. The loader follows up to ten redirects.

### Cookies and saved sessions

Cookies live in each Loader and its clones. Separate CLI processes start fresh unless you choose a session file. These commands demonstrate reusing a file. The site decides whether to set any cookies.

~~~powershell
$session = Join-Path $env:LOCALAPPDATA "webload-demo-session.json"
.\webload.exe https://example.com --session $session
.\webload.exe https://example.com --session $session
~~~

**Keep session files private.** This opt-in file contains plaintext cookies, including unexpired session cookies that can grant account access. Only load trusted files you saved yourself. Use a separate file for each profile, with one writer at a time. Delete the file when finished. This tool does not import any installed browser's cookies. Avoid using real accounts while developing this prototype.

The jar handles domain and path matching, expiry, deletion, Secure, HttpOnly and public suffix filtering. It applies SameSite checks on top-level redirect chains. It does not yet have embedded document context or partitioned cookies.

### Submit data to your own test endpoint

Replace the sample localhost endpoint with a test server that accepts POST. These examples send data. Use dummy values and non-sensitive files. A local server is not bundled.

~~~powershell
$endpoint = "http://127.0.0.1:8080/submit"
.\webload.exe $endpoint --form "topic=rust browser" --form "lang=en"
.\webload.exe $endpoint --data "hello" --content-type text/plain
.\webload.exe $endpoint --data-file sample.json --content-type application/json
.\webload.exe $endpoint --form "title=demo" --upload "attachment=sample.txt"
~~~

Repeated --form arguments send URL-encoded fields. Adding --upload creates a multipart form. The CLI buffers at most 32 MiB of uploaded files per request. Use --data-file - to supply raw bytes on stdin. Avoid secrets in arguments, query strings and logs. POST changes to GET on 301, 302 or 303. Same-origin 307 and 308 preserve the body. A body is never replayed to another origin. HTTPS downgrades and URLs containing credentials are rejected.

### Protocols and cache

- Normal mode uses HTTP/1.1 or HTTP/2, system proxy settings, certificate verification, gzip, Brotli, deflate and Zstandard.
- Add --http3 to explicitly contact an HTTPS server supporting HTTP/3 on that port. This uses direct QUIC over UDP with TLS 1.3 and the same streaming content decoders. It bypasses proxy settings. Use it only on networks permitting direct connections. There is no automatic discovery or fallback. If a GET fails because UDP is unavailable, omit --http3. Never blindly repeat a POST.
- Add --web-url for browser-style slash normalization. The original strict parsing API is still the default. Both modes reject embedded control characters and URL credentials.
- The private memory cache holds up to 128 entries, 4 MiB per body and 32 MiB of bodies in total. It can use max-age, Expires, Age, ETag and Last-Modified. It skips cookie-bearing requests, Set-Cookie responses, private or no-store responses, unsupported Vary fields, POST and streaming downloads. It clears on cookie updates and successful submissions. Use --no-cache to disable reuse. Cache contents never go into the session file.

### Limits of content decoding

The loader accepts up to four content coding layers and an 8 MiB Zstandard window. It does not load external compression dictionaries. Deflate uses the two-byte zlib header to select a decoder. Unusual raw streams can resemble a valid zlib header. Encoded downloads use bounded queues, with up to eight active decoding workers per process. The user-specified byte limit applies to the final decoded content. The cache holds decoded bytes. The loader removes the original Content-Length and Content-Encoding headers after decoding.

## Embed in a Rust application

Place the extracted project next to your Cargo app. Merge the following dependencies into the app manifest. No local crate patches are needed. Remove obsolete overrides for quinn-proto, rustls-webpki, cmov and zeroize if they were added only for the previous loader version.

~~~toml
[dependencies]
browser-loader = { path = "../browser-loader-hybrid" }
tokio = { version = "1", features = ["macros", "rt"] }
~~~

~~~rust
use browser_loader::{Loader, LoadError};

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), LoadError> {
    let loader = Loader::new()?.with_web_urls(true);
    let page = loader.get("https://example.com/").await?;
    println!("{:?} {} {}", page.version, page.status, page.bytes_received);
    println!("{}", page.text());
    Ok(())
}
~~~

Use one Loader for each profile. Clones share cookies, cache and the HTTP/1.1 and HTTP/2 connection pool. Use post_form, post with Post::raw or Post::multipart, or download with an explicit file limit. The library's Limits.timeout covers downloads too. Select a longer timeout with Loader::with_limits for large files. Download results have an empty body and a populated bytes_received field. In-memory responses preserve HTTP error bodies for callers. The CLI and file downloads treat unsuccessful HTTP statuses as errors.

### Inspect links without sending a request

~~~rust
use browser_loader::{Url, parse_url_reference};

let base = Url::parse("https://example.org/a/").unwrap();
let parsed = parse_url_reference(Some(&base), "../image.png").unwrap();
assert_eq!(parsed.as_str(), "https://example.org/image.png");
~~~

Use this function in a document parser when inspecting a link. It can normalize whitespace or return a URL containing credentials. Avoid logging its results. For network requests, supply the original address to Loader::get so it can reject control characters and credentials before normalization. Supplying a pre-parsed URL cannot recover discarded whitespace. The CLI never sends a request for addresses that fail these policy checks.

This component has no scripting, HTML parsing, rendering, CORS enforcement or full browser isolation.

## Dependency checks

The integration lives in src/crypto.rs. Quinn now supplies its standard endpoint and QUIC implementation. The local QUIC module is compiled only for RFC test vectors. The p521 crate is a test dependency that signs test messages for verification by the selected provider.

The unmodified upstream manifests can resolve optional or platform-specific packages. The lockfile includes ring, but it was absent from the active Linux x64 and Windows x64 dependency trees. The flat package lists are under licenses. Recheck with cargo tree after integrating into a larger workspace because feature unification can change the resolved providers.

## Build and test

You need a Rust toolchain and a C toolchain to rebuild. For native Windows builds use stable Rust for the MSVC target, Visual Studio Build Tools with the C++ workload and a Windows SDK. See [AWS-LC build prerequisites](https://aws.github.io/aws-lc-rs/) for platform-specific requirements. Cargo downloads the pinned crates on first build.

~~~powershell
cargo test --locked
cargo test --release --locked
cargo test --locked --lib interoperates
cargo tree --locked --target x86_64-pc-windows-gnu -e normal,build
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo build --release --locked
~~~

The rebuilt Windows program is target\release\webload.exe. Tests start local TCP and UDP servers. Keep loopback networking enabled. The certificates and private key under tests/fixtures are public, test-only data for those servers. Never install them in a trust store or use them for any other purpose. The executable does not trust these fixtures.

## Verification for this package

See [VERIFICATION.md](VERIFICATION.md) for results, coverage, and remaining limitations. The included Cargo tests use local fixtures. The separate interoperability and public site checks use external servers or test harnesses and do not run as part of cargo test.

The ZIP includes dependency notices under licenses. The HTTP behavior is informed by [HTTP semantics](https://www.rfc-editor.org/rfc/rfc9110), [HTTP caching](https://www.rfc-editor.org/rfc/rfc9111), [HTTP/3](https://www.rfc-editor.org/rfc/rfc9114) and [HTTP cookies](https://www.rfc-editor.org/rfc/rfc6265).
