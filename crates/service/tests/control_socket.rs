//! The socket of the commands without a database behind it: who gets it, who may
//! use it, and what is refused before anybody asks the service.

use std::fs::{self, Permissions};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use tokio::task::{spawn_blocking, JoinHandle};
use tokio_util::sync::CancellationToken;
use tradinx::control::client::{ask, ClientError};
use tradinx::control::wire::{Answer, Ask, Question, Reason, Refusal, LONGEST_QUESTION};
use tradinx::control::{open, serve, Limits, SocketError};

/// A folder that nobody has used yet. Short, because the path of a socket is.
fn folder(name: &str) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("tdx-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    folder
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

fn accounts() -> Question {
    Question {
        user: None,
        ask: Ask::Accounts,
    }
}

struct Served {
    path: PathBuf,
    stop: CancellationToken,
    running: JoinHandle<()>,
}

fn served(name: &str) -> Served {
    let path = folder(name).join("c.sock");
    let limits = Limits {
        line: Duration::from_millis(300),
        ..Limits::default()
    };
    let (socket, stop) = (open(&path).unwrap(), CancellationToken::new());
    let serving = serve(socket, Arc::new(OnceLock::new()), limits, stop.clone());
    let running = tokio::spawn(serving);
    Served {
        path,
        stop,
        running,
    }
}

/// Sends these bytes as they are, and reads one line.
async fn raw(path: &Path, bytes: Vec<u8>) -> Refusal {
    let path = path.to_path_buf();
    let answer = spawn_blocking(move || {
        let mut stream = UnixStream::connect(path).unwrap();
        // The other side may stop to read before the end.
        let _ = stream.write_all(&bytes);
        let mut line = String::new();
        BufReader::new(stream).read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    });
    match answer.await.unwrap() {
        Answer::Refused(refusal) => refusal,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn only_the_owner_can_use_the_socket() {
    let folder = folder("mode");
    let path = folder.join("deep/c.sock");
    let socket = open(&path).unwrap();
    assert_eq!(mode(&path), 0o600);
    assert_eq!(mode(&folder.join("deep")), 0o700);
    drop(socket);
    assert!(!path.exists(), "it is removed at the end");
    fs::remove_dir_all(folder).unwrap();
}

/// A killed service leaves its socket and the lock file.
#[tokio::test]
async fn the_socket_of_a_dead_service_is_replaced() {
    let folder = folder("dead");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("c.sock");
    drop(UnixListener::bind(&path).unwrap());
    fs::write(folder.join("c.sock.lock"), "").unwrap();
    fs::create_dir(folder.join("c.sock.new")).unwrap();
    fs::write(folder.join("c.sock.new/s"), "").unwrap();
    assert!(UnixStream::connect(&path).is_err());
    let _socket = open(&path).unwrap();
    assert!(UnixStream::connect(&path).is_ok());
    fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn the_socket_of_a_living_service_stays() {
    let folder = folder("alive");
    let path = folder.join("c.sock");
    let first = open(&path).unwrap();
    assert!(matches!(open(&path), Err(SocketError::InUse(_))));
    // Also when it can no longer be reached, because it is just starting.
    fs::remove_file(&path).unwrap();
    assert!(matches!(open(&path), Err(SocketError::InUse(_))));
    drop(first);
    // Another program, or a service whose lock file somebody has deleted.
    let other = UnixListener::bind(&path).unwrap();
    assert!(matches!(open(&path), Err(SocketError::InUse(_))));
    assert!(UnixStream::connect(&path).is_ok());
    drop(other);
    fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn a_file_in_its_place_is_never_removed() {
    let folder = folder("file");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("c.sock");
    fs::write(&path, "mine").unwrap();
    assert!(matches!(open(&path), Err(SocketError::NotASocket(_))));
    assert_eq!(fs::read_to_string(&path).unwrap(), "mine");
    fs::remove_dir_all(folder).unwrap();
}

#[tokio::test]
async fn what_is_no_question_is_refused() {
    let served = served("bad");
    for bytes in [
        b"\n".to_vec(),
        b"hello\n".to_vec(),
        b"{\"ask\":\"sell_all\"}\n".to_vec(),
        b"{\"ask\":\"accounts\",\"usr\":\"x\"}\n".to_vec(),
    ] {
        assert_eq!(raw(&served.path, bytes).await.reason, Reason::BadQuestion);
    }
    // Everything but its length is right.
    let user = "x".repeat(LONGEST_QUESTION);
    let long = format!("{{\"ask\":\"accounts\",\"user\":\"{user}\"}}\n");
    let refusal = raw(&served.path, long.into()).await;
    assert_eq!(refusal.reason, Reason::BadQuestion);
    assert!(refusal.text.contains("too long"), "{}", refusal.text);
    // It never ends its line.
    let began = Instant::now();
    let half = b"{\"ask\":".to_vec();
    assert_eq!(raw(&served.path, half).await.reason, Reason::BadQuestion);
    assert!(began.elapsed() >= Duration::from_millis(300));
}

#[tokio::test]
async fn a_service_that_still_starts_says_so() {
    let served = served("starting");
    let answer = ask(&served.path, &accounts(), || {}).await.unwrap();
    let Answer::Refused(refusal) = answer else {
        panic!("{answer:?}");
    };
    assert_eq!(refusal.reason, Reason::NotReady);
    assert!(refusal.text.contains("still starting"), "{}", refusal.text);
}

/// Somebody who opens connections and says nothing holds up only the others that
/// come at the same moment, and not for long.
#[tokio::test]
async fn too_many_at_once_are_told_to_come_again() {
    let served = served("busy");
    let silent: Vec<_> = (0..16)
        .map(|_| UnixStream::connect(&served.path).unwrap())
        .collect();
    tokio::time::sleep(Duration::from_millis(50)).await;
    let question = b"{\"ask\":\"accounts\"}\n".to_vec();
    assert_eq!(
        raw(&served.path, question.clone()).await.reason,
        Reason::Busy
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(raw(&served.path, question).await.reason, Reason::NotReady);
    drop(silent);
}

#[tokio::test]
async fn after_the_stop_nobody_answers() {
    let served = served("stop");
    served.stop.cancel();
    served.running.await.unwrap();
    assert!(!served.path.exists());
    let answer = ask(&served.path, &accounts(), || {}).await;
    let error = ClientError::NotRunning(served.path.clone());
    assert_eq!(answer, Err(error.clone()));
    assert!(error.to_string().contains("not running"));
}

#[tokio::test]
async fn the_command_knows_why_it_gets_no_answer() {
    let folder = folder("client");
    fs::create_dir_all(&folder).unwrap();
    let path = folder.join("c.sock");
    let listener = tokio::net::UnixListener::bind(&path).unwrap();
    // The service ends before it answers.
    let ended = tokio::spawn(async move { drop(listener.accept().await) });
    let answer = ask(&path, &accounts(), || {}).await;
    assert_eq!(answer, Err(ClientError::CutOff));
    ended.await.unwrap();
    let file = "x".repeat(LONGEST_QUESTION);
    let long = Question {
        user: None,
        ask: Ask::Apply { file },
    };
    assert_eq!(ask(&path, &long, || {}).await, Err(ClientError::TooLong));
    let _listener = {
        fs::remove_file(&path).unwrap();
        UnixListener::bind(&path).unwrap()
    };
    fs::set_permissions(&path, Permissions::from_mode(0o000)).unwrap();
    let answer = ask(&path, &accounts(), || {}).await;
    assert_eq!(answer, Err(ClientError::NotAllowed(path)));
    fs::remove_dir_all(folder).unwrap();
}
