//! The files of the recording: one for each user and day in India, with a JSON
//! object in each line. Nothing is ever deleted here: how long they are kept is
//! for their owner to decide.

use std::collections::BTreeMap;
use std::fs::{DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use chrono::{DateTime, NaiveDate, SecondsFormat, Utc};
use serde::Serialize;

use crate::india;

const ONLY_OWNER: u32 = 0o600;
const ONLY_OWNER_FOLDER: u32 = 0o700;

#[derive(Serialize)]
struct Row<'a> {
    /// When it was received.
    at: String,
    /// Exactly as it came, so it is a text and not an object.
    message: &'a str,
}

pub struct Files {
    folder: PathBuf,
    /// The open file of each user.
    open: BTreeMap<String, (NaiveDate, File)>,
}

impl Files {
    pub fn in_folder(folder: PathBuf) -> Files {
        Files {
            folder,
            open: BTreeMap::new(),
        }
    }

    /// A line is there as a whole or not at all.
    pub fn write(&mut self, user: &str, at: DateTime<Utc>, message: &str) -> io::Result<()> {
        let row = Row {
            at: at.to_rfc3339_opts(SecondsFormat::Millis, true),
            message,
        };
        let mut line = serde_json::to_vec(&row)?;
        line.push(b'\n');
        let written = self
            .file(user, india::day(at))
            .and_then(|file| append(file, &line));
        if written.is_err() {
            // The next line opens it again: the disk may be another one by then.
            self.open.remove(user);
        }
        written
    }

    fn file(&mut self, user: &str, day: NaiveDate) -> io::Result<&mut File> {
        let is_of_use = |(of, file): &(NaiveDate, File)| *of == day && is_in_a_folder(file);
        if !self.open.get(user).is_some_and(is_of_use) {
            let file = open(&self.folder, &format!("{}-{day}.jsonl", plain(user)))?;
            self.open.insert(user.to_string(), (day, file));
        }
        let open = self.open.get_mut(user).ok_or(io::ErrorKind::NotFound)?;
        Ok(&mut open.1)
    }
}

/// False when somebody has deleted it while it was open.
fn is_in_a_folder(file: &File) -> bool {
    file.metadata().is_ok_and(|found| found.nlink() > 0)
}

/// A name that is safe for a file, and another one for each user.
fn plain(user: &str) -> String {
    let safe = |byte: u8| match byte {
        b'a'..=b'z' | b'A'..=b'Z' | b'0'..=b'9' | b'_' => char::from(byte).to_string(),
        _ => format!("%{byte:02X}"),
    };
    user.bytes().map(safe).collect()
}

fn open(folder: &Path, name: &str) -> io::Result<File> {
    let mut maker = DirBuilder::new();
    maker
        .recursive(true)
        .mode(ONLY_OWNER_FOLDER)
        .create(folder)?;
    let mut options = OpenOptions::new();
    options
        .read(true)
        .append(true)
        .create(true)
        .mode(ONLY_OWNER);
    let mut file = options.open(folder.join(name))?;
    file.set_permissions(Permissions::from_mode(ONLY_OWNER))?;
    end_the_last_line(&mut file)?;
    Ok(file)
}

/// The computer can have stopped in the middle of a line. The next one must not
/// be glued to it.
fn end_the_last_line(file: &mut File) -> io::Result<()> {
    if file.metadata()?.len() == 0 {
        return Ok(());
    }
    let mut last = [0];
    file.seek(SeekFrom::End(-1))?;
    file.read_exact(&mut last)?;
    match last {
        [b'\n'] => Ok(()),
        _ => file.write_all(b"\n"),
    }
}

