# Browser Loader 0.5.0 · Verification

18 December 2026 · Linux x64 runtime tests · Windows x64 cross-build

The loader now combines the RustCrypto TLS provider with AWS-LC through rustls. The mixed configuration remains experimental and has not had an independent security audit. These tests check interoperability and error handling.

## Results by build

| Check | Linux debug | Linux release |
| --- | ---: | ---: |
| Rust suite, including the documentation compile check | 63/63 | 63/63 |
| HTTP edge cases | 22/22 | 22/22 |
| TLS configurations and expected certificate refusals | 16/16 | 16/16 |
| Public URLs with recognizable content | 24/24 | 24/24 |
| Transfers, POST, cookies and large downloads | 15/15 | 15/15 |
| Independent TLS and HTTP/3 server checks | 12/12 | 12/12 |
| HTTP/3 with two gzip members | 8/8 | 8/8 |
| HTTP/3 with each of the three cipher suites forced individually | 24/24 | 24/24 |
| Exact file comparisons | 8/8 | 8/8 |
| Larger compressed downloads of 2,700,560 decoded bytes | 9/9 | 9/9 |
| HTTP(S) URL parsing without network access | 229/229 | 229/229 |

These groups overlap. The URL reference sample comes from url 2.5.9. The network-facing parser accepted 186 references, rejecting 25 with user information and 18 with control characters as intended. Parsing alone never requests a resource.

## Testing both implementations

- The Rust tests check suite selection and order. A local AWS-LC server then offers exactly one TLS suite per connection. The client must negotiate that suite and return the expected data. The tests exercise the RustCrypto ChaCha20-Poly1305 path and the AWS-LC AES-GCM path over TLS 1.2 and 1.3.
- The independent TLS tests cover RSA, P-256, P-384, P-521 and Ed25519 signing keys, plus X25519, P-256 and P-384 key exchange. Wrong-host, untrusted, expired and future-dated certificates were rejected across the test suites. The P-521 test signs with RustCrypto and verifies with the configured native verifier, including two rejections for invalid data.
- An independent aioquic server required each of AES-128-GCM, AES-256-GCM and ChaCha20-Poly1305, with RSA and P-256 certificates. Each was checked with GET and POST, both with and without QUIC Retry. QUIC uses AWS-LC for all three. The RFC 9001 server Initial and Retry vectors also passed.
- Both active x64 dependency trees include rustls-rustcrypto, aws-lc-rs and aws-lc-sys. The inactive ring entry in Cargo.lock does not appear in these trees. The loader uses unmodified released crates. It has no local crate overrides.

## Platform limits

The Windows x64 program and its test executables compiled and linked with the GNU cross-toolchain. Native Windows execution was unavailable. The package includes the executable and Rust project source. Cargo downloads dependency sources, including the C and assembly implementation, when rebuilding. The executable does not need Rust or a separate AWS-LC installation.

Windows executable SHA-256

`ad2f6179829bd92de0d617b18c6987697a8440952c2d6eadcca7ab059f99783e`

## Public fetch sample

The network environment uses a proxy. Successful checks required a successful HTTP status and an expected content marker, JSON value or file signature. This sample cannot predict compatibility with the entire web. It does not test rendering, JavaScript, account login or playback. The HTTP/3 checks used local servers.

- <https://example.com/>
- <http://example.com/>
- <https://www.rust-lang.org/>
- <https://www.rust-lang.org/logos/rust-logo-128x128.png>
- <https://doc.rust-lang.org/book/>
- <https://www.wikipedia.org/>
- <https://en.wikipedia.org/wiki/Web_browser>
- <https://www.python.org/>
- <https://docs.python.org/3/>
- <https://developer.mozilla.org/en-US/docs/Web/HTTP>
- <https://www.w3.org/TR/PNG/>
- <https://www.w3.org/StyleSheets/TR/2021/base.css>
- <https://www.w3.org/WAI/ER/tests/xhtml/testfiles/resources/pdf/dummy.pdf>
- <https://www.rfc-editor.org/rfc/rfc9110.txt>
- <https://www.rfc-editor.org/rfc/rfc9001.xml>
- <https://www.mozilla.org/>
- <https://www.google.com/>
- <https://github.com/>
- <https://api.github.com/repos/rust-lang/rust>
- <https://www.youtube.com/>
- <https://www.microsoft.com/>
- <https://www.apple.com/>
- <https://cdnjs.cloudflare.com/ajax/libs/jquery/3.7.1/jquery.min.js>
- <https://fonts.googleapis.com/css2?family=Roboto>
