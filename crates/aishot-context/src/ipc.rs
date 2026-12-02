//! Local link between the browser native host and the desktop app.
//!
//! The desktop app listens on `127.0.0.1` with a random port, and writes the port plus a random
//! 256-bit token to `ipc.json` in the user-only data dir. Every message must start with that
//! token, so other local programs or web pages cannot inject page context. Connections have a
//! read timeout and a size cap, and are handled on their own thread so one slow client cannot
//! block the others.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::web_store::{WebContextMessage, WebContextStore};

pub const IPC_FILE: &str = "ipc.json";
/// Largest page-context message accepted (matches the native messaging frame cap).
pub const MAX_MESSAGE_BYTES: u64 = 1024 * 1024;
const READ_TIMEOUT: Duration = Duration::from_secs(2);
/// Whole-message limit, so a client sending one byte at a time can't hold a slot for hours.
const MESSAGE_DEADLINE: Duration = Duration::from_secs(3);
const MAX_CONCURRENT: usize = 8;

/// A connection slot, released on drop.
struct Slot(Arc<std::sync::atomic::AtomicUsize>);

impl Slot {
    fn take(active: &Arc<std::sync::atomic::AtomicUsize>) -> Self {
        active.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        Self(Arc::clone(active))
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// A reader that fails once a fixed deadline passes.
struct Deadline<R> {
    inner: R,
    deadline: std::time::Instant,
}

impl<R> Deadline<R> {
    fn new(inner: R, deadline: std::time::Instant) -> Self {
        Self { inner, deadline }
    }
}

impl<R: Read> Read for Deadline<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if std::time::Instant::now() >= self.deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "message deadline passed",
            ));
        }
        self.inner.read(buf)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IpcInfo {
    pub port: u16,
    pub token: String,
}

pub fn ipc_file(data_dir: &Path) -> PathBuf {
    data_dir.join(IPC_FILE)
}

fn random_token() -> String {
    // Two v4 UUIDs = 244 random bits from the OS RNG.
    format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    )
}

/// Constant-time compare, so the token can't be guessed byte by byte from response timing.
fn same_token(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Write `info` so only the current user can read it (`0600` on Unix; per-user ACL under
/// `%APPDATA%` on Windows).
fn write_private(path: &Path, info: &IpcInfo) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        aishot_core::security::fs::create_private_dir(dir)?;
    }
    let body = serde_json::to_vec(info).map_err(io::Error::other)?;
    let tmp = path.with_extension("json.tmp");
    // Never write through a leftover file or symlink at the temp path.
    let _ = std::fs::remove_file(&tmp);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&body)?;
    }
    #[cfg(not(unix))]
    std::fs::write(&tmp, &body)?;
    std::fs::rename(&tmp, path)
}

pub fn read_info(data_dir: &Path) -> io::Result<IpcInfo> {
    let raw = std::fs::read(ipc_file(data_dir))?;
    serde_json::from_slice(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))
}

/// One message on the wire: `<token>\n<json>`. Returns `None` if the token is wrong or the
/// message is too large or malformed.
fn read_message<R: Read>(stream: R, token: &str) -> Option<WebContextMessage> {
    let mut reader = BufReader::new(stream.take(MAX_MESSAGE_BYTES + 128));
    let mut first = String::new();
    reader.read_line(&mut first).ok()?;
    if !same_token(first.trim_end(), token) {
        return None;
    }
    let mut body = Vec::new();
    reader.read_to_end(&mut body).ok()?;
    if body.len() as u64 > MAX_MESSAGE_BYTES {
        return None;
    }
    serde_json::from_slice(&body).ok()
}

/// A running listener; dropping it does not stop the thread (the app keeps it for its lifetime).
pub struct IpcServer {
    pub addr: SocketAddr,
    pub info: IpcInfo,
}

