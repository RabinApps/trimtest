//! Just enough HTTP/1.1 to stand between a fuzzer and a server. A library would refuse or repair the odd requests that this
//! is about, and would hide how a server failed to answer.
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const MAX_HEAD: usize = 1024 * 1024;
/// What is read of a longer answer. A download can be endless.
const MAX_BODY: usize = 8 * 1024 * 1024;
/// How often `keep_on` is asked while waiting.
const SLICE: Duration = Duration::from_millis(50);

pub type Headers = Vec<(String, String)>;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub method: String,
    /// The path and the query, as sent.
    pub path: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub headers: Headers,
    #[serde(default, skip_serializing_if = "Vec::is_empty", serialize_with = "write_body", deserialize_with = "read_body")]
    pub body: Vec<u8>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub headers: Headers,
    pub body: Vec<u8>,
}

/// Why there is no answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Broken {
    /// Nothing listens.
    Refused,
    /// The connection ended early, or what came was not HTTP.
    Closed,
    TimedOut,
    /// `keep_on` said no.
    Quit,
}

/// Saved requests are for people to read, so a body is text when it can be.
#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Body {
    Text(String),
    Hex { hex: String },
}

fn write_body<S: Serializer>(body: &[u8], s: S) -> Result<S::Ok, S::Error> {
    match std::str::from_utf8(body) {
        Ok(text) => Body::Text(text.into()),
        Err(_) => Body::Hex { hex: to_hex(body) },
    }
    .serialize(s)
}

fn read_body<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
    match Body::deserialize(d)? {
        Body::Text(text) => Ok(text.into_bytes()),
        Body::Hex { hex } => from_hex(&hex).ok_or_else(|| serde::de::Error::custom("not hexadecimal")),
    }
}

pub fn to_hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn from_hex(hex: &str) -> Option<Vec<u8>> {
    let digits: Vec<u8> = hex.chars().map(|c| c.to_digit(16).map(|d| d as u8)).collect::<Option<_>>()?;
    digits.len().is_multiple_of(2).then(|| digits.chunks(2).map(|d| d[0] * 16 + d[1]).collect())
}

/// Headers can hold any byte, so each byte becomes the character with its number, and back.
fn latin(bytes: &[u8]) -> String {
    bytes.iter().map(|b| *b as char).collect()
}

fn unlatin(text: &str) -> Vec<u8> {
    text.chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect()
}

pub fn header<'a>(headers: &'a Headers, name: &str) -> Option<&'a str> {
    headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

impl Request {
    pub fn get(path: &str) -> Request {
        Request { method: "GET".into(), path: path.into(), headers: Vec::new(), body: Vec::new() }
    }

    /// Only asks for something, by the rules of HTTP.
    pub fn is_safe(&self) -> bool {
        matches!(self.method.as_str(), "GET" | "HEAD" | "OPTIONS" | "TRACE" | "QUERY")
    }

    pub fn size(&self) -> usize {
        self.path.len() + self.body.len()
    }

    fn bytes(&self, host: &str) -> Vec<u8> {
        let mut head = format!("{} {} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n", self.method, self.path);
        for (name, value) in &self.headers {
            head += &format!("{name}: {value}\r\n");
        }
        if !self.body.is_empty() || !matches!(self.method.as_str(), "GET" | "HEAD" | "TRACE") {
            head += &format!("Content-Length: {}\r\n", self.body.len());
        }
        [unlatin(&(head + "\r\n")), self.body.clone()].concat()
    }
}

impl Response {
    pub fn new(status: u16, text: &str) -> Response {
        Response { status, headers: vec![("Content-Type".into(), "text/plain".into())], body: text.into() }
    }

    pub fn is_ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    pub fn json(&self) -> Option<serde_json::Value> {
        serde_json::from_slice(&self.body).ok()
    }

    /// Answers a request that came in. The other side may have gone away, which is its own business.
    pub fn send(&self, stream: &mut TcpStream) {
        let mut head = format!("HTTP/1.1 {} trimfuzz\r\nConnection: close\r\n", self.status);
        for (name, value) in &self.headers {
            head += &format!("{name}: {value}\r\n");
        }
        if !without_body(self.status) {
            head += &format!("Content-Length: {}\r\n", self.body.len());
        }
        let _ = stream.write_all(&[unlatin(&(head + "\r\n")).as_slice(), &self.body].concat());
    }
}

