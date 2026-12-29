use browser_loader::{Limits, Loader, Post, Resource, Upload};
use std::{
    env,
    error::Error,
    fs,
    io::{self, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::ExitCode,
    time::Duration,
};

const HELP: &str = r#"webload ADDRESS [options]
  Experimental RustCrypto + AWS-LC build. Avoid passwords and sensitive sessions.
  --output FILE       Stream to a new file (default limit 4 GiB on x64)
  --max-bytes N       Limit decoded bytes (16 MiB in memory by default)
  --timeout SECONDS   Overall deadline (default 30, or 1800 for file downloads)
  --session FILE      Restore and save cookies, including session cookies, as plaintext
  --form NAME=VALUE   POST form field (repeatable)
  --upload NAME=FILE  Multipart POST with a file (repeatable, 32 MiB total)
  --data TEXT         Raw UTF-8 POST body
  --data-file FILE    Raw POST body from a file, or - for stdin (32 MiB max)
  --content-type TYPE MIME type for raw body (default application/octet-stream)
  --no-cache          Disable the in-memory GET cache
  --repeat N          Make 1 to 20 GETs in this session, output only the last body
  --http3             Direct HTTP/3 only, requires HTTPS and UDP, bypasses proxies
  --web-url           Normalize unusual slash forms in web addresses

Examples:
  webload example.com
  webload https://example.com --output page.html
  webload https://example.com --repeat 2
Use a private path for --session. Never share session files or put secrets in arguments."#;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

#[tokio::main(flavor = "current_thread")]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("webload: {e}");
            ExitCode::FAILURE
        }
    }
}

const MAX_UPLOAD: usize = 32 * 1024 * 1024;
fn read_limited(reader: impl Read, budget: usize) -> Result<Vec<u8>> {
    let mut data = Vec::new();
    reader.take(budget as u64 + 1).read_to_end(&mut data)?;
    if data.len() > budget {
        return Err("upload exceeds 32 MiB".into());
    }
    Ok(data)
}

