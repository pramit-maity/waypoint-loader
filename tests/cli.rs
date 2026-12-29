use std::{fs, process::Output};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::TcpListener,
    process::Command,
};

async fn invoke(status: &str, args: &[&str]) -> Output {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = format!("http://{}", listener.local_addr().unwrap());
    let reply = format!("HTTP/1.1 {status}\r\nContent-Length: 3\r\nConnection: close\r\n\r\n");
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            request.push(stream.read_u8().await.unwrap());
        }
        stream.write_all(reply.as_bytes()).await.unwrap();
        stream.write_all(&[255, 0, 42]).await.unwrap();
    });
    let output = Command::new(env!("CARGO_BIN_EXE_webload"))
        .env("NO_PROXY", "127.0.0.1")
        .env("no_proxy", "127.0.0.1")
        .arg(address)
        .args(args)
        .output()
        .await
        .unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(5), server)
        .await
        .expect("CLI never reached the loopback server")
        .unwrap();
    output
}

#[tokio::test]
async fn piped_stdout_is_binary_clean() {
    let result = invoke("200 OK", &[]).await;
    assert!(result.status.success());
    assert_eq!(result.stdout, [255, 0, 42]);
    assert!(String::from_utf8_lossy(&result.stderr).contains("200 OK"));
}

#[tokio::test]
async fn saves_only_successful_responses_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test file.bin");
    let args = ["--output", path.to_str().unwrap()];
    assert!(!invoke("404 Not Found", &args).await.status.success());
    assert!(!path.exists());
    assert!(invoke("200 OK", &args).await.status.success());
    assert_eq!(fs::read(&path).unwrap(), [255, 0, 42]);
    fs::write(&path, b"keep this").unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_webload"))
        .arg("http://127.0.0.1:1")
        .args(args)
        .output()
        .await
        .unwrap();
    assert!(!result.status.success());
    assert!(String::from_utf8_lossy(&result.stderr).contains("already exists"));
    assert_eq!(fs::read(&path).unwrap(), b"keep this");
}

#[tokio::test]
async fn invalid_input_is_rejected_before_connecting() {
    for args in [
        vec!["file:///test"],
        vec!["--output"],
        vec!["example.com", "--output"],
        vec!["a", "b"],
    ] {
        let result = Command::new(env!("CARGO_BIN_EXE_webload"))
            .args(args)
            .output()
            .await
            .unwrap();
        assert!(!result.status.success());
        assert!(!result.stderr.is_empty());
        assert!(result.stdout.is_empty());
    }
}
