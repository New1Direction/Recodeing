//! One Pressings server per data folder: where its files are, the port it saved, whether it is
//! running, starting it, and the gallery token.
//!
//! The server holds an exclusive lock on `serve.lock` for as long as it runs, and writes its port
//! and process id to `server.json`. The lock, not the file, says whether it runs: a crashed
//! server leaves `server.json` behind but releases the lock.

use crate::PressError;
use serde::{Deserialize, Serialize};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const START_TIMEOUT: Duration = Duration::from_secs(5);
const POLL: Duration = Duration::from_millis(50);
const HEALTH_TIMEOUT: Duration = Duration::from_secs(1);
const TOKEN_BYTES: usize = 32;

/// The files of one data folder's Pressings.
#[derive(Clone, Debug)]
pub struct Paths {
    pub dir: PathBuf,
    pub lock: PathBuf,
    pub server_json: PathBuf,
    pub token: PathBuf,
}

/// The Pressings files under `data_dir` (Recodeing's data folder).
pub fn paths(data_dir: &Path) -> Paths {
    let dir = data_dir.join("pressings");
    Paths {
        lock: dir.join("serve.lock"),
        server_json: dir.join("server.json"),
        token: dir.join("gallery.token"),
        dir,
    }
}

/// What a running server wrote to `server.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServerInfo {
    pub port: u16,
    pub pid: u32,
}

