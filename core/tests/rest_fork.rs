//! A forked child can look up a host name on the thread that forked (#444).
//!
//! A file of its own, so that no other test's threads are around at the fork.
#![cfg(unix)]

use std::io::{Read, Write};
use std::net::TcpListener;
use std::thread;

use marketdata_core::proxy::ProxyConfig;
use marketdata_core::{Auth, RestClient};

/// On macOS a child dies with `SIGTRAP` if the lookup parks a thread that had
/// been parked before the fork, as ureq's own resolver does.
#[test]
fn a_forked_child_can_look_up_a_host_name() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    thread::spawn(move || {
        for mut stream in listener.incoming().flatten() {
            thread::spawn(move || {
                while matches!(stream.read(&mut [0; 4096]), Ok(n) if n > 0) {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n{}");
                }
            });
        }
    });
    let client = RestClient::new(Auth::ApiKey("k".into()))
        .base_url(&format!("http://localhost:{port}"))
        .proxy_config(ProxyConfig::Disabled);
    let request = || client.get_json::<&str, &str>(&["q"], &[]);
    // Several, as whether a lookup has to park depends on timing.
    for _ in 0..5 {
        request().expect("in the parent");
    }
    let statuses: Vec<i32> = (0..10)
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
        .collect();
    assert_eq!(statuses, [0; 10], "wait statuses of the children");
}