fn without_body(status: u16) -> bool {
    matches!(status, 100..=199 | 204 | 304)
}

/// Bytes of a connection, read as they come.
struct Reader<'a> {
    stream: &'a TcpStream,
    buffer: Vec<u8>,
    deadline: Instant,
    keep_on: &'a mut dyn FnMut() -> bool,
}

impl Reader<'_> {
    /// Waits for more. `false` at the end of the stream.
    fn more(&mut self) -> Result<bool, Broken> {
        let mut chunk = [0; 16 * 1024];
        loop {
            if !(self.keep_on)() {
                return Err(Broken::Quit);
            }
            let left = self.deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Broken::TimedOut);
            }
            self.stream.set_read_timeout(Some(left.min(SLICE))).map_err(|_| Broken::Closed)?;
            match self.stream.read(&mut chunk) {
                Ok(0) => return Ok(false),
                Ok(n) => {
                    self.buffer.extend_from_slice(&chunk[..n]);
                    return Ok(true);
                }
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted) => {}
                Err(_) => return Err(Broken::Closed),
            }
        }
    }

    fn need(&mut self, more: bool) -> Result<(), Broken> {
        more.then_some(()).ok_or(Broken::Closed)
    }

    /// Takes everything before `mark`, and drops the mark.
    fn until(&mut self, mark: &[u8]) -> Result<Vec<u8>, Broken> {
        loop {
            if let Some(at) = self.buffer.windows(mark.len()).position(|w| w == mark) {
                let taken = self.buffer.drain(..at + mark.len()).take(at).collect();
                return Ok(taken);
            }
            let more = self.buffer.len() < MAX_HEAD && self.more()?;
            self.need(more)?;
        }
    }

    fn exactly(&mut self, size: usize) -> Result<Vec<u8>, Broken> {
        while self.buffer.len() < size {
            let more = self.more()?;
            self.need(more)?;
        }
        Ok(self.buffer.drain(..size).collect())
    }

    /// The first line, and the headers.
    fn head(&mut self) -> Result<(String, Headers), Broken> {
        let head = latin(&self.until(b"\r\n\r\n")?);
        let mut lines = head.split("\r\n");
        let first = lines.next().unwrap_or_default().to_string();
        let headers = lines.map(|l| l.split_once(':').map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))).collect::<Option<_>>().ok_or(Broken::Closed)?;
        Ok((first, headers))
    }

    fn body(&mut self, headers: &Headers, to_the_end: bool) -> Result<Vec<u8>, Broken> {
        if header(headers, "Transfer-Encoding").is_some_and(|t| t.to_ascii_lowercase().contains("chunked")) {
            return self.chunks();
        }
        if let Some(size) = header(headers, "Content-Length") {
            return self.exactly(size.parse::<usize>().map_err(|_| Broken::Closed)?.min(MAX_BODY));
        }
        while to_the_end && self.buffer.len() < MAX_BODY && self.more()? {}
        Ok(std::mem::take(&mut self.buffer))
    }

    fn chunks(&mut self) -> Result<Vec<u8>, Broken> {
        let mut body = Vec::new();
        while body.len() < MAX_BODY {
            let line = latin(&self.until(b"\r\n")?);
            let size = usize::from_str_radix(line.split(';').next().unwrap_or_default().trim(), 16).map_err(|_| Broken::Closed)?;
            if size == 0 {
                break;
            }
            body.extend(self.exactly(size.min(MAX_BODY))?);
            self.until(b"\r\n")?;
        }
        Ok(body)
    }
}

/// Reads one request that came in.
pub fn receive(stream: &TcpStream, deadline: Instant, keep_on: &mut dyn FnMut() -> bool) -> Result<Request, Broken> {
    let mut reader = Reader { stream, buffer: Vec::new(), deadline, keep_on };
    let (first, headers) = reader.head()?;
    let mut words = first.split(' ');
    let (Some(method), Some(path)) = (words.next(), words.next()) else { return Err(Broken::Closed) };
    let body = reader.body(&headers, false)?;
    Ok(Request { method: method.into(), path: path.into(), headers, body })
}