/// `http://127.0.0.1:{port}`: the only origin the server answers as.
pub fn local_origin(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

/// The port the server last used, if any. `dir` is the pressings folder. It is kept in
/// `<dir>/port`, which outlives the server, so a restart takes the same port and links already
/// handed out keep working; `server.json` from a crashed run is the fallback.
pub fn saved_port(dir: &Path) -> Option<u16> {
    std::fs::read_to_string(dir.join("port"))
        .ok()
        .and_then(|text| text.trim().parse().ok())
        .or_else(|| read_info(dir).map(|info| info.port))
}

/// Remember `port` for the next start.
pub(crate) fn save_port(dir: &Path, port: u16) -> Result<(), PressError> {
    let temp = dir.join(".port.tmp");
    std::fs::write(&temp, port.to_string())?;
    std::fs::rename(&temp, dir.join("port"))?;
    Ok(())
}

/// Whether the record in `dir` names process `pid`: `Some(false)` when it names another process
/// or is gone, `None` when it cannot be read or understood just now.
pub(crate) fn record_names(dir: &Path, pid: u32) -> Option<bool> {
    match std::fs::read_to_string(dir.join("server.json")) {
        Ok(text) => serde_json::from_str::<ServerInfo>(&text)
            .ok()
            .map(|info| info.pid == pid),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

pub(crate) fn read_info(dir: &Path) -> Option<ServerInfo> {
    let text = std::fs::read_to_string(dir.join("server.json")).ok()?;
    serde_json::from_str(&text).ok()
}

/// Write `server.json` whole, by writing beside it and renaming.
pub(crate) fn write_info(dir: &Path, info: &ServerInfo) -> Result<(), PressError> {
    let temp = dir.join(".server.json.tmp");
    let text = serde_json::to_string(info).map_err(|e| PressError::Server(e.to_string()))?;
    std::fs::write(&temp, text)?;
    std::fs::rename(&temp, dir.join("server.json"))?;
    Ok(())
}

/// The gallery's token: 32 random bytes in hex, made once and kept in `<dir>/gallery.token` with
/// mode `0600`. Two processes making it at once agree on one value.
pub fn gallery_token(dir: &Path) -> Result<String, PressError> {
    let path = dir.join("gallery.token");
    if let Some(token) = read_token(&path)? {
        return Ok(token);
    }
    let mut bytes = [0_u8; TOKEN_BYTES];
    getrandom::fill(&mut bytes).map_err(|e| PressError::Server(format!("no randomness: {e}")))?;
    let token = hex::encode(bytes);
    let temp = dir.join(format!(".gallery.token.{}", std::process::id()));
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(&temp)?.write_all(token.as_bytes())?;
    // A hard link never replaces an existing file, so the first process to link wins and the
    // file appears complete.
    let linked = std::fs::hard_link(&temp, &path);
    std::fs::remove_file(&temp)?;
    match linked {
        Ok(()) => Ok(token),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => read_token(&path)?
            .ok_or_else(|| PressError::Server("gallery.token is not a token".into())),
        Err(e) => Err(e.into()),
    }
}

fn read_token(path: &Path) -> Result<Option<String>, PressError> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let token = text.trim();
            let valid =
                token.len() == TOKEN_BYTES * 2 && token.bytes().all(|b| b.is_ascii_hexdigit());
            if valid {
                Ok(Some(token.to_owned()))
            } else {
                Err(PressError::Server(format!(
                    "{} is not a token; remove it",
                    path.display()
                )))
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

/// The running server of `data_dir`, if one holds the lock and has written `server.json`.
pub fn running(data_dir: &Path) -> Result<Option<ServerInfo>, PressError> {
    let paths = paths(data_dir);
    if !paths.lock.exists() {
        return Ok(None);
    }
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&paths.lock)?;
    match lock.try_lock() {
        Ok(()) => Ok(None),
        Err(TryLockError::WouldBlock) => Ok(read_info(&paths.dir)),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Take the server lock, or `None` when another process holds it.
pub(crate) fn take_lock(paths: &Paths) -> Result<Option<File>, PressError> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&paths.lock)?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Make sure a server runs for `data_dir`, starting `exe press serve` in the background when
/// none does, and wait up to five seconds for it to answer. The new process finds the data folder
/// the way every `recode` command does, from the environment it inherits.
pub fn ensure_running(data_dir: &Path, exe: &Path) -> Result<ServerInfo, PressError> {
    if let Some(info) = running(data_dir)?
        && healthy(info.port)
    {
        return Ok(info);
    }
    let mut command = server_command(exe, data_dir, |name| std::env::var(name).ok())?;
    let log = log_file(&paths(data_dir).dir)?;
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log);
    let mut child = command.spawn()?;
    // Reap it when it ends, so it never lingers as a zombie of this process.
    std::thread::spawn(move || child.wait());
    let deadline = Instant::now() + START_TIMEOUT;
    while Instant::now() < deadline {
        if let Some(info) = running(data_dir)?
            && healthy(info.port)
        {
            return Ok(info);
        }
        std::thread::sleep(POLL);
    }
    Err(PressError::Server(
        "the Pressings server did not start within 5 seconds".into(),
    ))
}

/// Stop the server of `data_dir`, and wait up to five seconds for it to let go of its lock.
/// Returns whether one was running.
pub fn stop(data_dir: &Path) -> Result<bool, PressError> {
    let Some(info) = running(data_dir)? else {
        return Ok(false);
    };
    let token = gallery_token(&paths(data_dir).dir)?;
    let port = info.port;
    let request = format!(
        "POST /api/stop HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\n\
         Origin: {}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        local_origin(port)
    );
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = TcpStream::connect_timeout(&address, HEALTH_TIMEOUT)?;
    stream.set_read_timeout(Some(START_TIMEOUT))?;
    stream.write_all(request.as_bytes())?;
    let mut head = [0_u8; 12];
    stream.read_exact(&mut head)?;
    if !head.starts_with(b"HTTP/1.1 200") {
        return Err(PressError::Server(format!(
            "the Pressings server refused to stop ({})",
            String::from_utf8_lossy(&head).trim()
        )));
    }
    let deadline = Instant::now() + START_TIMEOUT;
    while running(data_dir)?.is_some() {
        if Instant::now() >= deadline {
            return Err(PressError::Server(
                "the Pressings server did not stop within 5 seconds".into(),
            ));
        }
        std::thread::sleep(POLL);
    }
    Ok(true)
}

/// What the server needs from the environment: where the data folder is, and nothing else. In
/// particular no provider key reaches the long-lived server.
const PASSED_ENV: &[&str] = &[
    "HOME",
    "PATH",
    "TMPDIR",
    "RECODE_HOME",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_CACHE_HOME",
];

/// The command that starts the server: `exe press serve`, in the pressings folder, with only the
/// variables in `PASSED_ENV` that `get` finds, in its own process group.
fn server_command(
    exe: &Path,
    data_dir: &Path,
    get: impl Fn(&str) -> Option<String>,
) -> Result<Command, PressError> {
    let dir = paths(data_dir).dir;
    let mut command = Command::new(exe);
    command
        .args(["press", "serve"])
        .current_dir(&dir)
        .env_clear();
    for name in PASSED_ENV {
        if let Some(value) = get(name) {
            command.env(name, value);
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        // Its own process group, so a Ctrl-C in the terminal that started it does not stop it.
        command.process_group(0);
    }
    Ok(command)
}

/// `<dir>/serve.log`, where the server's errors go when it runs in the background.
fn log_file(dir: &Path) -> Result<File, PressError> {
    crate::create_private_dir(dir)?;
    let mut options = OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(dir.join("serve.log"))?)
}

/// Whether `GET /healthz` on `port` answers 200.
fn healthy(port: u16) -> bool {
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let Ok(mut stream) = TcpStream::connect_timeout(&address, HEALTH_TIMEOUT) else {
        return false;
    };
    let request =
        format!("GET /healthz HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    let _ = stream.set_read_timeout(Some(HEALTH_TIMEOUT));
    if stream.write_all(request.as_bytes()).is_err() {
        return false;
    }
    let mut head = [0_u8; 12];
    stream.read_exact(&mut head).is_ok() && head.starts_with(b"HTTP/1.1 200")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_gets_only_the_environment_it_needs() {
        let data = Path::new("/data");
        let get = |name: &str| Some(format!("value of {name}"));
        let command = server_command(Path::new("/bin/recode"), data, get).unwrap();
        let mut names: Vec<String> = command
            .get_envs()
            .filter(|(_, value)| value.is_some())
            .map(|(name, _)| name.to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            [
                "HOME",
                "PATH",
                "RECODE_HOME",
                "TMPDIR",
                "XDG_CACHE_HOME",
                "XDG_CONFIG_HOME",
                "XDG_DATA_HOME"
            ]
        );
        assert_eq!(
            command.get_current_dir(),
            Some(data.join("pressings").as_path())
        );
        let args: Vec<_> = command.get_args().collect();
        assert_eq!(args, ["press", "serve"]);
    }
}
