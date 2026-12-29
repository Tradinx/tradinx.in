//! The Unix socket of the commands. Only the user who runs the service can use
//! it, and only one service at a time has it.

use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions, TryLockError};
use std::io::{self, ErrorKind};
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use tokio::net::UnixListener;

const ONLY_OWNER: u32 = 0o600;
const ONLY_OWNER_FOLDER: u32 = 0o700;

#[derive(Debug)]
pub enum SocketError {
    /// Another service has it.
    InUse(PathBuf),
    /// There is something else at this place, which is never removed.
    NotASocket(PathBuf),
    Io(PathBuf, io::Error),
}

impl fmt::Display for SocketError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SocketError::InUse(path) => write!(
                f,
                "Another TradinX is running with the same control socket {}. Stop it first, or \
                 set TRADINX_CONTROL_SOCKET to another path.",
                path.display()
            ),
            SocketError::NotASocket(path) => write!(
                f,
                "{} is there already and is no socket. Set TRADINX_CONTROL_SOCKET to another path.",
                path.display()
            ),
            SocketError::Io(path, error) => write!(
                f,
                "The control socket {} cannot be made: {error}. Check TRADINX_CONTROL_SOCKET.",
                path.display()
            ),
        }
    }
}

impl std::error::Error for SocketError {}

/// The socket while the service has it. It is removed at the end.
pub struct Socket {
    pub listener: UnixListener,
    _held: Held,
}

/// The place of the socket. The lock ends with the process, however that ends.
struct Held {
    path: PathBuf,
    _lock: File,
}

impl Drop for Held {
    fn drop(&mut self) {
        // It may be gone already, and the next start replaces it anyway.
        let _ = fs::remove_file(&self.path);
    }
}

fn beside(path: &Path, end: &str) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(end);
    name.into()
}

/// Takes the place of a socket that a dead service has left, and never that of a
/// living one.
pub fn open(path: &Path) -> Result<Socket, SocketError> {
    let failed = |error| SocketError::Io(path.to_path_buf(), error);
    let folder = path
        .parent()
        .filter(|folder| !folder.as_os_str().is_empty());
    if let Some(folder) = folder {
        let mut maker = DirBuilder::new();
        maker.recursive(true).mode(ONLY_OWNER_FOLDER);
        maker.create(folder).map_err(failed)?;
    }
    let lock = lock(path)?;
    if is_alive(path)? {
        return Err(SocketError::InUse(path.to_path_buf()));
    }
    let listener = bind(path).map_err(failed)?;
    Ok(Socket {
        listener,
        _held: Held {
            path: path.to_path_buf(),
            _lock: lock,
        },
    })
}

/// Of two services that start at once, only one gets it.
fn lock(path: &Path) -> Result<File, SocketError> {
    let failed = |error| SocketError::Io(path.to_path_buf(), error);
    let mut options = OpenOptions::new();
    options
        .write(true)
        .create(true)
        .truncate(false)
        .mode(ONLY_OWNER);
    let lock = options.open(beside(path, ".lock")).map_err(failed)?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(TryLockError::WouldBlock) => Err(SocketError::InUse(path.to_path_buf())),
        Err(TryLockError::Error(error)) => Err(failed(error)),
    }
}

/// Somebody can have deleted the lock file of a service that runs.
fn is_alive(path: &Path) -> Result<bool, SocketError> {
    match fs::symlink_metadata(path) {
        Ok(found) if found.file_type().is_socket() => Ok(UnixStream::connect(path).is_ok()),
        Ok(_) => Err(SocketError::NotASocket(path.to_path_buf())),
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(false),
        Err(error) => Err(SocketError::Io(path.to_path_buf(), error)),
    }
}

/// It is made in a folder that nobody else can enter, and moved once its mode is
/// right. So there is no moment in which others can use it.
fn bind(path: &Path) -> io::Result<UnixListener> {
    let folder = beside(path, ".new");
    match fs::remove_dir_all(&folder) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    DirBuilder::new().mode(ONLY_OWNER_FOLDER).create(&folder)?;
    let new = folder.join("s");
    let listener = UnixListener::bind(&new)?;
    fs::set_permissions(&new, Permissions::from_mode(ONLY_OWNER))?;
    fs::rename(&new, path)?;
    fs::remove_dir(&folder)?;
    Ok(listener)
}
