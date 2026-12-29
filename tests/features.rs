use browser_loader::{CacheStatus, LoadError, Loader, Post, Upload};
use std::time::Duration;
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::Command,
    task::JoinHandle,
};

#[derive(Debug)]
struct Request {
    head: String,
    body: Vec<u8>,
}
async fn fixture(responses: Vec<&str>) -> (String, JoinHandle<Vec<Request>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let replies = responses.into_iter().map(String::from).collect::<Vec<_>>();
    let task = tokio::spawn(async move {
        let mut calls = Vec::new();
        for response in replies {
            let (mut socket, _) = tokio::time::timeout(Duration::from_secs(6), listener.accept())
                .await
                .unwrap()
                .unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(socket.read_u8().await.unwrap());
            }
            let head = String::from_utf8(head).unwrap().to_ascii_lowercase();
            let size = head
                .lines()
                .find_map(|s| s.strip_prefix("content-length: "))
                .map(|s| s.parse().unwrap())
                .unwrap_or(0usize);
            let mut body = vec![0; size];
            socket.read_exact(&mut body).await.unwrap();
            calls.push(Request { head, body });
            socket
                .write_all(format!("HTTP/1.1 {response}").as_bytes())
                .await
                .unwrap();
            socket.shutdown().await.unwrap();
        }
        calls
    });
    (url, task)
}

const OK: &str = "200 OK\r\nConnection: close\r\n\r\nok";
const FRESH: &str = "200 OK\r\nConnection: close\r\nCache-Control: public, max-age=60\r\n\r\nfresh";
const SESSION: &str = "200 OK\r\nConnection: close\r\nSet-Cookie: lang=bn; Path=/; HttpOnly\r\nSet-Cookie: theme=blue; Max-Age=300\r\n\r\nok";

#[tokio::test]
async fn redirect_sets_cookie_and_later_deletes_it() {
    let (url, task) = fixture(vec![
        "302 Found\r\nLocation: /two\r\nSet-Cookie: id=12; Path=/; HttpOnly\r\n\r\n",
        "200 OK\r\nSet-Cookie: id=; Max-Age=0; Path=/\r\n\r\ntwo",
        OK,
    ])
    .await;
    let loader = Loader::new().unwrap();
    assert_eq!(loader.get(&url).await.unwrap().body, b"two");
    loader.clone().get(&url).await.unwrap();
    let calls = task.await.unwrap();
    assert!(calls[1].head.contains("cookie: id=12\r\n"));
    assert!(!calls[2].head.contains("cookie:"));
}