/// Sends a request on a connection of its own, and waits for the whole answer.
pub fn exchange(host: &str, port: u16, request: &Request, deadline: Instant, keep_on: &mut dyn FnMut() -> bool) -> Result<Response, Broken> {
    use std::net::ToSocketAddrs;
    let limit = deadline.saturating_duration_since(Instant::now()).max(SLICE);
    let mut addresses = (host, port).to_socket_addrs().map_err(|_| Broken::Refused)?;
    let mut stream = addresses.find_map(|a| TcpStream::connect_timeout(&a, limit).ok()).ok_or(Broken::Refused)?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_write_timeout(Some(limit));
    let name = if host.contains(':') { format!("[{host}]:{port}") } else { format!("{host}:{port}") };
    // A server may answer and hang up before it has read everything, so an error here says nothing yet.
    let _ = stream.write_all(&request.bytes(&name));
    let mut reader = Reader { stream: &stream, buffer: Vec::new(), deadline, keep_on };
    loop {
        let (first, headers) = reader.head()?;
        let status = first.strip_prefix("HTTP/1.").and_then(|l| l.split(' ').nth(1)?.parse().ok()).ok_or(Broken::Closed)?;
        if status == 100 || status == 103 {
            continue;
        }
        if request.method == "HEAD" || without_body(status) {
            return Ok(Response { status, headers, body: Vec::new() });
        }
        return match reader.body(&headers, true) {
            // A stream of events goes on for as long as someone listens.
            Err(Broken::TimedOut) if header(&headers, "Content-Type").is_some_and(|t| t.starts_with("text/event-stream")) => Ok(Response { status, headers, body: std::mem::take(&mut reader.buffer) }),
            body => Ok(Response { status, headers, body: body? }),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `exchange` makes of an answer.
    fn answer(bytes: &'static [u8]) -> Result<Response, Broken> {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let request = receive(&stream, Instant::now() + Duration::from_secs(20), &mut || true).unwrap();
            assert_eq!((request.method.as_str(), request.path.as_str(), request.body.as_slice()), ("POST", "/a?b", b"x\0".as_slice()));
            assert_eq!(header(&request.headers, "x-odd"), Some("\u{e9}"));
            stream.write_all(bytes).unwrap();
        });
        let request = Request { method: "POST".into(), path: "/a?b".into(), headers: vec![("X-Odd".into(), "\u{e9}".into())], body: b"x\0".to_vec() };
        let result = exchange("127.0.0.1", port, &request, Instant::now() + Duration::from_secs(20), &mut || true);
        server.join().unwrap();
        result
    }

    #[test]
    fn reads_every_way_to_send_a_body() {
        for bytes in [
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhello".as_slice(),
            b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n2;x=y\r\nhe\r\n3\r\nllo\r\n0\r\n\r\n",
            b"HTTP/1.0 200 OK\r\n\r\nhello",
        ] {
            let response = answer(bytes).unwrap();
            assert_eq!((response.status, response.body.as_slice()), (200, b"hello".as_slice()));
        }
        assert_eq!(answer(b"HTTP/1.1 204 No Content\r\n\r\n").unwrap().body, b"");
    }

    #[test]
    fn an_answer_that_is_not_one_is_a_closed_connection() {
        for bytes in [b"".as_slice(), b"HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\nhello", b"hello\r\n\r\n", b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"] {
            assert_eq!(answer(bytes), Err(Broken::Closed), "{bytes:?}");
        }
    }

    #[test]
    fn a_saved_body_is_text_when_it_can_be() {
        for (body, saved) in [("é\0".as_bytes().to_vec(), "\"é\\u0000\""), (vec![0xff, 1], "{\"hex\":\"ff01\"}")] {
            let request = Request { body, ..Request::get("/") };
            let json = serde_json::to_string(&request).unwrap();
            assert!(json.contains(saved), "{json}");
            assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), request);
        }
    }
}
