//! A blocking `CONNECT` proxy on `127.0.0.1`, one thread per connection.
//!
//! Whatever host a `CONNECT` names, the tunnel goes to `127.0.0.1:<port>`, so
//! a test that targets a name nothing resolves (`proxied.test`) shows the
//! client leaves the lookup to the proxy.
//!
//! Std only: `src/rest/http_tests.rs` includes it too.

#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

/// What the proxy does with a `CONNECT`.
#[derive(Clone)]
pub enum Mode {
    /// Open the tunnel.
    Tunnel,
    /// Open the tunnel only for this `Proxy-Authorization` value; 407 else.
    Require(String),
    /// Answer with this status.
    Reject(u16),
    /// Read the request and never answer.
    Silent,
    /// Answer 200, then forward nothing.
    Deaf,
}

/// One `CONNECT` the proxy received.
#[derive(Debug, Clone)]
pub struct Connect {
    /// The request line.
    pub line: String,
    /// The `Proxy-Authorization` value.
    pub authorization: Option<String>,
}

pub struct TestProxy {
    pub port: u16,
    pub connects: Arc<Mutex<Vec<Connect>>>,
    /// Signalled when a client leaves a `Silent` connection.
    pub abandoned: mpsc::Receiver<()>,
}

impl TestProxy {
    pub fn start(mode: Mode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind proxy");
        let port = listener.local_addr().expect("proxy address").port();
        let connects = Arc::new(Mutex::new(Vec::new()));
        let (abandoned_tx, abandoned) = mpsc::channel();
        let log = Arc::clone(&connects);
        thread::spawn(move || {
            for client in listener.incoming().flatten() {
                let (mode, log, gone) = (mode.clone(), Arc::clone(&log), abandoned_tx.clone());
                thread::spawn(move || serve(client, &mode, &log, &gone));
            }
        });
        Self { port, connects, abandoned }
    }

    /// The proxy's URL, with `userinfo` if not empty.
    pub fn url(&self, userinfo: &str) -> String {
        let at = if userinfo.is_empty() { "" } else { "@" };
        format!("http://{userinfo}{at}127.0.0.1:{}", self.port)
    }

    pub fn lines(&self) -> Vec<String> {
        self.connects.lock().unwrap().iter().map(|c| c.line.clone()).collect()
    }

    pub fn authorizations(&self) -> Vec<Option<String>> {
        self.connects.lock().unwrap().iter().map(|c| c.authorization.clone()).collect()
    }
}

fn serve(mut client: TcpStream, mode: &Mode, log: &Mutex<Vec<Connect>>, gone: &mpsc::Sender<()>) {
    let mut head = Vec::new();
    let mut byte = [0];
    // A byte at a time, so nothing of the tunnel is read with the header.
    while !head.ends_with(b"\r\n\r\n") {
        if !matches!(client.read(&mut byte), Ok(1)) {
            return;
        }
        head.push(byte[0]);
    }
    let head = String::from_utf8_lossy(&head).into_owned();
    let line = head.lines().next().unwrap_or_default().to_string();
    let authorization = head.lines().find_map(|l| {
        let (name, value) = l.split_once(':')?;
        name.eq_ignore_ascii_case("proxy-authorization").then(|| value.trim().to_string())
    });
    log.lock().unwrap().push(Connect { line: line.clone(), authorization: authorization.clone() });

    let status = match mode {
        Mode::Silent => {
            while matches!(client.read(&mut byte), Ok(1)) {}
            let _ = gone.send(());
            return;
        }
        Mode::Reject(status) => Some(*status),
        Mode::Require(wanted) => (authorization.as_ref() != Some(wanted)).then_some(407),
        Mode::Tunnel => None,
        Mode::Deaf => {
            let _ = client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
            while matches!(client.read(&mut byte), Ok(1)) {}
            let _ = gone.send(());
            return;
        }
    };
    if let Some(status) = status {
        let _ = write!(client, "HTTP/1.1 {status} Refused\r\nContent-Length: 0\r\n\r\n");
        return;
    }

    let port: u16 = line
        .split(' ')
        .nth(1)
        .and_then(|authority| authority.rsplit_once(':'))
        .and_then(|(_, port)| port.parse().ok())
        .expect("CONNECT host:port");
    let Ok(server) = TcpStream::connect(("127.0.0.1", port)) else {
        let _ = client.write_all(b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\n\r\n");
        return;
    };
    if client.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").is_err() {
        return;
    }
    let (mut from_client, mut to_server) = (client.try_clone().unwrap(), server.try_clone().unwrap());
    thread::spawn(move || {
        let _ = std::io::copy(&mut from_client, &mut to_server);
        let _ = to_server.shutdown(std::net::Shutdown::Write);
    });
    let (mut from_server, mut to_client) = (server, client);
    let _ = std::io::copy(&mut from_server, &mut to_client);
    let _ = to_client.shutdown(std::net::Shutdown::Write);
}
