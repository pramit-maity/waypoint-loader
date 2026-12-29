![Waypoint Network loader · component 01 · 0.5.0 · Address → HTTP + TLS → Response bytes](media/route.svg)

[Waypoint Browser](https://github.com/pramit-maity/waypoint-browser)  ·  [Where this fits](https://github.com/pramit-maity/waypoint-browser/tree/v0.5.0/components/browser-loader-hybrid)  ·  [Source](src/session.rs)  ·  [Try it](#try-it)

# Network loader

**Fetch pages, assets and downloads.** Enter a URL and the loader turns it into a request. Waypoint uses the same library for page navigation, linked assets, same-origin script preloads and downloads you start from a link.

## Try it

From this repository’s root, use Rust 1.100.1 with Cargo and the platform build tools. The first build needs registry access. On Windows, install CMake, NASM and the C++ build tools for AWS-LC.

```sh
cargo run --locked --bin webload -- https://example.org/ --repeat 2
```

This sends two real requests to a public test site. Compare the final URL and response status. With no network available, run `cargo test --locked --test addresses` to exercise address parsing.

Run the library tests with `cargo test --locked --lib`.

## Why Rust here

An asynchronous Rust session lets the shell start requests without blocking its event loop. Owned response buffers can move to a decoder without tying their lifetime to the connection. Rustls lets the transport choose a provider explicitly.

## Limits in 0.5.0

The desktop caps HTML at 5 MiB and limits an ordinary asset to 6 MiB. The JavaScript broker has its own network state. Cookies and caches may differ across the two paths. TLS combines RustCrypto with AWS-LC, which includes native C and assembly. Treat this provider as experimental.

## Read the code

Start with [`src/session.rs`](src/session.rs) and [`src/transport.rs`](src/transport.rs). The [original component guide](COMPONENT.md) preserves earlier examples and verification notes. Its references to bundled executables and previous version numbers describe the earlier distribution. This repository contains source.

**AI-assisted development** · Waypoint used AI assistance for implementation, integration and documentation. This component is the `v0.5.0` snapshot of the matching folder in the browser repository.

[← Profile storage](https://github.com/pramit-maity/waypoint-storage)  ·  [All twelve components](https://github.com/pramit-maity/waypoint-browser#components)  ·  [HTML and DOM →](https://github.com/pramit-maity/waypoint-dom)
