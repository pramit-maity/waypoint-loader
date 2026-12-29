use browser_loader::{AddressError, Url, parse_address, resolve_link};

#[test]
fn normalizes_address_bar_input() {
    for (input, expected) in [
        (" example.COM ", "https://example.com/"),
        ("HtTp://EXAMPLE.com:80/a/../b", "http://example.com/b"),
        (
            "//bücher.de/A B?q=x y#z",
            "https://xn--bcher-kva.de/A%20B?q=x%20y#z",
        ),
        ("localhost:8888/test", "https://localhost:8888/test"),
        ("[::1]:8443", "https://[::1]:8443/"),
        ("127.0.0.1:8080", "https://127.0.0.1:8080/"),
        ("test.org:443/a%20b", "https://test.org/a%20b"),
        (
            "example.org?url=http://other.org",
            "https://example.org/?url=http://other.org",
        ),
    ] {
        assert_eq!(parse_address(input).unwrap().as_str(), expected);
    }
}

#[test]
fn rejects_invalid_or_non_web_addresses() {
    for input in [
        "",
        "   ",
        "https://",
        "http:example.com",
        "http:///x",
        "/file",
        "///example.org",
        "?x",
        "#x",
        "example .org",
        "file:///etc/passwd",
        "ftp://example.com",
        "javascript:alert(1)",
        "data:text/plain,x",
        "mailto:user@example.org",
        "https://me:pass@example.com/",
        "example.com:99999",
        "localhost:abc",
        "https://[::1",
        "a\r\nb",
        "https:\\example.org",
        "user@example.com",
        "example.com/%xx\0",
    ] {
        assert!(parse_address(input).is_err(), "accepted {input:?}");
    }
}

#[test]
fn resolves_against_the_document_address() {
    let base = parse_address("http://example.com/a/b?old#here").unwrap();
    for (link, expected) in [
        ("../logo.png", "http://example.com/logo.png"),
        ("//cdn.example.com/x", "http://cdn.example.com/x"),
        ("?page=2", "http://example.com/a/b?page=2"),
        ("#top", "http://example.com/a/b?old#top"),
        ("/c d", "http://example.com/c%20d"),
        ("https://example.org/", "https://example.org/"),
    ] {
        assert_eq!(resolve_link(&base, link).unwrap().as_str(), expected);
    }
    for link in [
        "file:///test",
        "javascript:void(0)",
        "//user@other.com",
        "//",
        "\nx",
    ] {
        assert!(resolve_link(&base, link).is_err(), "accepted {link:?}");
    }
    let file = Url::parse("file:///test.html").unwrap();
    assert_eq!(resolve_link(&file, "a"), Err(AddressError::Scheme));
}

#[test]
fn normalized_web_inputs_keep_credentials_and_non_web_schemes_blocked() {
    use browser_loader::{parse_web_address, resolve_web_link};
    let base = parse_web_address("https:/example.org").unwrap();
    assert_eq!(base.as_str(), "https://example.org/");
    assert_eq!(
        parse_web_address(r"http:\\example.org\a").unwrap().as_str(),
        "http://example.org/a"
    );
    assert_eq!(
        resolve_web_link(&base, "///other.test/path")
            .unwrap()
            .as_str(),
        "https://other.test/path"
    );
    for input in [
        "https://user:private@example.org",
        "ftp://example.org",
        "javascript:test",
        "https://example.org/\r\n",
        "data:text/plain,hello",
    ] {
        assert!(parse_web_address(input).is_err());
        assert!(resolve_web_link(&base, input).is_err());
    }
}

#[test]
fn inspection_is_separate_from_network_policy() {
    use browser_loader::{parse_url_reference, parse_web_address};
    let base = Url::parse("http://example.net/dir/a").unwrap();
    for (s, expected) in [
        ("http://example\t.\norg", "http://example.org/"),
        (
            "https://demo:dummy@example.org",
            "https://demo:dummy@example.org/",
        ),
    ] {
        assert_eq!(parse_url_reference(None, s).unwrap().as_str(), expected);
        assert!(parse_web_address(s).is_err());
    }
    assert_eq!(
        parse_url_reference(Some(&base), "../image.png")
            .unwrap()
            .as_str(),
        "http://example.net/image.png"
    );
    assert!(parse_url_reference(None, "file:///tmp/example").is_err());
}
