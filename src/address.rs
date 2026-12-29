use thiserror::Error;
use url::Url;

#[derive(Debug, Error, PartialEq, Eq)]
pub enum AddressError {
    #[error("enter a host name or URL")]
    Empty,
    #[error("the URL contains a control character or backslash")]
    InvalidCharacter,
    #[error("only HTTP and HTTPS URLs are supported")]
    Scheme,
    #[error("use http://host or https://host with a nonempty host")]
    MissingHost,
    #[error("credentials in URLs are disabled")]
    Credentials,
    #[error("invalid URL: {0}")]
    Parse(#[from] url::ParseError),
}

fn clean(input: &str) -> Result<&str, AddressError> {
    if input.contains('\\') || input.chars().any(char::is_control) {
        return Err(AddressError::InvalidCharacter);
    }
    Ok(input.trim())
}

fn check_authority(rest: &str) -> Result<(), AddressError> {
    if rest.is_empty() || rest.starts_with(['/', '?', '#']) {
        return Err(AddressError::MissingHost);
    }
    Ok(())
}

pub(crate) fn validate(url: &Url) -> Result<(), AddressError> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err(AddressError::Scheme);
    }
    if url.host().is_none() {
        return Err(AddressError::MissingHost);
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(AddressError::Credentials);
    }
    Ok(())
}

/// Parse user input. Bare host names and //host/path default to HTTPS.
/// For links in a document use resolve_link, which inherits the base scheme.
pub fn parse_address(input: &str) -> Result<Url, AddressError> {
    let input = clean(input)?;
    if input.is_empty() {
        return Err(AddressError::Empty);
    }
    let authority = input.split(['/', '?', '#']).next().unwrap_or_default();
    let url = if let Some(rest) = input.strip_prefix("//") {
        check_authority(rest)?;
        Url::parse(&format!("https:{input}"))?
    } else if let Some((name, suffix)) = authority.split_once(':')
        && !authority.starts_with('[')
        && !looks_like_host_port(name, suffix)
    {
        if !name.eq_ignore_ascii_case("https") && !name.eq_ignore_ascii_case("http") {
            return Err(AddressError::Scheme);
        }
        let rest = input[name.len() + 1..]
            .strip_prefix("//")
            .ok_or(AddressError::MissingHost)?;
        check_authority(rest)?;
        Url::parse(input)?
    } else {
        check_authority(input)?;
        Url::parse(&format!("https://{input}"))?
    };
    validate(&url)?;
    Ok(url)
}

fn looks_like_host_port(name: &str, suffix: &str) -> bool {
    (name.contains('.') || name.eq_ignore_ascii_case("localhost"))
        && !suffix.is_empty()
        && suffix.bytes().all(|b| b.is_ascii_digit())
}

/// Resolve document-relative, root-relative, protocol-relative or absolute links.
pub fn resolve_link(base: &Url, reference: &str) -> Result<Url, AddressError> {
    validate(base)?;
    let reference = clean(reference)?;
    if let Some(rest) = reference.strip_prefix("//") {
        check_authority(rest)?;
    }
    let url = base.join(reference)?;
    validate(&url)?;
    Ok(url)
}

/// Parse a URL for inspection or comparison without performing a network request.
/// Use a base for relative references. This accepts user information and applies
/// URL-standard whitespace handling. The result can contain secrets. Do not log it.
/// Pass the original input to Loader::get for the stricter navigation policy.
pub fn parse_url_reference(base: Option<&Url>, input: &str) -> Result<Url, AddressError> {
    let s = input.trim_matches(|c: char| c <= ' ');
    // A network-path reference can contain extra slashes. Use its inherited
    // scheme explicitly to avoid treating it as a path under the base host.
    let url = if let Some(base) = base
        && matches!(base.scheme(), "http" | "https")
        && s.bytes().take_while(|b| matches!(b, b'/' | b'\\')).count() >= 2
    {
        Url::parse(&format!("{}:{s}", base.scheme()))?
    } else {
        Url::options().base_url(base).parse(input)?
    };
    if !matches!(url.scheme(), "http" | "https") {
        return Err(AddressError::Scheme);
    }
    Ok(url)
}

/// Browser-style URL normalization, e.g. http:/example.org and backslashes.
/// Still refuses credentials, non-web schemes and embedded control characters.
pub fn parse_web_address(input: &str) -> Result<Url, AddressError> {
    if input.chars().any(char::is_control) {
        return Err(AddressError::InvalidCharacter);
    }
    let s = input.trim();
    let prefix = s.split_once(':').map(|(k, _)| k).unwrap_or_default();
    let url = if prefix.eq_ignore_ascii_case("http") || prefix.eq_ignore_ascii_case("https") {
        parse_url_reference(None, s)?
    } else if s.starts_with("//") {
        Url::parse(&format!("https:{s}"))?
    } else {
        return parse_address(&s.replace('\\', "/"));
    };
    validate(&url)?;
    Ok(url)
}

/// Resolve a website link using browser slash normalization.
pub fn resolve_web_link(base: &Url, reference: &str) -> Result<Url, AddressError> {
    validate(base)?;
    if reference.chars().any(char::is_control) {
        return Err(AddressError::InvalidCharacter);
    }
    let url = parse_url_reference(Some(base), reference)?;
    validate(&url)?;
    Ok(url)
}
