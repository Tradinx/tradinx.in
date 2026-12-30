//! How users and accounts are named in the log and in the names of files.
//!
//! On the computer of its owner they stand there as they are. A service that others
//! reach may have many users. Whoever reads its log needs to see which lines are
//! about the same user, but not who that is.

use tradinx_core::Secret;

use crate::config::Config;
use crate::login::is_this_machine;
use crate::random::hash;

/// Enough to tell the users of one service apart, and the copies of a day.
const HASH_CHARACTERS: usize = 10;
const SHOWN_OF_ACCOUNT: usize = 4;

#[derive(Clone, Debug)]
pub struct Names {
    /// None shows everything.
    key: Option<Secret>,
}

impl Names {
    pub fn new(config: &Config) -> Names {
        let is_own = is_this_machine(&config.public_url);
        Names {
            key: (!is_own).then(|| config.token_key.clone()),
        }
    }

    /// As they are.
    pub fn open() -> Names {
        Names { key: None }
    }

    pub fn are_open(&self) -> bool {
        self.key.is_none()
    }

    /// Always the same one for a user, as long as the key is.
    pub fn user(&self, user: &str) -> String {
        self.hashed("names", user)
    }

    fn hashed(&self, purpose: &str, text: &str) -> String {
        let Some(key) = &self.key else {
            return text.to_string();
        };
        let hash = hash(&format!("{} {purpose} {text}", key.expose()));
        hash.chars().take(HASH_CHARACTERS).collect()
    }

    /// The ID of a copy, a fill, an alert or a row. Many hold the numbers of accounts.
    pub fn id(&self, id: &str) -> String {
        self.hashed("hides", id)
    }

    /// The last 4 characters.
    pub fn account(&self, account: &str) -> String {
        let hidden = account.chars().count().saturating_sub(SHOWN_OF_ACCOUNT);
        match self.are_open() || hidden == 0 {
            true => account.to_string(),
            false => format!("..{}", account.chars().skip(hidden).collect::<String>()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hidden(key: &str) -> Names {
        Names {
            key: Some(Secret::new(key.to_string())),
        }
    }

    #[test]
    fn a_user_has_one_name_that_says_nothing_without_the_key() {
        let names = hidden("k1");
        let anna = names.user("anna@x.example");
        assert_eq!(anna.len(), HASH_CHARACTERS);
        assert_eq!(anna, names.user("anna@x.example"));
        assert_ne!(anna, names.user("bob@x.example"));
        assert_ne!(anna, hidden("k2").user("anna@x.example"));
    }

    #[test]
    fn an_account_shows_its_last_4_characters() {
        let names = hidden("k1");
        assert_eq!(names.account("AB1234567"), "..4567");
        assert_eq!(names.account("äöüßé"), "..öüßé");
        assert_eq!(names.account("F1"), "F1");
        assert_eq!(Names::open().account("AB1234567"), "AB1234567");
        assert_eq!(Names::open().user("anna"), "anna");
    }
}