/// Start the listener and write `ipc.json` into `data_dir`.
pub fn start_server(data_dir: &Path, store: Arc<WebContextStore>) -> io::Result<IpcServer> {
    let listener = TcpListener::bind(("127.0.0.1", 0))?;
    let addr = listener.local_addr()?;
    let info = IpcInfo {
        port: addr.port(),
        token: random_token(),
    };
    write_private(&ipc_file(data_dir), &info)?;
    let token = Arc::new(info.token.clone());
    let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    std::thread::Builder::new()
        .name("aishot-ipc".into())
        .spawn(move || {
            for stream in listener.incoming().flatten() {
                use std::sync::atomic::Ordering;
                if active.load(Ordering::Relaxed) >= MAX_CONCURRENT {
                    continue; // dropped: too many open clients
                }
                if stream.set_read_timeout(Some(READ_TIMEOUT)).is_err() {
                    continue;
                }
                // The slot is released when `slot` drops, even if the thread never starts.
                let slot = Slot::take(&active);
                let (token, store) = (Arc::clone(&token), Arc::clone(&store));
                let _ = std::thread::Builder::new()
                    .name("aishot-ipc-conn".into())
                    .spawn(move || {
                        let _slot = slot;
                        let deadline = std::time::Instant::now() + MESSAGE_DEADLINE;
                        if let Some(msg) = read_message(Deadline::new(&stream, deadline), &token) {
                            store.push(msg);
                        } else {
                            tracing::debug!(
                                "rejected a local IPC message (bad token, size, format, or too slow)"
                            );
                        }
                    });
            }
        })?;
    Ok(IpcServer { addr, info })
}

/// Send one message to the running desktop app (used by the native host).
pub fn send(info: &IpcInfo, msg: &WebContextMessage) -> io::Result<()> {
    let addr = SocketAddr::from(([127, 0, 0, 1], info.port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(1))?;
    stream.set_write_timeout(Some(READ_TIMEOUT))?;
    stream.write_all(info.token.as_bytes())?;
    stream.write_all(b"\n")?;
    serde_json::to_writer(&mut stream, msg).map_err(io::Error::other)?;
    stream.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg() -> WebContextMessage {
        WebContextMessage {
            selected: "Fourier transform".into(),
            context: "A Fourier transform decomposes a signal.".into(),
            url: "https://example.org/fft".into(),
            ..Default::default()
        }
    }

    fn wait_for(store: &WebContextStore) -> bool {
        store
            .match_selection("Fourier transform", Duration::from_secs(2))
            .is_some()
    }

    #[test]
    fn accepts_message_with_correct_token() {
        let d = tempfile::tempdir().unwrap();
        let store = Arc::new(WebContextStore::new());
        let server = start_server(d.path(), Arc::clone(&store)).unwrap();
        assert_eq!(read_info(d.path()).unwrap(), server.info);
        send(&server.info, &msg()).unwrap();
        assert!(wait_for(&store));
    }

    #[test]
    fn rejects_message_with_wrong_or_missing_token() {
        let d = tempfile::tempdir().unwrap();
        let store = Arc::new(WebContextStore::new());
        let server = start_server(d.path(), Arc::clone(&store)).unwrap();
        let forged = IpcInfo {
            port: server.info.port,
            token: "0".repeat(server.info.token.len()),
        };
        // The server closes the connection as soon as the token is wrong, so the sender may
        // see a reset; either way nothing may be stored.
        let _ = send(&forged, &msg());
        if let Ok(mut raw) = TcpStream::connect(server.addr) {
            let _ = serde_json::to_writer(&mut raw, &msg());
        }
        assert!(store
            .match_selection("Fourier transform", Duration::from_millis(300))
            .is_none());
    }

    #[test]
    fn idle_client_does_not_block_others() {
        let d = tempfile::tempdir().unwrap();
        let store = Arc::new(WebContextStore::new());
        let server = start_server(d.path(), Arc::clone(&store)).unwrap();
        let _idle = TcpStream::connect(server.addr).unwrap();
        send(&server.info, &msg()).unwrap();
        assert!(wait_for(&store));
    }

    #[test]
    fn slow_drip_reader_hits_the_deadline() {
        struct OneByte;
        impl Read for OneByte {
            fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
                std::thread::sleep(Duration::from_millis(5));
                buf[0] = b'a';
                Ok(1)
            }
        }
        let start = std::time::Instant::now();
        let r = Deadline::new(OneByte, start + Duration::from_millis(50));
        assert!(read_message(r, "token").is_none());
        assert!(start.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn slot_is_released_on_drop() {
        let active = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let slot = Slot::take(&active);
        assert_eq!(active.load(std::sync::atomic::Ordering::Relaxed), 1);
        drop(slot);
        assert_eq!(active.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[test]
    fn oversized_message_is_rejected() {
        let token = "t".repeat(64);
        let mut wire = format!("{token}\n").into_bytes();
        wire.extend(vec![b' '; (MAX_MESSAGE_BYTES + 10) as usize]);
        assert!(read_message(&wire[..], &token).is_none());
    }

    #[cfg(unix)]
    #[test]
    fn ipc_file_is_user_only() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        start_server(d.path(), Arc::new(WebContextStore::new())).unwrap();
        let mode = std::fs::metadata(ipc_file(d.path()))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