/// When the disk is full in the middle of the line, the part is cut off again.
fn append(file: &mut File, line: &[u8]) -> io::Result<()> {
    let before = file.metadata()?.len();
    let written = file.write_all(line);
    if written.is_err() {
        // When this fails too, `end_the_last_line` ends the part.
        let _ = file.set_len(before);
    }
    written
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    fn folder(name: &str) -> PathBuf {
        let name = format!("tradinx-record-{}-{name}", std::process::id());
        let folder = std::env::temp_dir().join(name);
        let _ = fs::remove_dir_all(&folder);
        folder
    }

    fn at(text: &str) -> DateTime<Utc> {
        text.parse().unwrap()
    }

    #[test]
    fn each_user_and_day_has_a_file_that_only_the_owner_can_read() {
        let folder = folder("days");
        let mut files = Files::in_folder(folder.join("deep"));
        let message = "{ \"type\":\"x\",  \"price\":1.10 }";
        let late = at("2027-01-15T18:29:59.5Z");
        let next = at("2027-01-15T18:30:00Z");
        files.write("anna", late, message).unwrap();
        files.write("anna", late, "no\nJSON").unwrap();
        files.write("anna", next, message).unwrap();
        files.write("../b/ob", late, message).unwrap();

        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder.join("deep")), 0o700);
        let found = fs::read_dir(folder.join("deep")).unwrap();
        let mut names: Vec<_> = found.map(|row| row.unwrap().path()).collect();
        names.sort();
        assert!(names.iter().all(|path| mode(path) == 0o600));
        let ends = names
            .iter()
            .map(|path| path.file_name().unwrap().to_str().unwrap());
        let expected = [
            "%2E%2E%2Fb%2Fob-2027-01-15.jsonl",
            "anna-2027-01-15.jsonl",
            "anna-2027-01-16.jsonl",
        ];
        assert_eq!(ends.collect::<Vec<_>>(), expected);
        let lines = fs::read_to_string(&names[1]).unwrap();
        let rows: Vec<serde_json::Value> = lines
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["message"], message);
        assert_eq!(rows[0]["at"], "2027-01-15T18:29:59.500Z");
        assert_eq!(rows[1]["message"], "no\nJSON");
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_line_that_was_cut_off_is_ended_first() {
        let folder = folder("cut");
        fs::create_dir_all(&folder).unwrap();
        let path = folder.join("anna-2027-01-15.jsonl");
        fs::write(&path, "{\"at\":\"2027").unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        let mut files = Files::in_folder(folder.clone());
        files
            .write("anna", at("2027-01-15T05:00:00Z"), "x")
            .unwrap();
        let text = fs::read_to_string(&path).unwrap();
        let line = "{\"at\":\"2027-01-15T05:00:00.000Z\",\"message\":\"x\"}\n";
        assert_eq!(text, format!("{{\"at\":\"2027\n{line}"));
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        fs::remove_dir_all(folder).unwrap();
    }

    #[test]
    fn a_deleted_file_is_begun_again() {
        let folder = folder("deleted");
        let mut files = Files::in_folder(folder.clone());
        let now = at("2027-01-15T05:00:00Z");
        files.write("anna", now, "x").unwrap();
        fs::remove_dir_all(&folder).unwrap();
        files.write("anna", now, "y").unwrap();
        let text = fs::read_to_string(folder.join("anna-2027-01-15.jsonl")).unwrap();
        assert!(text.contains("\"y\""));
        fs::remove_dir_all(folder).unwrap();
    }

    /// The folder was away, and is there again.
    #[test]
    fn it_goes_on_when_the_folder_can_be_used_again() {
        let folder = folder("away");
        fs::write(&folder, "a file").unwrap();
        let mut files = Files::in_folder(folder.clone());
        let now = at("2027-01-15T05:00:00Z");
        assert!(files.write("anna", now, "x").is_err());
        fs::remove_file(&folder).unwrap();
        files.write("anna", now, "y").unwrap();
        let text = fs::read_to_string(folder.join("anna-2027-01-15.jsonl")).unwrap();
        assert!(text.contains("\"y\"") && !text.contains("\"x\""));
        fs::remove_dir_all(folder).unwrap();
    }
}
