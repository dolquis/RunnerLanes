//! An HTTP server for one test. It offers to keep each connection, but answers
//! only one request on it. A client that uses it again gets no answer.

use serde_json::Value;
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub struct Request {
    pub method: String,
    pub path: String,
    /// Names are lowercase.
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
}

#[derive(Clone)]
pub struct Reply {
    /// `None` closes the connection without an answer.
    pub status: Option<u16>,
    headers: String,
    body: Vec<u8>,
    /// Close the connection one byte before the end of the body, or inside the
    /// headers if the status allows no body.
    cut: bool,
    /// Time before each byte of the body.
    pace: Duration,
}

impl Reply {
    pub fn empty(status: u16) -> Self {
        Self {
            status: Some(status),
            headers: String::new(),
            body: Vec::new(),
            cut: false,
            pace: Duration::ZERO,
        }
    }

    pub fn json(status: u16, body: Value) -> Self {
        Self {
            // These two have no body.
            body: if status == 204 || status == 304 {
                Vec::new()
            } else {
                body.to_string().into_bytes()
            },
            ..Self::empty(status)
        }
    }

    pub fn hang_up() -> Self {
        Self {
            status: None,
            ..Self::empty(0)
        }
    }

    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers += &format!("{name}: {value}\r\n");
        self
    }

    /// Add spaces, which do not change the meaning of the body.
    pub fn pad(mut self, spaces: usize) -> Self {
        self.body.resize(self.body.len() + spaces, b' ');
        self
    }

    pub fn cut(mut self) -> Self {
        self.cut = true;
        self
    }

    pub fn slow(mut self, pace: Duration) -> Self {
        self.pace = pace;
        self
    }

    fn write(&self, stream: &mut TcpStream) -> io::Result<()> {
        let Some(status) = self.status else {
            return Ok(());
        };
        write!(stream, "HTTP/1.1 {status} Synthetic\r\n{}", self.headers)?;
        if status != 204 {
            let length = self.body.len() + usize::from(self.cut);
            write!(stream, "content-length: {length}\r\n")?;
        } else if self.cut {
            return Ok(());
        }
        write!(stream, "\r\n")?;
        if self.pace.is_zero() {
            return stream.write_all(&self.body);
        }
        for byte in &self.body {
            thread::sleep(self.pace);
            stream.write_all(&[*byte])?;
        }
        Ok(())
    }
}

pub struct Server {
    pub base: String,
    requests: Arc<Mutex<Vec<Request>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Server {
    pub fn new(mut answer: impl FnMut(&Request) -> Reply + Send + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (log, stopped) = (requests.clone(), stop.clone());
        let thread = thread::spawn(move || {
            let mut kept = Vec::new();
            for stream in listener.incoming() {
                if stopped.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(mut stream) = stream else { continue };
                // A client that gives up is part of some tests.
                let _ = stream.set_read_timeout(Some(Duration::from_secs(10)));
                if let Ok(request) = read(&stream) {
                    log.lock().unwrap().push(request.clone());
                    let reply = answer(&request);
                    let complete = reply.status.is_some() && !reply.cut;
                    if reply.write(&mut stream).is_ok() && complete {
                        kept.push(stream);
                    }
                }
            }
        });
        Self {
            base,
            requests,
            stop,
            thread: Some(thread),
        }
    }

    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the thread, so that it sees the flag. This fails while the system has
        // no free port. Then leave the thread behind instead of waiting for ever.
        let address = self.base.trim_start_matches("http://");
        let end = Instant::now() + Duration::from_secs(5);
        let mut awake = TcpStream::connect(address).is_ok();
        while !awake && Instant::now() < end {
            thread::sleep(Duration::from_millis(50));
            awake = TcpStream::connect(address).is_ok();
        }
        let result = awake.then(|| self.thread.take().unwrap().join());
        if !thread::panicking() {
            result
                .expect("no connection to the synthetic API")
                .expect("the synthetic API failed");
        }
    }
}

fn read(stream: &TcpStream) -> io::Result<Request> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let words: Vec<&str> = line.split_whitespace().collect();
    let [method, path, "HTTP/1.1"] = words[..] else {
        return Err(invalid());
    };
    let (method, path) = (method.to_owned(), path.to_owned());
    let mut headers = BTreeMap::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line)?;
        if line.trim_end().is_empty() {
            break;
        }
        let (name, value) = line.split_once(':').ok_or_else(invalid)?;
        headers.insert(name.to_lowercase(), value.trim().to_owned());
    }
    let length = headers.get("content-length");
    let length = length.map_or(Ok(0), |length| length.parse().map_err(|_| invalid()))?;
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    Ok(Request {
        method,
        path,
        headers,
        body,
    })
}
