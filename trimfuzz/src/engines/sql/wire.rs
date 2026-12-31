//! The part of the Postgres protocol that we need: statements as text, over a socket file.
//!
//! Our own, for two reasons. It can only open a file in the folder of a server that trimfuzz started, so no mistake in a
//! config can make it reach another database. And the usual client brings an async runtime and about forty crates with it.
use super::db::{Answer, Ended, Problem};
use anyhow::{bail, Context, Result};
use std::io::{self, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;

const PROTOCOL: u32 = 3 << 16;
/// A function can return a gigabyte. We need to see that it came back, not what it is.
const MAX_MESSAGE: usize = 64 * 1024 * 1024;
const MAX_ROWS: usize = 1000;

pub struct Client {
    stream: BufReader<UnixStream>,
    /// The process of the server that works for us.
    pub process: i32,
    /// It gave no answer, and still holds the connection.
    pub stuck: bool,
}

impl Client {
    /// `patience` is how long an answer may take. The server's own limit should come first.
    pub fn connect(socket: &Path, database: &str, settings: &[(&str, &str)], patience: Duration) -> Result<Client> {
        let stream = UnixStream::connect(socket).with_context(|| format!("cannot connect to {}", socket.display()))?;
        stream.set_read_timeout(Some(patience))?;
        let mut body = PROTOCOL.to_be_bytes().to_vec();
        for (key, value) in [("user", super::postgres::OWNER), ("database", database)].iter().chain(settings) {
            for part in [key, value] {
                body.extend(part.as_bytes());
                body.push(0);
            }
        }
        body.push(0);
        let mut client = Client { stream: BufReader::new(stream), process: 0, stuck: false };
        client.stream.get_mut().write_all(&[&(body.len() as u32 + 4).to_be_bytes()[..], &body].concat())?;
        loop {
            let (kind, body) = client.read().context("the server closed the connection")?;
            match kind {
                b'R' if body.get(..4) != Some(&[0; 4]) => bail!("the server asks for a password, so it is not ours"),
                b'K' => client.process = i32::from_be_bytes(body[..4].try_into()?),
                b'E' => bail!("{}", Problem::from_fields(&body).message),
                b'Z' => return Ok(client),
                _ => {}
            }
        }
    }

    /// Runs one statement. `data` is what `COPY ... FROM stdin` reads.
    pub fn run(&mut self, sql: &str, data: Option<&str>) -> Result<Answer, Box<Problem>> {
        match self.exchange(sql, data) {
            Ok(answer) => answer,
            Err(e) if matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) => {
                self.stuck = true;
                Err(Problem::ended(Ended::Overdue, "no answer, also not after the time limit"))
            }
            Err(e) => Err(Problem::ended(Ended::Lost, &format!("the connection was lost: {e}"))),
        }
    }

    fn exchange(&mut self, sql: &str, data: Option<&str>) -> io::Result<Result<Answer, Box<Problem>>> {
        // A NUL would end the text early. No statement can hold one anyway.
        self.send(b'Q', &[sql.replace('\0', "").as_bytes(), b"\0"].concat())?;
        let mut answer = Answer::default();
        let mut problem = None;
        loop {
            let (kind, body) = match (self.read(), problem.take()) {
                (Ok(message), before) => {
                    problem = before;
                    message
                }
                // It said why before it went.
                (Err(_), Some(problem)) => return Ok(Err(problem)),
                (Err(e), None) => return Err(e),
            };
            match kind {
                b'D' if answer.rows.len() < MAX_ROWS => answer.rows.push(row(&body)),
                b'C' => answer.changed = text(&body).rsplit(' ').next().and_then(|n| n.parse().ok()).unwrap_or(0),
                b'E' => {
                    problem = Some(Problem::from_fields(&body));
                }
                // The server ends every connection after one of them crashed, and says so to the others.
                b'N' if Problem::from_fields(&body).code == "57P02" => return Ok(Err(Problem::ended(Ended::Disturbed, "another connection crashed the server"))),
                b'G' => match data {
                    Some(data) => {
                        self.send(b'd', data.as_bytes())?;
                        self.send(b'c', b"")?;
                    }
                    None => self.send(b'f', b"there are no rows to copy\0")?,
                },
                b'Z' => return Ok(problem.map_or(Ok(answer), Err)),
                _ => {}
            }
        }
    }

    fn send(&mut self, kind: u8, body: &[u8]) -> io::Result<()> {
        let length = (body.len() as u32 + 4).to_be_bytes();
        self.stream.get_mut().write_all(&[&[kind][..], &length, body].concat())
    }

    fn read(&mut self) -> io::Result<(u8, Vec<u8>)> {
        let mut head = [0; 5];
        self.stream.read_exact(&mut head)?;
        let length = (u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize).saturating_sub(4);
        let mut body = vec![0; if length > MAX_MESSAGE { 0 } else { length }];
        self.stream.read_exact(&mut body)?;
        if length > MAX_MESSAGE {
            io::copy(&mut self.stream.by_ref().take(length as u64), &mut io::sink())?;
        }
        Ok((head[0], body))
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim_end_matches('\0').to_string()
}

fn row(body: &[u8]) -> Vec<Option<String>> {
    let mut rest = body.get(2..).unwrap_or_default();
    let mut cells = Vec::new();
    while let Some((length, after)) = rest.split_first_chunk::<4>() {
        // -1 is NULL.
        let length = usize::try_from(i32::from_be_bytes(*length)).ok();
        let (cell, after) = after.split_at(length.unwrap_or(0).min(after.len()));
        cells.push(length.map(|_| text(cell)));
        rest = after;
    }
    cells
}

impl Problem {
    /// The fields of an error or a notice: a letter, and text that a NUL ends.
    fn from_fields(body: &[u8]) -> Box<Problem> {
        let mut p = Problem::ended(Ended::Refused, "");
        for field in body.split(|b| *b == 0).filter(|f| !f.is_empty()) {
            let value = text(&field[1..]);
            match field[0] {
                b'C' => p.code = value,
                b'M' => p.message = value,
                b'D' | b'H' => p.detail = format!("{}{value}\n", p.detail),
                b'q' => p.detail = format!("{}in: {value}\n", p.detail),
                b'W' => p.context = value,
                b't' => p.table = value,
                b'c' => p.column = value,
                b'n' => p.constraint = value,
                _ => {}
            }
        }
        match p.code.as_str() {
            "57014" => p.ended = Ended::Overdue,
            "57P01" | "57P02" | "57P03" => p.ended = Ended::Disturbed,
            _ => {}
        }
        p
    }
}
