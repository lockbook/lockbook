//! A real socket serving canned responses, so tests exercise the full
//! reqwest and SSE path offline.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel};

use serde_json::{Value, json};

const HEAD: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";

pub fn sse(events: &[Value]) -> String {
    let events: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
    format!("{HEAD}{events}")
}

fn text(index: usize, text: &str) -> [Value; 2] {
    [
        json!({ "type": "content_block_start", "index": index, "content_block": { "type": "text" } }),
        json!({ "type": "content_block_delta", "index": index, "delta": { "type": "text_delta", "text": text } }),
    ]
}

/// A streamed reply saying `text`.
pub fn sse_text(said: &str) -> String {
    sse(&[&text(0, said)[..], &[json!({ "type": "message_stop" })]].concat())
}

pub fn sse_calls(said: &str, calls: &[(&str, &str)]) -> String {
    static MADE: AtomicUsize = AtomicUsize::new(0);
    let mut events = match said.is_empty() {
        true => Vec::new(),
        false => text(0, said).to_vec(),
    };
    for (at, (name, args)) in calls.iter().enumerate() {
        let id = format!("c{}", MADE.fetch_add(1, Ordering::Relaxed));
        let block = json!({ "type": "tool_use", "id": id, "name": name });
        let delta = json!({ "type": "input_json_delta", "partial_json": args });
        events.push(
            json!({ "type": "content_block_start", "index": at + 1, "content_block": block }),
        );
        events.push(json!({ "type": "content_block_delta", "index": at + 1, "delta": delta }));
    }
    events.push(json!({ "type": "message_stop" }));
    sse(&events)
}

/// A streamed reply that calls `name` with `args`.
pub fn sse_call(name: &str, args: &str) -> String {
    sse_calls("", &[(name, args)])
}

pub fn serve_once(response: &str) -> String {
    serve(vec![response.to_string()]).0
}

/// Serves each response to one connection, in order, and hands back each
/// request body on the channel.
pub fn serve(responses: Vec<String>) -> (String, Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        for response in responses {
            let (mut sock, _) = listener.accept().unwrap();
            let body = read_request(&mut sock);
            let _ = tx.send(body);
            let _ = sock.write_all(response.as_bytes());
        }
    });
    (format!("http://{addr}"), rx)
}

pub fn serve_each(mut respond: impl FnMut(&str) -> String + Send + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        for sock in listener.incoming() {
            let Ok(mut sock) = sock else { break };
            let body = read_request(&mut sock);
            let _ = sock.write_all(respond(&body).as_bytes());
        }
    });
    format!("http://{addr}")
}

/// Serves `first` and holds its connection open until `release` is sent,
/// then serves `rest` to the connections after it. Request bodies come
/// back on the channel.
pub fn serve_held(
    first: String, rest: Vec<String>,
) -> (String, Receiver<String>, std::sync::mpsc::Sender<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let (tx, rx) = channel();
    let (release, released) = channel::<()>();
    std::thread::spawn(move || {
        let (mut sock, _) = listener.accept().unwrap();
        let _ = tx.send(read_request(&mut sock));
        sock.write_all(first.as_bytes()).unwrap();
        sock.flush().unwrap();
        let _ = released.recv_timeout(std::time::Duration::from_secs(10));
        drop(sock);
        for response in rest {
            let (mut sock, _) = listener.accept().unwrap();
            let _ = tx.send(read_request(&mut sock));
            let _ = sock.write_all(response.as_bytes());
        }
    });
    (format!("http://{addr}"), rx, release)
}

fn read_request(sock: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    loop {
        let n = sock.read(&mut tmp).unwrap();
        buf.extend_from_slice(&tmp[..n]);
        let Some(end) = buf.windows(4).position(|w| w == b"\r\n\r\n") else { continue };
        let headers = String::from_utf8_lossy(&buf[..end]).to_lowercase();
        let len = headers
            .lines()
            .find_map(|l| l.strip_prefix("content-length:"))
            .map_or(0, |v| v.trim().parse::<usize>().unwrap());
        if buf.len() >= end + 4 + len {
            return String::from_utf8_lossy(&buf[end + 4..end + 4 + len]).into_owned();
        }
    }
}