#[tokio::test]
async fn session_restored_across_processes() {
    let (url, task) = fixture(vec![SESSION, OK]).await;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("user.json");
    for _ in 0..2 {
        let res = Command::new(env!("CARGO_BIN_EXE_webload"))
            .arg(&url)
            .arg("--session")
            .arg(&path)
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .output()
            .await
            .unwrap();
        assert!(
            res.status.success(),
            "{:?}",
            String::from_utf8_lossy(&res.stderr)
        );
        assert!(!String::from_utf8_lossy(&res.stderr).contains("theme=blue"));
    }
    let calls = task.await.unwrap();
    assert!(!calls[0].head.contains("cookie:"));
    assert!(calls[1].head.contains("cookie: lang=bn; theme=blue\r\n"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o077,
            0
        );
    }
}
#[test]
fn session_refuses_unrelated_files() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private");
    std::fs::write(&path, "keep this").unwrap();
    let loader = Loader::new().unwrap();
    assert!(loader.load_session(&path).is_err());
    assert!(loader.save_session(&path).is_err());
    assert_eq!(std::fs::read(path).unwrap(), b"keep this");
}
#[tokio::test]
async fn get_cache_reuses_fresh_response_and_updates_fragment() {
    let (url, task) = fixture(vec![FRESH]).await;
    let l = Loader::new().unwrap();
    assert_eq!(l.get(&url).await.unwrap().cache_status, CacheStatus::Miss);
    task.await.unwrap();
    let hit = l.clone().get(&format!("{url}#here")).await.unwrap();
    assert_eq!(hit.cache_status, CacheStatus::Hit);
    assert_eq!(hit.body, b"fresh");
    assert_eq!(hit.final_url.fragment(), Some("here"));
}
#[tokio::test]
async fn cache_skips_private_nostore_vary_and_user_cookies() {
    for head in [
        "Cache-Control: no-store, max-age=120",
        "Cache-Control: private, max-age=60",
        "Vary: Cookie\r\nCache-Control: max-age=60",
        "Cache-Control: max-age=60\r\nSet-Cookie: a=b",
    ] {
        let response = format!("200 OK\r\n{head}\r\n\r\nfirst");
        let (url, task) = fixture(vec![&response, OK]).await;
        let l = Loader::new().unwrap();
        l.get(&url).await.unwrap();
        assert_eq!(l.get(&url).await.unwrap().body, b"ok");
        task.await.unwrap();
    }
}
#[tokio::test]
async fn revalidation_sends_validators_and_restores_body() {
    for (tag, condition) in [
        ("ETag: \"v1\"", "if-none-match: \"v1\""),
        (
            "Last-Modified: Wed, 21 Oct 2015 07:28:00 GMT",
            "if-modified-since: wed, 21 oct 2015 07:28:00 gmt",
        ),
    ] {
        let first = format!("200 OK\r\n{tag}\r\nCache-Control: no-cache\r\n\r\ncached-bits");
        let (url, task) = fixture(vec![
            &first,
            "304 Not Modified\r\nCache-Control: max-age=60\r\n\r\n",
        ])
        .await;
        let l = Loader::new().unwrap();
        l.get(&url).await.unwrap();
        let page = l.get(&url).await.unwrap();
        assert_eq!(page.cache_status, CacheStatus::Revalidated);
        assert_eq!(page.body, b"cached-bits");
        assert_eq!(l.get(&url).await.unwrap().cache_status, CacheStatus::Hit);
        assert!(task.await.unwrap()[1].head.contains(condition));
    }
}
#[tokio::test]
async fn post_changes_method_and_clears_cached_get() {
    for code in [301, 302, 303] {
        let reply = format!("{code} Redirect\r\nLocation: /\r\n\r\n");
        let (url, task) = fixture(vec![FRESH, &reply, OK]).await;
        let l = Loader::new().unwrap();
        l.get(&url).await.unwrap();
        let page = l
            .post_form(&url, &[("q", "a & b"), ("q", "ঋ")])
            .await
            .unwrap();
        assert_eq!(page.body, b"ok");
        let calls = task.await.unwrap();
        assert!(calls[1].head.contains("application/x-www-form-urlencoded"));
        assert_eq!(calls[1].body, b"q=a+%26+b&q=%E0%A6%8B");
        assert!(calls[2].head.starts_with("get "));
        assert!(calls[2].body.is_empty());
        assert!(!calls[2].head.contains("content-type:"));
    }
}
#[tokio::test]
async fn keeps_same_origin_post_and_rejects_redirected_body_to_other_origins() {
    for code in [307, 308] {
        let reply = format!("{code} Redirect\r\nLocation: /next\r\n\r\n");
        let (url, task) = fixture(vec![&reply, OK]).await;
        let l = Loader::new().unwrap();
        l.post(
            &url,
            Post::raw("application/json", r#"{"hello":1}"#).unwrap(),
        )
        .await
        .unwrap();
        let calls = task.await.unwrap();
        assert_eq!(calls[1].body, calls[0].body);
        assert!(calls[1].head.starts_with("post /next "));
        let reply = format!("{code} Redirect\r\nLocation: http://127.0.0.1:1/\r\n\r\n");
        let (other, _) = fixture(vec![&reply]).await;
        assert!(matches!(
            l.post_form(&other, &[("q", "hello")]).await,
            Err(LoadError::CrossOriginPost)
        ));
    }
}
#[tokio::test]
async fn multipart_includes_binary_and_only_filename() {
    let (url, task) = fixture(vec![OK]).await;
    let data = Post::multipart(
        &[("title", "demo")],
        &[Upload {
            field: "file",
            filename: r"C:\private\photo.bin",
            data: &[0, 255, 1],
        }],
    )
    .unwrap();
    Loader::new().unwrap().post(&url, data).await.unwrap();
    let calls = task.await.unwrap();
    assert!(
        calls[0]
            .head
            .contains("multipart/form-data; boundary=webload-")
    );
    assert!(calls[0].body.windows(3).any(|w| w == [0, 255, 1]));
    let text = String::from_utf8_lossy(&calls[0].body);
    assert!(text.contains("filename=\"photo.bin\""));
    assert!(!text.contains("private"));
}
#[tokio::test]
async fn disabled_cache_performs_two_requests() {
    let (url, task) = fixture(vec![FRESH, OK]).await;
    let l = Loader::new().unwrap().with_cache(false);
    l.get(&url).await.unwrap();
    assert_eq!(l.get(&url).await.unwrap().body, b"ok");
    task.await.unwrap();
}

#[tokio::test]
async fn cli_cache_repeat_preserves_single_body() {
    let (url, task) = fixture(vec![FRESH]).await;
    let output = Command::new(env!("CARGO_BIN_EXE_webload"))
        .args([&url, "--repeat", "2"])
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .output()
        .await
        .unwrap();
    assert!(output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("cache Hit"));
    assert_eq!(output.stdout, b"fresh");
    task.await.unwrap();
}

#[tokio::test]
async fn cli_post_modes_send_the_expected_bytes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("image.bin");
    std::fs::write(&path, [0, 255, 34]).unwrap();
    let (url, task) = fixture(vec![OK, OK, OK, OK]).await;
    for args in [
        vec!["--form", "q=red & blue", "--form", "tag=rust"],
        vec![
            "--data",
            r#"{"id":3}"#,
            "--content-type",
            "application/json",
        ],
        vec!["--data-file", path.to_str().unwrap()],
        vec![
            "--upload",
            &format!("image={}", path.display()),
            "--form",
            "caption=example",
        ],
    ] {
        let res = Command::new(env!("CARGO_BIN_EXE_webload"))
            .arg(&url)
            .args(args)
            .env("NO_PROXY", "127.0.0.1")
            .env("no_proxy", "127.0.0.1")
            .output()
            .await
            .unwrap();
        assert!(
            res.status.success(),
            "{:?}",
            String::from_utf8_lossy(&res.stderr)
        );
        assert_eq!(res.stdout, b"ok");
    }
    let calls = task.await.unwrap();
    assert_eq!(calls[0].body, b"q=red+%26+blue&tag=rust");
    assert!(calls[1].head.contains("content-type: application/json"));
    assert_eq!(calls[1].body, br#"{"id":3}"#);
    assert_eq!(calls[2].body, [0, 255, 34]);
    assert!(calls[3].head.contains("multipart/form-data"));
    assert!(calls[3].body.windows(3).any(|w| w == [0, 255, 34]));
}

#[tokio::test]
async fn cli_rejects_post_repetition_and_ambiguous_bodies() {
    for args in [
        vec!["--form", "x=y", "--repeat", "2"],
        vec!["--data", "one", "--form", "x=y"],
        vec!["--form", "missing-equals"],
        vec!["--max-bytes", "0"],
    ] {
        let res = Command::new(env!("CARGO_BIN_EXE_webload"))
            .arg("http://127.0.0.1:1")
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(!res.status.success());
        assert!(!String::from_utf8_lossy(&res.stderr).contains("network or TLS"));
    }
}
#[tokio::test]
async fn session_reset_is_shared_between_clones() {
    let (url, task) = fixture(vec![SESSION, FRESH, OK]).await;
    let loader = Loader::new().unwrap();
    loader.get(&url).await.unwrap();
    let second = loader.get(&url).await.unwrap();
    assert_eq!(second.cache_status, CacheStatus::Bypass);
    loader.clone().clear_session();
    assert_eq!(loader.get(&url).await.unwrap().body, b"ok");
    let calls = task.await.unwrap();
    assert!(!calls[2].head.contains("cookie:"));
}

#[tokio::test]
async fn cookie_gate_can_return_to_its_start() {
    let gate =
        "302 Found\r\nLocation: /gate\r\nSet-Cookie: allow=1; Path=/\r\nConnection: close\r\n\r\n";
    for two_hops in [false, true] {
        let mut replies = Vec::new();
        if two_hops {
            replies.push("302 Found\r\nLocation: /step\r\nConnection: close\r\n\r\n");
        }
        replies.extend([gate, OK]);
        let (url, server) = fixture(replies).await;
        let page = Loader::new()
            .unwrap()
            .get(&format!("{url}gate"))
            .await
            .unwrap();
        assert_eq!(page.body, b"ok");
        let requests = server.await.unwrap();
        assert!(!requests[0].head.contains("allow=1"));
        assert!(
            requests
                .last()
                .unwrap()
                .head
                .contains("cookie: allow=1\r\n")
        );
    }
}
