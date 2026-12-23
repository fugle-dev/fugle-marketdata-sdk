//! A forked child can make requests on the thread that forked, directly and
//! through a proxy (#444).
//!
//! A file of its own, so that no other test's threads are around at the fork.
#![cfg(unix)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use marketdata_core::proxy::ProxyConfig;
use marketdata_core::{Auth, RestClient};

/// Answers every request with `{}`, and as a proxy also every `CONNECT`.
fn serve() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            thread::spawn(move || {
                let (mut head, mut byte) = (Vec::new(), [0]);
                while matches!(stream.read(&mut byte), Ok(1)) {
                    head.push(byte[0]);
                    if head.ends_with(b"\r\n\r\n") {
                        let answer: &[u8] = if head.starts_with(b"CONNECT ") {
                            b"HTTP/1.1 200 OK\r\n\r\n"
                        } else {
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}"
                        };
                        let _ = stream.write_all(answer);
                        head.clear();
                    }
                }
            });
        }
    });
    port
}

/// The wait statuses of ten children that make requests with `client`, which
/// has made some in the parent.
fn fork_children(client: &RestClient) -> Vec<i32> {
    let request = || client.get_json::<&str, &str>(&["q"], &[]);
    // Several, as whether a lookup has to park depends on timing.
    for _ in 0..5 {
        request().expect("in the parent");
    }
    (0..10)
        .map(|_| {
            // SAFETY: the child makes requests and leaves with `_exit`; the
            // `alarm` ends one that hangs.
            unsafe {
                let pid = libc::fork();
                assert!(pid >= 0, "fork failed");
                if pid == 0 {
                    libc::alarm(10);
                    let answered = (0..3).all(|_| request().is_ok());
                    libc::_exit(if answered { 0 } else { 1 });
                }
                let mut status = 0;
                assert_eq!(libc::waitpid(pid, &mut status, 0), pid);
                status
            }
        })
        .collect()
}

/// On macOS a child dies with `SIGTRAP` if the lookup parks a thread that had
/// been parked before the fork, as ureq's own resolver does. It does so for
/// the address of a proxy too, an IP address included.
///
/// One test, so that nothing else runs at the fork.
#[test]
fn a_forked_child_can_make_requests() {
    let port = serve();
    let direct = RestClient::new(Auth::ApiKey("k".into()))
        .base_url(&format!("http://localhost:{port}"))
        .proxy_config(ProxyConfig::Disabled);
    let through = |proxy: &str| {
        let url = Some(format!("http://{proxy}:{port}"));
        RestClient::new(Auth::ApiKey("k".into()))
            .base_url("http://proxied.test")
            .proxy_config(ProxyConfig::Vars { http: url.clone(), https: url, no_proxy: None })
    };
    let results = [
        ("a host name", fork_children(&direct)),
        ("a proxy by its IP address", fork_children(&through("127.0.0.1"))),
        ("a proxy by its host name", fork_children(&through("localhost"))),
    ];
    for (what, statuses) in results {
        assert_eq!(statuses, [0; 10], "{what}: wait statuses of the children");
    }
}
