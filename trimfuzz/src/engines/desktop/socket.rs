//! The little of WebSocket that it takes to talk to the inspector of a browser engine on this computer, in JSON.
use serde_json::Value;
use std::io::{ErrorKind, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

/// How long a program on this computer may take to answer a connection.
pub const CONNECT: Duration = Duration::from_secs(1);
/// More than any answer to what is asked here.
const MAX_MESSAGE: usize = 16 * 1024 * 1024;

pub struct Socket {
    stream: TcpStream,
    /// What came in and is not a whole message yet.
    unread: Vec<u8>,
    closed: bool,
}

/// A connection to a port of this computer.
pub fn connect(port: u16) -> Option<TcpStream> {
    let stream = TcpStream::connect_timeout(&SocketAddr::from((Ipv4Addr::LOCALHOST, port)), CONNECT).ok()?;
    stream.set_read_timeout(Some(CONNECT)).ok()?;
    Some(stream)
}

impl Socket {
    pub fn open(port: u16, path: &str) -> Option<Socket> {
        let mut stream = connect(port)?;
        // The key only has to have the right form: it proves to a browser that the server knows WebSocket.
        let hello =
            format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n\r\n");
        stream.write_all(hello.as_bytes()).ok()?;
        // Byte by byte, because messages can follow at once.
        let (mut head, mut byte) = (Vec::new(), [0]);
        while !head.ends_with(b"\r\n\r\n") {
            stream.read_exact(&mut byte).ok()?;
            head.push(byte[0]);
        }
        if !head.starts_with(b"HTTP/1.1 101 ") {
            return None;
        }
        stream.set_nonblocking(true).ok()?;
        Some(Socket { stream, unread: Vec::new(), closed: false })
    }

    pub fn send(&mut self, message: &Value) {
        // When the app has just ended, its process says so.
        let _ = self.stream.write_all(&frame(message.to_string().as_bytes()));
    }

    /// The messages that have come, without waiting for more.
    pub fn received(&mut self) -> Vec<Value> {
        let mut part = [0; 16 * 1024];
        while !self.closed {
            match self.stream.read(&mut part) {
                Ok(n) if n > 0 => self.unread.extend(&part[..n]),
                Err(e) if e.kind() == ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                _ => self.closed = true,
            }
        }
        let (mut all, mut read) = (Vec::new(), 0);
        while let Some((message, length)) = unframe(&self.unread[read..]) {
            all.extend(serde_json::from_slice::<Value>(message));
            read += length;
        }
        self.unread.drain(..read);
        self.closed |= self.unread.len() > MAX_MESSAGE;
        all
    }

    /// Whether nothing can come any more.
    pub fn closed(&self) -> bool {
        self.closed
    }
}

/// A whole message from us. A client has to say by which bytes it changed the text, and zeros leave it as it is.
fn frame(text: &[u8]) -> Vec<u8> {
    let mut frame = vec![0x81];
    match text.len() {
        n @ 0..126 => frame.push(0x80 | n as u8),
        n => {
            // Nothing that is sent here is longer than two bytes can say.
            frame.push(0x80 | 126);
            frame.extend((n as u16).to_be_bytes());
        }
    }
    frame.extend([0; 4]);
    frame.extend(text);
    frame
}

/// The first message in these bytes, and how many of them it takes. Chromium and WebKitGTK send every message in one piece.
fn unframe(bytes: &[u8]) -> Option<(&[u8], usize)> {
    let number = |bytes: &[u8]| bytes.iter().fold(0, |n, b| n << 8 | usize::from(*b));
    let (start, length): (usize, usize) = match *bytes.get(1)? {
        126 => (4, number(bytes.get(2..4)?)),
        127 => (10, number(bytes.get(2..10)?)),
        n => (2, n.into()),
    };
    let end = start.checked_add(length)?;
    Some((bytes.get(start..end)?, end))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_message_can_come_in_parts() {
        let long = "x".repeat(70_000);
        let bytes = [&[0x81, 127, 0, 0, 0, 0, 0, 1, 0x11, 0x70], long.as_bytes(), &[0x81, 2, b'{', b'}']].concat();
        assert!(unframe(&bytes[..1]).is_none() && unframe(&bytes[..9]).is_none() && unframe(&bytes[..70_009]).is_none());
        assert_eq!(unframe(&bytes), Some((long.as_bytes(), 70_010)));
        assert_eq!(unframe(&bytes[70_010..]), Some((&b"{}"[..], 4)));
    }
}
