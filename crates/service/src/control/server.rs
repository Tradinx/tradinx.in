//! Takes the questions of the commands, one for each connection.

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::sync::Semaphore;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::desk::{Desk, Reply};
use super::socket::Socket;
use super::wire::{Answer, Question, Reason, Refusal, LONGEST_QUESTION};

/// More wait for nothing: they are told to come again.
const MOST_AT_ONCE: usize = 16;
/// Between two tries when no connection can be taken.
const ACCEPT_WAIT: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Until the whole question is there, and for each answer to be taken.
    pub line: Duration,
    /// For an answer.
    pub answer: Duration,
    /// The same for turning on. The service ends that by itself before.
    pub long_answer: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            line: Duration::from_secs(5),
            answer: Duration::from_secs(45),
            long_answer: Duration::from_secs(150),
        }
    }
}

/// Runs until `stop`. Until there is a desk, every question is told that the
/// service is still starting. Whoever is being answered at the stop still gets
/// the answer.
pub async fn serve(
    socket: Socket,
    desk: Arc<OnceLock<Desk>>,
    limits: Limits,
    stop: CancellationToken,
) {
    let (places, answers) = (Arc::new(Semaphore::new(MOST_AT_ONCE)), TaskTracker::new());
    loop {
        let stream = tokio::select! {
            () = stop.cancelled() => break,
            taken = socket.listener.accept() => match taken {
                Ok((stream, _)) => stream,
                Err(error) => {
                    tracing::error!(%error, "a command was not heard");
                    tokio::time::sleep(ACCEPT_WAIT).await;
                    continue;
                }
            },
        };
        let (desk, place) = (desk.clone(), places.clone().try_acquire_owned());
        answers.spawn(async move {
            let mut line = Line { stream, limits };
            match place {
                Ok(_place) => line.serve(&desk).await,
                Err(_) => {
                    let text = "Too many commands at the same time. Try again.";
                    line.refuse(Reason::Busy, text).await;
                }
            }
        });
    }
    // Nobody can ask any more.
    drop(socket);
    answers.close();
    answers.wait().await;
}

struct Line {
    stream: UnixStream,
    limits: Limits,
}

impl Line {
    async fn serve(&mut self, desk: &OnceLock<Desk>) {
        let question = match timeout(self.limits.line, self.question()).await {
            Ok(Ok(question)) => question,
            Ok(Err(text)) => return self.refuse(Reason::BadQuestion, text).await,
            Err(_) => {
                return self
                    .refuse(Reason::BadQuestion, "The question came too slowly.")
                    .await
            }
        };
        let Some(desk) = desk.get() else {
            let text = "The service is still starting. Try again in a moment.";
            return self.refuse(Reason::NotReady, text).await;
        };
        let answer = match timeout(self.limits.answer, desk.reply(question)).await {
            Ok(Reply::Now(answer)) => Some(answer),
            Ok(Reply::Later(work)) => {
                self.say(&Answer::Began).await;
                let done = timeout(self.limits.long_answer, work).await.ok();
                done.map(|done| done.unwrap_or_else(|_| failed()))
            }
            Err(_) => None,
        };
        match answer {
            Some(answer) => self.say(&answer).await,
            None => {
                let text = "There was no answer in time. Look with `tradinx setups` whether it \
                            was done.";
                self.refuse(Reason::NoAnswerInTime, text).await;
            }
        }
    }

    /// One line, or why it is not taken.
    async fn question(&mut self) -> Result<Question, String> {
        let mut line = Vec::new();
        // One more than is allowed shows that there is more.
        let most = LONGEST_QUESTION as u64 + 1;
        let mut reader = BufReader::new((&mut self.stream).take(most));
        let read = reader.read_until(b'\n', &mut line).await;
        read.map_err(|_| "The question was cut off.".to_string())?;
        if line.len() > LONGEST_QUESTION {
            return Err("The question is too long.".to_string());
        }
        serde_json::from_slice(&line)
            .map_err(|error| format!("The question is not valid: {error}."))
    }

    async fn refuse(&mut self, reason: Reason, text: impl ToString) {
        self.say(&Answer::Refused(Refusal::new(reason, text))).await;
    }

    async fn say(&mut self, answer: &Answer) {
        let mut line = serde_json::to_vec(answer).unwrap_or_else(|error| {
            tracing::error!(%error, "an answer cannot be written");
            Vec::new()
        });
        line.push(b'\n');
        // Whoever asked may have gone. What was asked for goes on all the same.
        let _ = timeout(self.limits.line, self.stream.write_all(&line)).await;
    }
}

fn failed() -> Answer {
    let text = "Something went wrong. Look with `tradinx setups` whether it was done.";
    Answer::Refused(Refusal::new(Reason::Failed, text))
}
