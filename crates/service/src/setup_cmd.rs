//! The commands that ask the running service.

use std::collections::BTreeMap;
use std::fs::File;
use std::future::Future;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::Duration;

use tradinx::control::client::{ask, ClientError};
use tradinx::control::print::{self, Line};
use tradinx::control::wire::{Answer, Ask, Question, Reason, LONGEST_QUESTION};

use crate::args::What;

/// Between two questions while something is watched.
const LOOK_EVERY: Duration = Duration::from_secs(2);
/// Whoever waits for so long may press Ctrl-C.
const LONG: Duration = Duration::from_secs(1);

/// Ends with an error text when it did not work.
pub async fn run(socket: &Path, user: Option<String>, what: What) -> Result<(), String> {
    let hint = what.hint();
    let is_watched = matches!(
        what,
        What::Copies { follow: true } | What::Alerts { follow: true }
    );
    let about = match &what {
        What::On { setup_id, .. } => format!(
            "Turning on {setup_id}. It takes about 20 seconds and at most 2 minutes. Ctrl-C ends \
             only this command, not the turning on."
        ),
        _ => String::new(),
    };
    let slow = what.goes_on();
    let question = Question {
        user,
        ask: what.ask()?,
    };
    if is_watched {
        return watch(socket, &question).await;
    }
    let asked = ask(socket, &question, || say(&about));
    let answer = told_when_slow(asked, LONG, || slow.iter().for_each(|text| say(text))).await;
    let answer = answer.map_err(|error| error.to_string())?;
    let text = print::answer(&answer);
    match answer {
        Answer::Refused(refusal) if refusal.reason == Reason::HoldsCopied => {
            Err(format!("{text}\n{hint}"))
        }
        Answer::Refused(_) => Err(text),
        _ => {
            say(&text);
            Ok(())
        }
    }
}

/// Calls `tell` when the answer takes longer than this.
async fn told_when_slow<T>(
    asked: impl Future<Output = T>,
    long: Duration,
    tell: impl FnOnce(),
) -> T {
    let mut asked = std::pin::pin!(asked);
    if let Ok(answer) = tokio::time::timeout(long, &mut asked).await {
        return answer;
    }
    tell();
    asked.await
}

impl What {
    /// For what the service does all the same once it was asked. Turning on says so
    /// when it begins.
    fn goes_on(&self) -> Option<String> {
        match self {
            What::Off { setup_id, .. } => Some(format!(
                "Turning off {setup_id}. Ctrl-C ends only this command, not the turning off."
            )),
            What::Apply(_) => {
                Some("Ctrl-C ends only this command, not the saving of the setup.".to_string())
            }
            _ => None,
        }
    }

    /// What to do when copied units are open.
    fn hint(&self) -> String {
        let (word, setup_id) = match self {
            What::On { setup_id, .. } => ("on", setup_id),
            What::Off { setup_id, .. } => ("off", setup_id),
            _ => return String::new(),
        };
        format!("To turn it {word} all the same: tradinx setup {word} {setup_id} --leave-open")
    }

    fn ask(self) -> Result<Ask, String> {
        Ok(match self {
            What::Accounts => Ask::Accounts,
            What::Setups => Ask::Setups,
            What::Copies { .. } => Ask::Copies,
            What::Alerts { .. } => Ask::Alerts,
            What::Apply(path) => Ask::Apply { file: read(&path)? },
            What::On {
                setup_id,
                leave_open,
            } => Ask::TurnOn {
                setup_id,
                leave_open,
            },
            What::Off {
                setup_id,
                leave_open,
            } => Ask::TurnOff {
                setup_id,
                leave_open,
            },
        })
    }
}

/// `-` is the standard input: in a container that is easier than a file.
fn read(path: &Path) -> Result<String, String> {
    let mut text = String::new();
    // Never all of a wrong and very long one.
    let most = LONGEST_QUESTION as u64;
    let read = match path == Path::new("-") {
        true => io::stdin().take(most).read_to_string(&mut text),
        false => File::open(path).and_then(|file| file.take(most).read_to_string(&mut text)),
    };
    let failed = |error| format!("The file {} cannot be read: {error}.", path.display());
    read.map_err(failed)?;
    Ok(text)
}

/// Whoever reads the output may have ended before, as `head` does.
fn say(text: &str) {
    if writeln!(io::stdout(), "{text}").is_err() {
        std::process::exit(0);
    }
}

/// Shows what is there, and then everything that is new or has changed. The
/// service can be away for a while, for example for an update.
async fn watch(socket: &Path, question: &Question) -> Result<(), String> {
    let mut shown = lines_of(ask(socket, question, || {}).await)?;
    shown.iter().for_each(|(_, text)| say(text));
    let mut trouble = None;
    loop {
        tokio::time::sleep(LOOK_EVERY).await;
        match lines_of(ask(socket, question, || {}).await) {
            Ok(lines) => {
                trouble = None;
                let before: BTreeMap<_, _> = shown.into_iter().collect();
                let is_new = |(about, text): &&Line| before.get(about) != Some(text);
                lines.iter().filter(is_new).for_each(|(_, text)| say(text));
                shown = lines;
            }
            Err(error) => {
                if trouble.as_ref() != Some(&error) {
                    eprintln!("{error} Waiting for it.");
                    trouble = Some(error);
                }
            }
        }
    }
}

fn lines_of(answer: Result<Answer, ClientError>) -> Result<Vec<Line>, String> {
    match answer {
        Ok(Answer::Copies(rows)) => Ok(print::copies(&rows)),
        Ok(Answer::Alerts(rows)) => Ok(print::alerts(&rows)),
        Ok(answer) => Err(print::answer(&answer)),
        Err(error) => Err(error.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;

    use super::*;

    #[tokio::test]
    async fn only_who_waits_long_is_told_what_ctrl_c_does() {
        for (takes, is_told) in [(0, false), (60, true)] {
            let was_told = Cell::new(false);
            let asked = async {
                tokio::time::sleep(Duration::from_millis(takes)).await;
                was_told.get()
            };
            let long = Duration::from_millis(20);
            let told = told_when_slow(asked, long, || was_told.set(true)).await;
            assert_eq!(told, is_told);
        }
    }

    #[test]
    fn what_goes_on_after_ctrl_c_is_said_to_go_on() {
        let off = What::Off {
            setup_id: "first".into(),
            leave_open: false,
        };
        let text = off.goes_on().unwrap();
        assert!(text.contains("not the turning off"), "{text}");
        let apply = What::Apply("-".into()).goes_on().unwrap();
        assert!(apply.contains("not the saving"), "{apply}");
        assert_eq!(What::Setups.goes_on(), None);
    }
}
