//! Lockfiles can include inactive providers for other targets. Check the
//! compiled dependency trees separately when packaging Linux and Windows.
#[test]
fn locked_build_includes_both_requested_backends() {
    let packages = include_str!("../Cargo.lock")
        .lines()
        .filter_map(|line| line.strip_prefix("name = \"")?.strip_suffix('"'))
        .collect::<std::collections::HashSet<_>>();
    for required in ["rustls-rustcrypto", "aws-lc-rs", "aws-lc-sys"] {
        assert!(packages.contains(required), "missing dependency {required}");
    }
    for name in [
        "aws-lc-fips-sys",
        "native-tls",
        "openssl",
        "openssl-sys",
        "boring",
        "boring-sys",
    ] {
        assert!(!packages.contains(name), "unexpected dependency {name}");
    }
}
