//! The stdio end of a session's MCP server, for an agent that starts its MCP servers as programs:
//! a process the agent runs, which passes each message it is written to the session's listener and
//! writes back the answer. It is told the listener's port and token in its environment, by the one
//! agent that was handed them.
#![allow(clippy::disallowed_methods, reason = "a plain blocking helper process and a test's client, not a runtime thread")]

use std::io::BufRead;
use std::io::Read;
use std::io::Write;
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::Ordering;

/// The environment variables the bridge reads.
pub const PORT_ENV: &str = "MIXDOG_ACP_MCP_PORT";
pub const TOKEN_ENV: &str = "MIXDOG_ACP_MCP_TOKEN";
/// The argument the daemon's program is run with as the bridge.
pub const SUBCOMMAND: &str = "acp-mcp-bridge";

/// One message to the listener on `port`: the answer's body, or `None` for a message that has none.
pub fn post(port: u16, token: &str, message: &str) -> std::io::Result<Option<String>> {
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    let head = format!(
        "POST /mcp HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nAccept: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        message.len()
    );
    stream.write_all(head.as_bytes())?;
    stream.write_all(message.as_bytes())?;
    let mut answer = Vec::new();
    stream.read_to_end(&mut answer)?;
    let split = answer.windows(4).position(|window| window == b"\r\n\r\n").ok_or_else(|| std::io::Error::from(std::io::ErrorKind::InvalidData))?;
    let head = String::from_utf8_lossy(&answer[..split]);
    let status = head.split(' ').nth(1).and_then(|status| status.parse::<u16>().ok()).unwrap_or(0);
    let body = String::from_utf8_lossy(&answer[split + 4..]).into_owned();
    match status {
        200 => Ok(Some(body)),
        202 => Ok(None),
        other => Err(std::io::Error::other(format!("the session's tool server answered {other}"))),
    }
}

/// What the bridge writes back for `line`: the listener's answer, or, when the listener is gone or refused, an error for a
/// request so its sender does not wait.
fn answer_for(port: u16, token: &str, line: &str) -> Option<String> {
    match post(port, token, line) {
        Ok(answer) => answer,
        Err(error) => serde_json::from_str::<serde_json::Value>(line).ok().and_then(|message| {
            let id = message.get("id").filter(|id| !id.is_null())?.clone();
            Some(serde_json::json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32603, "message": error.to_string() } }).to_string())
        }),
    }
}

/// Writes one JSON-RPC response line to `out` and flushes it, returning any I/O error instead of silently dropping it.
pub(crate) fn write_answer(out: &mut impl Write, answer: &str) -> std::io::Result<()> {
    writeln!(out, "{}", answer.trim_end())?;
    out.flush()
}

/// Serves `reader` to `port` and writes responses to `writer` until `reader` closes or a write fails.
/// Any stdout write failure is logged to stderr and returned as `Err` so a broken pipe never silently drops a tool answer.
pub(crate) fn run_with<R: BufRead, W: Write + Send>(reader: R, writer: Arc<Mutex<W>>, port: u16, token: &str) -> std::io::Result<()> {
    let broken = AtomicBool::new(false);
    let write_error: Mutex<Option<std::io::Error>> = Mutex::new(None);
    let read_result: std::io::Result<()> = std::thread::scope(|scope| {
        for line in reader.lines() {
            if broken.load(Ordering::SeqCst) {
                break;
            }
            let line = line?;
            if line.trim().is_empty() {
                continue;
            }
            let writer = writer.clone();
            let broken = &broken;
            let write_error = &write_error;
            scope.spawn(move || {
                let Some(answer) = answer_for(port, token, &line) else { return };
                let mut out = writer.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Err(error) = write_answer(&mut *out, &answer) {
                    broken.store(true, Ordering::SeqCst);
                    let _ = writeln!(std::io::stderr(), "[acp-mcp-bridge] failed to write MCP response to stdout: {error}");
                    let mut slot = write_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if slot.is_none() {
                        *slot = Some(error);
                    }
                }
            });
        }
        Ok(())
    });
    if let Some(error) = write_error.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner) {
        return Err(error);
    }
    read_result
}

/// Serves the process's stdin and stdout until stdin closes. Each message is passed on a thread of its own: a
/// call that runs long holds back no other.
pub fn run() -> std::io::Result<()> {
    let missing = |name: &str| std::io::Error::other(format!("{name} is not set"));
    let port: u16 = std::env::var(PORT_ENV).ok().and_then(|port| port.parse().ok()).ok_or_else(|| missing(PORT_ENV))?;
    let token = std::env::var(TOKEN_ENV).map_err(|_| missing(TOKEN_ENV))?;
    let writer = Arc::new(Mutex::new(std::io::stdout()));
    run_with(std::io::stdin().lock(), writer, port, &token)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct FailingWriter;

    impl Write for FailingWriter {
        fn write(&mut self, _buf: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "stdout pipe closed"))
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn write_answer_and_bridge_report_stdout_write_failure() {
        let err = write_answer(&mut FailingWriter, r#"{"jsonrpc":"2.0","id":1,"result":{}}"#).expect_err("write failure must surface");
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);

        // Even when a listener that hangs up produces a synthesized JSON-RPC error response, `run_with` must surface a broken
        // stdout pipe instead of silently succeeding. (A port nobody listens on is refused only after 2 s on Windows.)
        let listener = std::net::TcpListener::bind(("127.0.0.1", 0)).expect("ephemeral port");
        let port = listener.local_addr().expect("addr").port();
        let hangs_up = std::thread::spawn(move || drop(listener.accept().expect("the bridge's connection")));
        let input = std::io::Cursor::new(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"tools/call\",\"params\":{}}\n".to_vec());
        let err = run_with(input, Arc::new(Mutex::new(FailingWriter)), port, "tok").expect_err("bridge must return stdout write error");
        assert_eq!(err.kind(), std::io::ErrorKind::BrokenPipe);
        hangs_up.join().expect("the listener's thread");
    }
}
