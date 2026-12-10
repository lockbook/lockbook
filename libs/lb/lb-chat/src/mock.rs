//! A real socket serving canned responses, so tests exercise the full
//! reqwest and SSE path offline.

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::{Receiver, channel};

pub fn serve_once(response: &str) -> String {
    serve_seq(vec![response.to_string()])
}

/// Serves each response to one connection, in order, and hands back each
/// request body on the channel.
pub fn serve_seq(responses: Vec<String>) -> String {
    serve(responses).0
}

pub fn serve_capturing(response: &str) -> (String, Receiver<String>) {
    serve(vec![response.to_string()])
}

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
