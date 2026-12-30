//! Where Recodeing's own servers listen: the dashboard, what it opens for a phone or a guest, the browser it
//! drives, and the terminal's bridge.
//!
//! Whoever reaches one of them can answer for the person. A command in the sandbox may have the network and
//! must not reach them all the same. So each leaves a record here while it runs, and the sandbox refuses what
//! is recorded. The folder is in the person's data folder, which commands cannot write.
//!
//! A record is an empty file. Its name says where the server listens and in which process, `port-52341-4711`
//! or `socket-2f746d702f61-4711` with the path in hex, so it is never half written. The server holds the lock
//! of the file ([`crate::watch_lock`]): one that was left behind is told from one that counts, and whoever
//! looks next removes it.
//!
//! # Limits
//!
//! - What a command may reach is settled when it starts. A server that starts later is not kept from it.
//! - A server with another data folder (`RECODE_HOME`), or of a version before this one, is not found here.
//! - Files with other names are left alone, such as one that a newer version may write.

use crate::watch_lock::{self, Watch, Watched};
use recode_core::Coded;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// How long a server waits for its record while others look at the file.
const PATIENCE: Duration = Duration::from_secs(2);

/// Where one server listens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Server {
    Port(u16),
    Socket(PathBuf),
}

/// Where all of them listen, in no particular order.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Servers {
    pub ports: Vec<u16>,
    pub sockets: Vec<PathBuf>,
}

/// The record of a server. It is gone when this is dropped, or when the program ends.
#[derive(Debug)]
pub struct Record {
    file: PathBuf,
    watch: Option<Watch>,
}

impl Drop for Record {
    fn drop(&mut self) {
        if let Some(watch) = self.watch.take() {
            watch_lock::finish(&self.file, watch);
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ServersError {
    #[error(
        "cannot note in {folder} where Recodeing listens, so commands could not be kept away from it: {source}"
    )]
    Record { folder: String, source: io::Error },
    #[error("cannot read in {folder} where Recodeing itself listens: {source}")]
    Read { folder: String, source: io::Error },
}

impl Coded for ServersError {
    fn code(&self) -> &'static str {
        match self {
            Self::Record { .. } => "own_server_record_failed",
            Self::Read { .. } => "own_servers_unreadable",
        }
    }
}

impl Server {
    fn name(&self) -> io::Result<String> {
        let process = std::process::id();
        match self {
            Self::Port(port) => Ok(format!("port-{port}-{process}")),
            Self::Socket(socket) => {
                let socket = std::path::absolute(socket)?;
                let text = socket.to_str().ok_or(io::ErrorKind::InvalidFilename)?;
                Ok(format!("socket-{}-{process}", hex::encode(text)))
            }
        }
    }

    /// `None` for a file that is no record.
    fn of_name(name: &str) -> Option<Self> {
        let mut parts = name.split('-');
        let (kind, place, process) = (parts.next()?, parts.next()?, parts.next()?);
        if parts.next().is_some() || process.parse::<u32>().is_err() {
            return None;
        }
        match kind {
            "port" => place.parse().ok().filter(|port| *port != 0).map(Self::Port),
            "socket" => {
                let path = String::from_utf8(hex::decode(place).ok()?).ok()?;
                Some(Self::Socket(path.into()))
            }
            _ => None,
        }
    }
}

