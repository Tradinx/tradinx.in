//! What stands behind `tradinx` on the command line.

use std::path::PathBuf;

pub const HELP: &str = "\
TradinX copies the trades of one account to other accounts of the same person.

  tradinx serve                    run the service until it is stopped
  tradinx accounts                 the accounts in Cirrus, and which can follow
  tradinx setups                   the setups and whether they are on
  tradinx setup apply FILE         make or change the setup in this file, which
                                   turns nothing on (- reads the standard input)
  tradinx setup on ID              begin to copy
  tradinx setup off ID             stop to copy, also the exits
  tradinx copies [--follow]        what was copied and what was not, and why
  tradinx alerts [--follow]        what needs you
  tradinx health                   whether the service works, for a health check
  tradinx help                     this text

  --user ID       whose accounts and setups, when there is more than one user
  --leave-open    for on and off: units that were copied before stay open, and
                  you exit them yourself
  --follow        go on and show what is new, until Ctrl-C

All but serve and health talk to the running service through the socket in
TRADINX_CONTROL_SOCKET. docs/run-your-own.md explains everything.";

#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve,
    Health,
    Help,
    Ask { user: Option<String>, what: What },
}

#[derive(Debug, PartialEq, Eq)]
pub enum What {
    Accounts,
    Setups,
    Copies { follow: bool },
    Alerts { follow: bool },
    Apply(PathBuf),
    On { setup_id: String, leave_open: bool },
    Off { setup_id: String, leave_open: bool },
}

/// The options that were given. Each command takes what it knows, and what is
/// left is an error.
#[derive(Default)]
struct Options {
    user: Option<String>,
    follow: bool,
    leave_open: bool,
}

/// An error is a sentence for the user.
pub fn parse(args: impl IntoIterator<Item = String>) -> Result<Command, String> {
    let (words, mut options) = split(args)?;
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    let command = match words[..] {
        ["serve"] => Command::Serve,
        ["health"] => Command::Health,
        [] | ["help"] => return Ok(Command::Help),
        _ => Command::Ask {
            what: what(&words, &mut options)?,
            user: options.user.take(),
        },
    };
    let left = [
        (options.user.is_some(), "--user"),
        (options.follow, "--follow"),
        (options.leave_open, "--leave-open"),
    ];
    match left.iter().find(|(is_left, _)| *is_left) {
        Some((_, name)) => Err(format!("{name} does not fit to this command.")),
        None => Ok(command),
    }
}

fn split(args: impl IntoIterator<Item = String>) -> Result<(Vec<String>, Options), String> {
    let (mut words, mut options) = (Vec::new(), Options::default());
    let mut args = args.into_iter();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--user" => {
                let user = args.next().filter(|user| !user.starts_with("--"));
                options.user = Some(user.ok_or("--user needs the ID of a user.")?);
            }
            "--follow" => options.follow = true,
            "--leave-open" => options.leave_open = true,
            "--help" | "-h" => return Ok((Vec::new(), Options::default())),
            other if other.starts_with('-') && other != "-" => {
                return Err(format!("There is no option {other}."));
            }
            _ => words.push(arg),
        }
    }
    Ok((words, options))
}

fn what(words: &[&str], options: &mut Options) -> Result<What, String> {
    let mut follow = || std::mem::take(&mut options.follow);
    Ok(match words[..] {
        ["accounts"] => What::Accounts,
        ["setups"] => What::Setups,
        ["copies"] => What::Copies { follow: follow() },
        ["alerts"] => What::Alerts { follow: follow() },
        ["setup", "apply", file] => What::Apply(file.into()),
        ["setup", "apply"] => return Err("Say which file: tradinx setup apply FILE".into()),
        ["setup", "on", id] => What::On {
            setup_id: id.into(),
            leave_open: std::mem::take(&mut options.leave_open),
        },
        ["setup", "off", id] => What::Off {
            setup_id: id.into(),
            leave_open: std::mem::take(&mut options.leave_open),
        },
        ["setup", word @ ("on" | "off")] => {
            return Err(format!("Say which setup: tradinx setup {word} ID"));
        }
        _ => {
            return Err(format!(
                "There is no command `tradinx {}`.",
                words.join(" ")
            ))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Result<Command, String> {
        parse(line.split_whitespace().map(String::from))
    }

    fn ask(user: Option<&str>, what: What) -> Result<Command, String> {
        let user = user.map(String::from);
        Ok(Command::Ask { user, what })
    }

    #[test]
    fn every_command_is_understood() {
        let on = |leave_open| What::On {
            setup_id: "S1".into(),
            leave_open,
        };
        let off = |leave_open| What::Off {
            setup_id: "S1".into(),
            leave_open,
        };
        assert_eq!(read("serve"), Ok(Command::Serve));
        assert_eq!(read("health"), Ok(Command::Health));
        for line in ["", "help", "--help", "setup on -h"] {
            assert_eq!(read(line), Ok(Command::Help), "{line}");
        }
        assert_eq!(read("accounts"), ask(None, What::Accounts));
        assert_eq!(read("--user U1 setups"), ask(Some("U1"), What::Setups));
        let copies = |follow| What::Copies { follow };
        assert_eq!(read("copies"), ask(None, copies(false)));
        assert_eq!(read("copies --follow"), ask(None, copies(true)));
        let alerts = What::Alerts { follow: true };
        assert_eq!(read("alerts --follow --user U"), ask(Some("U"), alerts));
        assert_eq!(read("setup apply -"), ask(None, What::Apply("-".into())));
        assert_eq!(read("setup on S1"), ask(None, on(false)));
        assert_eq!(read("setup on S1 --leave-open"), ask(None, on(true)));
        assert_eq!(read("setup off --leave-open S1"), ask(None, off(true)));
        assert_eq!(read("setup off S1"), ask(None, off(false)));
    }

    /// Something that is not understood must never be left out: the user may
    /// count on it.
    #[test]
    fn everything_else_is_an_error() {
        for line in [
            "start",
            "serve now",
            "serve --user U1",
            "setup",
            "setup on",
            "setup on S1 S2",
            "setup pause S1",
            "setup on S1 --follow",
            "copies --leave-open",
            "copies --folow",
            "accounts --user",
            "accounts --user --follow",
            "setup apply",
        ] {
            assert!(read(line).is_err(), "{line}");
        }
    }
}