async fn run() -> Result<()> {
    let arguments = env::args_os()
        .skip(1)
        .map(|arg| {
            arg.into_string()
                .map_err(|_| "arguments must be valid Unicode")
        })
        .collect::<std::result::Result<Vec<_>, _>>()?;
    let mut args = arguments.into_iter();
    let address = args.next().ok_or(HELP)?;
    if address == "-h" || address == "--help" {
        println!("{HELP}");
        return Ok(());
    }
    if address.starts_with('-') {
        return Err(HELP.into());
    }
    let (mut output, mut session) = (None::<PathBuf>, None::<PathBuf>);
    let (mut max, mut timeout) = (None::<usize>, None::<u64>);
    let (mut http3, mut cache, mut normalize, mut repeat) = (false, true, false, 1usize);
    let mut fields = Vec::new();
    let mut uploads = Vec::new();
    let (mut raw, mut mime) = (None::<Vec<u8>>, None::<String>);
    let mut budget = MAX_UPLOAD;
    while let Some(arg) = args.next() {
        let mut value = || args.next().ok_or("option requires a value");
        match arg.as_str() {
            "--http3" => http3 = true,
            "--no-cache" => cache = false,
            "--web-url" => normalize = true,
            "--repeat" => repeat = value()?.parse()?,
            "--max-bytes" => max = Some(value()?.parse()?),
            "--timeout" => timeout = Some(value()?.parse()?),
            "--session" if session.is_none() => session = Some(value()?.into()),
            "--output" if output.is_none() => output = Some(value()?.into()),
            "--form" => {
                let v = value()?;
                let (k, v) = v.split_once('=').ok_or("use --form NAME=VALUE")?;
                fields.push((k.to_owned(), v.to_owned()));
            }
            "--upload" => {
                let v = value()?;
                let (key, path) = v.split_once('=').ok_or("use --upload NAME=FILE")?;
                let filename = Path::new(path)
                    .file_name()
                    .and_then(|s| s.to_str())
                    .ok_or("invalid upload filename")?;
                let data = read_limited(fs::File::open(path)?, budget)?;
                budget -= data.len();
                uploads.push((key.to_owned(), filename.to_owned(), data));
            }
            "--data" if raw.is_none() => raw = Some(value()?.into_bytes()),
            "--data-file" if raw.is_none() => {
                let path = value()?;
                raw = Some(if path == "-" {
                    read_limited(io::stdin().lock(), MAX_UPLOAD)?
                } else {
                    read_limited(fs::File::open(path)?, MAX_UPLOAD)?
                });
            }
            "--content-type" if mime.is_none() => mime = Some(value()?),
            _ => return Err(HELP.into()),
        }
    }
    if mime.is_some() && raw.is_none() {
        return Err("--content-type needs --data or --data-file".into());
    }
    if output.is_some() && output == session {
        return Err("choose different output and session files".into());
    }
    let fields: Vec<_> = fields
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    let post = if let Some(body) = raw {
        if !fields.is_empty() || !uploads.is_empty() {
            return Err("choose either raw data or a form".into());
        }
        Some(Post::raw(
            mime.as_deref().unwrap_or("application/octet-stream"),
            body,
        )?)
    } else if !uploads.is_empty() {
        let files: Vec<_> = uploads
            .iter()
            .map(|(k, n, b)| Upload {
                field: k,
                filename: n,
                data: b,
            })
            .collect();
        Some(Post::multipart(&fields, &files)?)
    } else if !fields.is_empty() {
        Some(Post::form(&fields))
    } else {
        None
    };
    if !(1..=20).contains(&repeat) || (repeat != 1 && (post.is_some() || output.is_some())) {
        return Err("--repeat requires 1 to 20 in-memory GETs".into());
    }
    let seconds = timeout.unwrap_or(if output.is_some() { 1800 } else { 30 });
    if seconds == 0 || max == Some(0) {
        return Err("limits must be positive".into());
    }
    let limits = Limits {
        timeout: Duration::from_secs(seconds),
        max_bytes: max.unwrap_or(Limits::default().max_bytes),
        ..Default::default()
    };
    let mut loader = Loader::with_limits(limits)?
        .with_cache(cache)
        .with_web_urls(normalize);
    if http3 {
        loader = loader.with_http3()?;
    }
    if let Some(p) = &session
        && p.try_exists()?
    {
        loader.load_session(p)?;
    }
    let target = output.as_deref().map(|p| {
        (
            p,
            max.unwrap_or(usize::try_from(1u64 << 32).unwrap_or(usize::MAX)),
        )
    });
    for n in 1..=repeat {
        let result = loader.request(&address, post.clone(), target).await;
        if let Some(p) = &session {
            loader.save_session(p)?;
        }
        let resource = result?;
        eprintln!(
            "{:?} {} | {} | {} bytes | {} redirects | cache {:?}",
            resource.version,
            resource.status,
            resource.final_url,
            resource.bytes_received,
            resource.redirected_from.len(),
            resource.cache_status
        );
        if !resource.status.is_success() {
            return Err(format!("HTTP {}", resource.status).into());
        }
        if n == repeat && output.is_none() {
            if io::stdout().is_terminal() {
                print_text(&resource)?;
            } else {
                io::stdout().lock().write_all(&resource.body)?;
            }
        }
    }
    Ok(())
}

fn print_text(resource: &Resource) -> Result<()> {
    if let Some(content_type) = resource.content_type() {
        let kind = content_type.essence_str();
        let text = kind.starts_with("text/")
            || matches!(
                kind,
                "application/json" | "application/xml" | "application/javascript"
            )
            || kind.ends_with("+json")
            || kind.ends_with("+xml");
        if !text {
            return Err(format!("use --output FILE to save {kind} data").into());
        }
    }
    // A remote page must never be able to issue terminal escape commands.
    let text = resource.text();
    let visible = text.replace(
        |c: char| c.is_control() && !matches!(c, '\n' | '\t' | '\r'),
        "\u{fffd}",
    );
    writeln!(io::stdout().lock(), "{visible}")?;
    Ok(())
}
