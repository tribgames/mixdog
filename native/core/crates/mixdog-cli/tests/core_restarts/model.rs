//! The scripted model: an answer to each request by what the request says, so cores, conversations and agents may ask in any order.

use std::io::Read;
use std::io::Write;
use std::net::SocketAddr;
use std::net::TcpListener;
use std::net::TcpStream;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::PoisonError;

use serde_json::Value;
use serde_json::json;

/// One request of a turn or of a compaction.
#[derive(Clone, Debug)]
pub struct Ask {
    pub system: String,
    pub messages: Vec<Value>,
}

impl Ask {
    /// The texts and results of the last message.
    pub fn last(&self) -> String {
        self.messages.last().map(|message| message["content"].to_string()).unwrap_or_default()
    }

    /// The whole conversation it was sent.
    pub fn all(&self) -> String {
        Value::from(self.messages.clone()).to_string()
    }

    /// The work note of a compaction, which asks for one, at the end of the conversation's own request or of a transcript of it.
    pub fn is_summary(&self) -> bool {
        // As the message holds it: escaped.
        self.last().contains(Value::from(mixdog_agent::compact::summary::NOTE_REQUEST).to_string().trim_matches('"'))
    }

    /// A recap of what leaves the conversation: a compaction asks for as many as that takes.
    pub fn is_recap(&self) -> bool {
        self.system.contains("# Role: cycle1-agent")
    }
}

#[derive(Clone, Debug, Default)]
pub struct Reply {
    text: String,
    /// `(name, input)`.
    calls: Vec<(String, Value)>,
    input_tokens: u64,
    held: bool,
}

impl Reply {
    pub fn text(text: &str) -> Self {
        Self { text: text.to_owned(), input_tokens: 10, ..Self::default() }
    }

    pub fn call(name: &str, input: Value) -> Self {
        Self { calls: vec![(name.to_owned(), input)], ..Self::text("") }
    }

    /// `text`, and then nothing more for as long as the asking core lives.
    pub fn held(text: &str) -> Self {
        Self { held: true, ..Self::text(text) }
    }

    /// An answer to a request the model counts `tokens` of.
    pub fn after(self, tokens: u64) -> Self {
        Self { input_tokens: tokens, ..self }
    }
}

type Answers = Arc<dyn Fn(&Ask) -> Reply + Send + Sync>;

pub struct Model {
    addr: SocketAddr,
    asks: Arc<Mutex<Vec<Ask>>>,
}

impl Model {
    pub fn start(answers: impl Fn(&Ask) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a loopback port");
        let addr = listener.local_addr().expect("its address");
        let (asks, answers): (Arc<Mutex<Vec<Ask>>>, Answers) = (Arc::default(), Arc::new(answers));
        let heard = asks.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let (heard, answers) = (heard.clone(), answers.clone());
                std::thread::spawn(move || {
                    let _ = answer(stream, &heard, &answers);
                });
            }
        });
        Self { addr, asks }
    }

    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// The requests so far for which `of` holds.
    pub fn asked(&self, of: impl Fn(&Ask) -> bool) -> Vec<Ask> {
        self.asks.lock().unwrap_or_else(PoisonError::into_inner).iter().filter(|ask| of(ask)).cloned().collect()
    }
}

fn read_request(stream: &mut TcpStream) -> std::io::Result<Option<(String, Vec<u8>)>> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        if let Some(at) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..at]).to_ascii_lowercase();
            let length = head.lines().find_map(|line| line.strip_prefix("content-length:")?.trim().parse::<usize>().ok()).unwrap_or(0);
            if raw.len() >= at + 4 + length {
                return Ok(Some((head.lines().next().unwrap_or_default().to_owned(), raw[at + 4..at + 4 + length].to_vec())));
            }
        }
        match stream.read(&mut chunk)? {
            0 => return Ok(None),
            read => raw.extend_from_slice(&chunk[..read]),
        }
    }
}

fn answer(mut stream: TcpStream, asks: &Mutex<Vec<Ask>>, answers: &Answers) -> std::io::Result<()> {
    let Some((line, body)) = read_request(&mut stream)? else { return Ok(()) };
    if !(line.starts_with("post ") && line.contains("/v1/messages ") || line.contains("/v1/messages?")) {
        return stream.write_all(b"HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
    }
    let body: Value = serde_json::from_slice(&body).unwrap_or_default();
    let ask = Ask { system: body["system"].to_string(), messages: body["messages"].as_array().cloned().unwrap_or_default() };
    // A session's title is asked of the model beside its turns.
    let reply = if ask.system.contains("Create a concise, natural session title") {
        Reply::text("A session")
    } else {
        asks.lock().unwrap_or_else(PoisonError::into_inner).push(ask.clone());
        answers(&ask)
    };
    stream.write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\nconnection: close\r\n\r\n")?;
    say(&mut stream, &reply)
}

fn say(stream: &mut TcpStream, reply: &Reply) -> std::io::Result<()> {
    static SAID: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let index = SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut event = |data: Value| -> std::io::Result<()> { write!(stream, "event: {}\ndata: {data}\n\n", data["type"].as_str().unwrap_or_default()) };
    event(json!({ "type": "message_start", "message": { "id": format!("msg_{index}"), "type": "message", "role": "assistant",
        "model": super::machine::MODEL, "content": [], "usage": { "input_tokens": reply.input_tokens, "output_tokens": 1, "cache_read_input_tokens": 0, "cache_creation_input_tokens": 0 } } }))?;
    let text = (!reply.text.is_empty()).then(|| (json!({ "type": "text", "text": "" }), json!({ "type": "text_delta", "text": reply.text })));
    let calls = reply.calls.iter().enumerate().map(|(at, (name, input))| {
        let block = json!({ "type": "tool_use", "id": format!("toolu_{index}_{at}"), "name": name, "input": {} });
        (block, json!({ "type": "input_json_delta", "partial_json": input.to_string() }))
    });
    for (at, (block, delta)) in text.into_iter().chain(calls).enumerate() {
        event(json!({ "type": "content_block_start", "index": at, "content_block": block }))?;
        event(json!({ "type": "content_block_delta", "index": at, "delta": delta }))?;
        if !reply.held {
            event(json!({ "type": "content_block_stop", "index": at }))?;
        }
    }
    if reply.held {
        while stream.read(&mut [0u8; 64])? > 0 {}
        return Ok(());
    }
    let stop = if reply.calls.is_empty() { "end_turn" } else { "tool_use" };
    event(json!({ "type": "message_delta", "delta": { "stop_reason": stop }, "usage": { "output_tokens": 10 } }))?;
    event(json!({ "type": "message_stop" }))
}
