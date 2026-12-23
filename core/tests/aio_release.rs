//! What a closed async client that is still referenced keeps of the runtime
//! it was connected on (#458). In a file of its own: it counts the process's
//! file descriptors.

#![cfg(all(feature = "tokio-comp", unix))]

use marketdata_core::aio::WebSocketClient;
use marketdata_core::{AuthRequest, ConnectionConfig, ReconnectionConfig};
use std::net::TcpListener;
use std::time::{Duration, Instant};
use tokio::runtime::{Builder, Runtime};
use tungstenite::Message;

const CLIENTS: usize = 20;

#[derive(Debug, Clone, Copy)]
enum Close {
    /// `force_close()` after the server's final close, as the Python client.
    ForceAfterTheEnd,
    Force,
    Shutdown,
}

fn descriptors() -> usize {
    std::fs::read_dir("/dev/fd").expect("/dev/fd").count()
}

/// Authenticates, then closes the connection or never answers again.
fn server(closes: bool) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let url = format!("ws://{}", listener.local_addr().expect("addr"));
    std::thread::spawn(move || {
        for tcp in listener.incoming() {
            let tcp = tcp.expect("accept");
            std::thread::spawn(move || {
                let Ok(mut ws) = tungstenite::accept(tcp) else { return };
                let _ = ws.read(); // auth
                let _ = ws.send(Message::Text(r#"{"event":"authenticated"}"#.into()));
                if closes {
                    let _ = ws.close(None);
                    while ws.read().is_ok() {}
                } else {
                    // Until the client is gone, without answering its Close.
                    use std::io::Read;
                    let mut buffer = [0; 1024];
                    while matches!(ws.get_mut().read(&mut buffer), Ok(n) if n > 0) {}
                }
            });
        }
    });
    url
}

fn runtime() -> Runtime {
    Builder::new_multi_thread().worker_threads(1).enable_all().build().expect("runtime")
}

#[test]
fn a_closed_client_keeps_no_descriptor_of_its_runtime() {
    for how in [Close::ForceAfterTheEnd, Close::Force, Close::Shutdown] {
        let url = server(matches!(how, Close::ForceAfterTheEnd));
        let caller = runtime();
        let before = descriptors();
        let mut kept = Vec::new();
        for _ in 0..CLIENTS {
            let own = runtime();
            let config = ConnectionConfig::new(url.clone(), AuthRequest::with_api_key("test-key"));
            let client = WebSocketClient::with_reconnection_config(config, ReconnectionConfig::disabled());
            own.block_on(client.connect()).expect("connect");
            // On another runtime than the client's.
            caller.block_on(async {
                match how {
                    Close::ForceAfterTheEnd => {
                        while !client.is_closed_sync() {
                            tokio::time::sleep(Duration::from_millis(2)).await;
                        }
                        client.force_close().await.expect("close");
                    }
                    Close::Force => client.force_close().await.expect("close"),
                    Close::Shutdown => {
                        client.shutdown_with_timeout(Duration::from_millis(60)).await.expect("close");
                    }
                }
            });
            drop(own);
            kept.push(client);
        }
        // A few for what else goes on; a runtime has three or more of them.
        let deadline = Instant::now() + Duration::from_secs(10);
        while descriptors() > before + 5 {
            let now = descriptors();
            assert!(Instant::now() < deadline, "{how:?}: {before} descriptors became {now}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}
