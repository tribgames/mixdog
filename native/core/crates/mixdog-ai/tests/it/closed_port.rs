//! Whether a loopback server is gone, judged so that another process taking its freed port changes nothing.

use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::net::TcpStream;

/// Fails when the server that had `port` still answers: `request` is one that it alone answers with `own_answer`. A port that
/// binds has no listener; Windows would take 2 s to refuse a connection there. One that does not bind may be another process's
/// by now, so whoever holds it is asked.
pub async fn assert_closed(port: u16, request: &str, own_answer: &str) {
    if TcpListener::bind(("127.0.0.1", port)).await.is_ok() {
        return;
    }
    let mut answer = Vec::new();
    let _ = mixdog_rt::time::timeout(Duration::from_secs(10), async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        stream.write_all(request.as_bytes()).await?;
        stream.read_to_end(&mut answer).await
    })
    .await;
    let answer = String::from_utf8_lossy(&answer);
    assert!(!answer.contains(own_answer), "the server on port {port} still answers: {answer}");
}