/// Notes in `folder` that `server` listens, for as long as the record is kept.
pub fn record(folder: &Path, server: &Server) -> Result<Record, ServersError> {
    let failed = |source| ServersError::Record {
        folder: folder.display().to_string(),
        source,
    };
    let file = folder.join(server.name().map_err(failed)?);
    let give_up = Instant::now() + PATIENCE;
    loop {
        match watch_lock::watch(&file) {
            // Someone who looked just before the lock was ours took the file for one left behind, and has
            // removed it.
            Ok(watch) if file.exists() => {
                let watch = Some(watch);
                return Ok(Record { file, watch });
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
            Err(error) => return Err(failed(error)),
        }
        if Instant::now() > give_up {
            return Err(failed(io::ErrorKind::WouldBlock.into()));
        }
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// The servers that listen now. Records that were left behind are removed.
pub fn running(folder: &Path) -> Result<Servers, ServersError> {
    let failed = |source| ServersError::Read {
        folder: folder.display().to_string(),
        source,
    };
    let entries = match fs::read_dir(folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Servers::default()),
        Err(error) => return Err(failed(error)),
    };
    let mut found = Servers::default();
    for entry in entries {
        let entry = entry.map_err(failed)?;
        let Some(server) = entry.file_name().to_str().and_then(Server::of_name) else {
            continue;
        };
        match watch_lock::look(&entry.path()) {
            Ok(Watched::NoLonger(watch)) => watch_lock::finish(&entry.path(), watch),
            Ok(Watched::Never) => {}
            // One that cannot be looked at may be running: to refuse it costs less than to miss it.
            Ok(Watched::Yes) | Err(_) => match server {
                Server::Port(port) => found.ports.push(port),
                Server::Socket(socket) => found.sockets.push(socket),
            },
        }
    }
    found.ports.sort_unstable();
    found.ports.dedup();
    found.sockets.sort();
    found.sockets.dedup();
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_server_is_found_for_as_long_as_it_runs() {
        let data = tempfile::tempdir().unwrap();
        let folder = data.path().join("servers");
        assert_eq!(running(&folder).unwrap(), Servers::default());

        let page = record(&folder, &Server::Port(52341)).unwrap();
        let bridge = record(&folder, &Server::Socket("/tmp/a b/tui-1.sock".into())).unwrap();
        let found = running(&folder).unwrap();
        assert_eq!(found.ports, [52341]);
        assert_eq!(found.sockets, [Path::new("/tmp/a b/tui-1.sock")]);

        drop(page);
        assert!(running(&folder).unwrap().ports.is_empty());
        drop(bridge);
        assert_eq!(running(&folder).unwrap(), Servers::default());
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 0);
    }

    #[test]
    fn records_left_behind_are_removed_and_other_files_are_not() {
        let data = tempfile::tempdir().unwrap();
        let left = ["port-4000-1", "socket-2f61-1"];
        let others = [
            "notes.txt",
            "port-4000",
            "port-0-1",
            "port-70000-1",
            "port-4000-x",
            "port-4000-1-2",
            "socket-zz-1",
            "pipe-4000-1",
        ];
        for name in left.iter().chain(&others) {
            fs::write(data.path().join(name), "").unwrap();
        }

        assert_eq!(running(data.path()).unwrap(), Servers::default());

        for name in left {
            assert!(!data.path().join(name).exists(), "{name}");
        }
        for name in others {
            assert!(data.path().join(name).exists(), "{name}");
        }
    }

    /// Whoever looks removes what nobody holds, and a record that is just being made is held a moment later.
    #[test]
    fn a_record_that_was_made_is_found_however_many_look() {
        let data = tempfile::tempdir().unwrap();
        let done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|scope| {
            for _ in 0..3 {
                scope.spawn(|| {
                    while !done.load(std::sync::atomic::Ordering::Relaxed) {
                        running(data.path()).unwrap();
                    }
                });
            }
            let servers: Vec<_> = (1..=4u16)
                .map(|number| {
                    let folder = data.path();
                    scope.spawn(move || {
                        for turn in 0..100 {
                            let port = number * 1000 + turn;
                            let held = record(folder, &Server::Port(port)).unwrap();
                            let found = running(folder).unwrap().ports;
                            assert!(found.contains(&port), "{port} is missing: {found:?}");
                            drop(held);
                        }
                    })
                })
                .collect();
            let failed = servers.into_iter().any(|server| server.join().is_err());
            done.store(true, std::sync::atomic::Ordering::Relaxed);
            assert!(!failed);
        });
        assert_eq!(running(data.path()).unwrap(), Servers::default());
    }

    #[test]
    fn a_folder_that_cannot_be_used_is_an_error() {
        let data = tempfile::tempdir().unwrap();
        let folder = data.path().join("servers");
        fs::write(&folder, "not a folder").unwrap();

        let read = running(&folder).unwrap_err();
        assert_eq!(read.code(), "own_servers_unreadable");
        assert!(read.to_string().contains("servers"), "{read}");
        let recorded = record(&folder, &Server::Port(4000)).unwrap_err();
        assert_eq!(recorded.code(), "own_server_record_failed");
    }
}
