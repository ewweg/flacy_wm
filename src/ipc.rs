use crate::{AnvilState, state::Backend};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use smithay::reexports::calloop::channel;
use std::{
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};

#[derive(Debug)]
pub struct Request {
    pub args: Vec<String>,
    pub reply: mpsc::SyncSender<Value>,
}

#[derive(Debug)]
pub(crate) struct SocketGuard {
    path: PathBuf,
    device: u64,
    inode: u64,
    // Keep the sidecar locked until the socket has been removed. The lock file
    // stays in place so every startup locks the same inode, including recovery
    // after an earlier compositor crashed.
    _lock: File,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        if let Ok(metadata) = std::fs::symlink_metadata(&self.path)
            && metadata.file_type().is_socket()
            && metadata.dev() == self.device
            && metadata.ino() == self.inode
        {
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub fn socket_path(name: &str) -> Result<PathBuf> {
    ensure!(
        !name.is_empty()
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
        "instance name must contain letters, digits, '-' or '_'"
    );
    Ok(
        PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is required")?)
            .join(format!("flacy-{name}.sock")),
    )
}

pub fn install<B: Backend>(state: &mut AnvilState<B>, name: &str) -> Result<PathBuf> {
    let path = match crate::runtime::SETTINGS
        .get()
        .and_then(|settings| settings.socket.clone())
    {
        Some(path) => path,
        None => socket_path(name)?,
    };
    let (listener, guard) = bind_socket(&path)?;
    let (sender, receiver) = channel::channel::<Request>();
    state
        .handle
        .insert_source(receiver, |event, _, state| {
            if let channel::Event::Msg(request) = event {
                if let [command, kind, text] = request.args.as_slice()
                    && command == "input"
                    && kind == "text"
                {
                    if let Err(error) = state.inject_text_async(text, request.reply.clone()) {
                        reply(&request.reply, Err(error));
                    }
                } else {
                    reply(&request.reply, state.command(&request.args));
                }
            }
        })
        .map_err(|e| anyhow::anyhow!("install IPC: {e:?}"))?;
    let connections = connection_workers(sender)?;
    std::thread::Builder::new()
        .name("flacy-ipc".into())
        .spawn(move || {
            for connection in listener.incoming() {
                let stream = match connection {
                    Ok(stream) => stream,
                    Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
                    Err(error) => {
                        tracing::warn!(%error, "IPC listener stopped");
                        break;
                    }
                };
                if let Err(error) = connections.try_send(stream) {
                    let mut stream = match error {
                        mpsc::TrySendError::Full(stream) => stream,
                        mpsc::TrySendError::Disconnected(_) => break,
                    };
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let _ = writeln!(
                        stream,
                        "{}",
                        serde_json::json!({"ok": false, "error": "too many pending IPC requests"})
                    );
                }
            }
        })?;
    state.flacy.socket_guard = Some(guard);
    Ok(path)
}

fn bind_socket(path: &Path) -> Result<(UnixListener, SocketGuard)> {
    let mut lock_path = path.as_os_str().to_owned();
    lock_path.push(".lock");
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(smithay::reexports::rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(Path::new(&lock_path))
        .with_context(|| format!("open IPC lock for {}", path.display()))?;
    lock.try_lock()
        .with_context(|| format!("instance at {} is already running or locked", path.display()))?;

    match std::fs::symlink_metadata(path) {
        Ok(metadata) => {
            ensure!(
                metadata.file_type().is_socket(),
                "{} is not a socket",
                path.display()
            );
            match UnixStream::connect(path) {
                Ok(_) => anyhow::bail!("instance at {} is already running", path.display()),
                Err(error) if error.kind() == std::io::ErrorKind::ConnectionRefused => {
                    std::fs::remove_file(path)?;
                }
                Err(error) => {
                    return Err(error).with_context(|| format!("inspect {}", path.display()));
                }
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).with_context(|| format!("inspect {}", path.display())),
    }
    let listener = UnixListener::bind(path)?;
    let metadata = std::fs::symlink_metadata(path)?;
    let guard = SocketGuard {
        path: path.to_owned(),
        device: metadata.dev(),
        inode: metadata.ino(),
        _lock: lock,
    };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok((listener, guard))
}

// A partial request or paced text input must not block unrelated clients. Keep
// both the number of workers and their queue bounded while the event loop still
// executes all compositor commands on its own thread.
fn connection_workers(sender: channel::Sender<Request>) -> Result<mpsc::SyncSender<UnixStream>> {
    const WORKERS: usize = 8;
    let (connections, receiver) = mpsc::sync_channel::<UnixStream>(WORKERS);
    let receiver = Arc::new(Mutex::new(receiver));
    for index in 0..WORKERS {
        let receiver = receiver.clone();
        let sender = sender.clone();
        std::thread::Builder::new()
            .name(format!("flacy-ipc-{index}"))
            .spawn(move || {
                loop {
                    let connection = receiver.lock().unwrap().recv();
                    let Ok(mut stream) = connection else { break };
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let response = handle_connection(&stream, &sender).unwrap_or_else(
                        |error| serde_json::json!({"ok": false, "error": error.to_string()}),
                    );
                    let _ = writeln!(stream, "{response}");
                }
            })?;
    }
    Ok(connections)
}

fn handle_connection(stream: &UnixStream, sender: &channel::Sender<Request>) -> Result<Value> {
    let mut line = String::new();
    BufReader::new(stream.take(65537)).read_line(&mut line)?;
    ensure!(
        line.len() <= 65536 && line.ends_with('\n'),
        "request must be a JSON array followed by newline, at most 64 KiB"
    );
    let args = serde_json::from_str::<Vec<String>>(&line)?;
    let (reply, receiver) = mpsc::sync_channel(1);
    sender
        .send(Request { args, reply })
        .context("compositor stopped")?;
    receiver
        .recv_timeout(Duration::from_secs(30))
        .context("compositor did not respond")
}

fn encode_request(args: &[String]) -> Result<String> {
    let mut request = serde_json::to_string(args)?;
    request.push('\n');
    ensure!(request.len() <= 65536, "IPC request exceeds 64 KiB");
    Ok(request)
}

pub fn send(path: &Path, args: Vec<String>) -> Result<Value> {
    let request = encode_request(&args)?;
    let mut stream = UnixStream::connect(path)
        .with_context(|| format!("connect {} (start flacy run first)", path.display()))?;
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    stream.write_all(request.as_bytes())?;
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line)?;
    let response: Value = serde_json::from_str(&line)?;
    ensure!(
        response["ok"] == true,
        "{}",
        response["error"].as_str().unwrap_or("invalid IPC response")
    );
    Ok(response["result"].clone())
}

pub(crate) fn reply(sender: &mpsc::SyncSender<Value>, result: Result<Value>) {
    let response = match result {
        Ok(value) => serde_json::json!({"ok": true, "result": value}),
        Err(error) => serde_json::json!({"ok": false, "error": format!("{error:#}")}),
    };
    let _ = sender.send(response);
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestSocket {
        directory: PathBuf,
        path: PathBuf,
    }

    impl TestSocket {
        fn new(name: &str) -> Self {
            let directory = std::env::temp_dir().join(format!(
                "flacy-ipc-{}-{name}",
                std::process::id()
            ));
            std::fs::create_dir(&directory).unwrap();
            let path = directory.join("ipc.sock");
            Self { directory, path }
        }
    }

    impl Drop for TestSocket {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.directory);
        }
    }

    #[test]
    fn socket_startup_preserves_existing_files_and_live_instances() {
        let socket = TestSocket::new("existing");
        let path = &socket.path;
        std::fs::write(path, "keep this file").unwrap();
        assert!(bind_socket(path).is_err());
        assert_eq!(std::fs::read_to_string(path).unwrap(), "keep this file");
        std::fs::remove_file(path).unwrap();

        let (listener, owner) = bind_socket(path).unwrap();
        assert!(bind_socket(path).is_err());
        drop(listener);
        // A bound listener's owner still excludes takeover after the listener
        // closes, until its compositor has completed cleanup.
        assert!(bind_socket(path).is_err());
        drop(owner);
        assert!(!path.exists());

        // A socket left by a crashed process can be recovered.
        drop(UnixListener::bind(path).unwrap());
        let (listener, owner) = bind_socket(path).unwrap();
        assert_eq!(
            std::fs::metadata(path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        drop(listener);
        drop(owner);
        assert!(!path.exists());
    }

    #[test]
    fn simultaneous_stale_socket_recovery_keeps_one_live_instance() {
        const CONTENDERS: usize = 8;
        let socket = TestSocket::new("concurrent");
        drop(UnixListener::bind(&socket.path).unwrap());
        let start = Arc::new(std::sync::Barrier::new(CONTENDERS + 1));
        let release = Arc::new(std::sync::Barrier::new(CONTENDERS + 1));
        let (results, receiver) = mpsc::channel();
        let threads = (0..CONTENDERS)
            .map(|_| {
                let path = socket.path.clone();
                let start = start.clone();
                let release = release.clone();
                let results = results.clone();
                std::thread::spawn(move || {
                    start.wait();
                    let bound = bind_socket(&path);
                    results.send(bound.is_ok()).unwrap();
                    release.wait();
                    drop(bound);
                })
            })
            .collect::<Vec<_>>();
        start.wait();
        let successes = (0..CONTENDERS)
            .map(|_| receiver.recv_timeout(Duration::from_secs(5)).unwrap())
            .filter(|success| *success)
            .count();
        let reachable = UnixStream::connect(&socket.path).is_ok();
        release.wait();
        for thread in threads {
            thread.join().unwrap();
        }
        assert_eq!(successes, 1);
        assert!(reachable, "the sole recovered instance must remain reachable");
        assert!(!socket.path.exists());
    }

    #[test]
    fn old_socket_owner_does_not_remove_a_replacement() {
        let socket = TestSocket::new("replacement");
        let (listener, owner) = bind_socket(&socket.path).unwrap();
        std::fs::remove_file(&socket.path).unwrap();
        let replacement = UnixListener::bind(&socket.path).unwrap();
        drop(listener);
        drop(owner);
        assert!(UnixStream::connect(&socket.path).is_ok());
        assert!(bind_socket(&socket.path).is_err());
        drop(replacement);
    }

    #[test]
    fn unfinished_request_does_not_block_other_clients() {
        let (sender, receiver) = channel::channel::<Request>();
        let connections = connection_workers(sender).unwrap();
        let (mut idle_client, idle_server) = UnixStream::pair().unwrap();
        idle_client.write_all(b"[").unwrap();
        connections.send(idle_server).unwrap();

        let (mut client, server) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        connections.send(server).unwrap();
        client.write_all(b"[\"status\"]\n").unwrap();
        let handler = std::thread::spawn(move || {
            let request = receiver.recv().unwrap();
            assert_eq!(request.args, ["status"]);
            reply(&request.reply, Ok(serde_json::json!({"ready": true})));
        });
        let mut response = String::new();
        BufReader::new(client).read_line(&mut response).unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&response).unwrap()["result"]["ready"],
            true
        );
        handler.join().unwrap();
        drop(idle_client);
        drop(connections);
    }

    #[test]
    fn request_limit_includes_json_escaping_and_newline() {
        assert_eq!(encode_request(&["a".repeat(65531)]).unwrap().len(), 65536);
        assert!(encode_request(&["a".repeat(65532)]).is_err());
        assert!(encode_request(&["\n".repeat(32766)]).is_err());
        assert!(encode_request(&["я".repeat(32766)]).is_err());
    }
}
