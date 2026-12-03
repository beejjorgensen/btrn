//! Fake NNTP server helpers shared by the protocol, loader, and reader
//! tests.

use crate::nntp::{NntpError, NntpSession};
use std::io::BufRead;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

/// How long a fake server waits for the client's next command, so a client
/// that skips a command fails the test instead of hanging the suite.
const SERVER_READ_TIMEOUT: Duration = Duration::from_secs(5);

/// Starts a one-connection server on a local port that runs `handler` on
/// the accepted socket.
pub(crate) fn fake_server(
    handler: impl FnOnce(TcpStream) + Send + 'static,
) -> (SocketAddr, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let server = thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(SERVER_READ_TIMEOUT)).unwrap();
        handler(stream);
    });
    (address, server)
}

/// A plaintext session to a [`fake_server`].
pub(crate) fn connect(address: SocketAddr) -> Result<NntpSession, NntpError> {
    NntpSession::connect(
        "127.0.0.1",
        address.port(),
        false,
        Duration::from_secs(2),
        Duration::from_secs(5),
    )
}

/// Reads the client's next command line and checks it is `expected`.
pub(crate) fn read_command(reader: &mut impl BufRead, expected: &str) {
    let mut command = String::new();
    reader.read_line(&mut command).unwrap();
    assert_eq!(command, format!("{expected}\r\n"));
}

/// A path under the system temporary directory that no other test or run
/// uses, not yet created. Tests remove it when they pass; a stale one from a
/// failed run cannot collide with it.
pub(crate) fn unique_temp_path(label: &str) -> std::path::PathBuf {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    std::env::temp_dir().join(format!(
        "btrn-{label}-{}-{nanos}-{}",
        std::process::id(),
        SEQUENCE.fetch_add(1, Ordering::Relaxed)
    ))
}
