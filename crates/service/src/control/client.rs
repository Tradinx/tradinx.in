//! The side of the command.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;
use std::{fmt, io};

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::timeout;

use super::wire::{Answer, Question, LONGEST_QUESTION};

/// Longer than the service takes for anything.
const LONGEST_WAIT: Duration = Duration::from_secs(180);
const LONGEST_ANSWER: u64 = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClientError {
    /// Nobody listens there.
    NotRunning(PathBuf),
    NotAllowed(PathBuf),
    TooLong,
    /// The service ended, or did not answer, before it was done.
    CutOff,
}

impl fmt::Display for ClientError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ClientError::NotRunning(path) => write!(
                f,
                "TradinX is not running here: nobody answers at {}.",
                path.display()
            ),
            ClientError::NotAllowed(path) => write!(
                f,
                "You may not use {}. Run this as the user who runs TradinX.",
                path.display()
            ),
            ClientError::TooLong => write!(f, "The file is too long for a setup."),
            ClientError::CutOff => write!(
                f,
                "TradinX stopped before it answered. Look with `tradinx setups` whether it was done."
            ),
        }
    }
}

impl std::error::Error for ClientError {}

/// Asks, and gives the last answer. `began` is called when it takes long.
pub async fn ask(
    socket: &Path,
    question: &Question,
    began: impl FnOnce(),
) -> Result<Answer, ClientError> {
    let mut line = serde_json::to_vec(question).map_err(|_| ClientError::TooLong)?;
    line.push(b'\n');
    if line.len() > LONGEST_QUESTION {
        return Err(ClientError::TooLong);
    }
    let stream = UnixStream::connect(socket).await;
    let stream = stream.map_err(|error| match error.kind() {
        ErrorKind::PermissionDenied => ClientError::NotAllowed(socket.to_path_buf()),
        _ => ClientError::NotRunning(socket.to_path_buf()),
    })?;
    let answers = timeout(LONGEST_WAIT, talk(stream, &line, began));
    answers.await.unwrap_or(Err(ClientError::CutOff))
}

async fn talk(
    stream: UnixStream,
    line: &[u8],
    began: impl FnOnce(),
) -> Result<Answer, ClientError> {
    let mut stream = BufReader::new(stream);
    // Who refuses at once may not read all of it, and has an answer all the same.
    let _ = stream.write_all(line).await;
    match next(&mut stream).await? {
        Answer::Began => {
            began();
            next(&mut stream).await
        }
        answer => Ok(answer),
    }
}

async fn next(stream: &mut BufReader<UnixStream>) -> Result<Answer, ClientError> {
    let mut line = Vec::new();
    let read: io::Result<usize> = stream
        .take(LONGEST_ANSWER)
        .read_until(b'\n', &mut line)
        .await;
    match read {
        Ok(_) => serde_json::from_slice(&line).map_err(|_| ClientError::CutOff),
        Err(_) => Err(ClientError::CutOff),
    }
}
