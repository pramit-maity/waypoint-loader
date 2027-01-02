![Waypoint Network loader · component 01 · 0.7.0 · Address → HTTP + TLS → Response bytes](media/route.svg)

[Waypoint Browser](https://github.com/pramit-maity/waypoint-browser)  ·  [Where this fits](https://github.com/pramit-maity/waypoint-browser/tree/0.8.0/components/browser-loader-hybrid)  ·  [Source](src/session.rs)  ·  [Why Rust](#why-rust)  ·  [Try it](#try-it)  ·  [Contribute](CONTRIBUTING.md)  ·  [License](LICENSE)

# Network loader

**[Release 0.7.0](https://github.com/pramit-maity/waypoint-loader/releases/tag/0.7.0)** · [Windows setup](https://github.com/pramit-maity/waypoint-loader/releases/download/0.7.0/waypoint-loader-0.7.0-Setup-x64.exe) · [Linux package](https://github.com/pramit-maity/waypoint-loader/releases/download/0.7.0/waypoint-loader-0.7.0-amd64.deb) · [Source](https://github.com/pramit-maity/waypoint-loader/releases/download/0.7.0/waypoint-loader-0.7.0-source.zip)

Compatibility rebuild for Rustium 0.7.0. The loader identifies itself as Waypoint/0.7.0 and retains the cookie handling from 0.6.0. The transport implementation is unchanged.

**Fetch pages, assets and downloads.** Enter a URL and the loader turns it into a request. Waypoint uses the same library for page navigation, linked assets, same-origin script preloads and downloads you start from a link.

## Why Rust

**What happens when a tiny download expands into a huge page?**

A server can omit the length of a response, compress it or split it into chunks. The loader has to know when the stream ends, when a read fails and when the response exceeds its budget. Rust expresses those outcomes in the return type of [`chunk`](src/transport.rs), `Result<Option<Bytes>, LoadError>`.

[The loader](src/lib.rs) applies a byte limit to the **decoded body** and uses one deadline across redirects and reads. Callers can match `TooLarge`, `Timeout` or `RedirectLoop` separately.

### Why it matters

The browser can stop an oversized transfer and explain the failure. A caller can also distinguish an empty response from a broken connection.

## Try it

From this repository’s root, use Rust 1.100.1 with Cargo and the platform build tools. The first build needs registry access. On Windows, install CMake, NASM and the C++ build tools for AWS-LC.

```sh
cargo run --locked --bin webload -- https://example.org/ --repeat 2
```

This sends two real requests to a public test site. Compare the final URL and response status. With no network available, run `cargo test --locked --test addresses` to exercise address parsing.

Run the library tests with `cargo test --locked --lib`.

## Limits in 0.7.0

The desktop caps HTML at 5 MiB and limits an ordinary asset to 6 MiB. The JavaScript broker has its own network state. Cookies and caches may differ across the two paths. TLS combines RustCrypto with AWS-LC, which includes native C and assembly. Treat this provider as experimental.

## Read the code

Start with [`src/session.rs`](src/session.rs) and [`src/transport.rs`](src/transport.rs). The [original component guide](COMPONENT.md) preserves earlier examples and verification notes. Its references to bundled executables and previous version numbers describe the earlier distribution. This repository contains source.

## Contributing

Contributions are welcome. Add a local test where compressed data fits the input budget but the decoded body exceeds it. Assert the error type and check the boundary one byte below the limit.

[Contribution guide](CONTRIBUTING.md) · [Report an issue](https://github.com/pramit-maity/waypoint-loader/issues) · [License](LICENSE)

**[Waypoint Community License 1.0](LICENSE)** · You can build, modify, contribute and share original Waypoint code for free with credit. Identify your changes and keep the license. Selling copies or including them in a paid product requires separate written permission. You may only claim authorship of your own work. This is a source-available license. Separate licenses continue to govern third-party material.

See this component in the [Waypoint 0.8.0 source tree](https://github.com/pramit-maity/waypoint-browser/tree/0.8.0/components/browser-loader-hybrid).

[← Profile storage](https://github.com/pramit-maity/waypoint-storage)  ·  [All twelve components](https://github.com/pramit-maity/waypoint-browser#components)  ·  [HTML and DOM →](https://github.com/pramit-maity/waypoint-dom)
