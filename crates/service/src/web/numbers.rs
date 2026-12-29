//! Account numbers never reach a browser beyond their last 4 characters. The site
//! knows an account by an ID that is worked out from its number and a secret, so it
//! is the same every time and says nothing.

use std::collections::BTreeMap;

use tradinx_core::{AccountId, Secret};

use crate::random::hash;

const SHOWN: usize = 4;

/// All account numbers that can turn up in what one user is shown.
pub struct Numbers {
    key: Secret,
    user: String,
    accounts: BTreeMap<String, AccountId>,
}

impl Numbers {
    pub fn new(key: &Secret, user: &str) -> Numbers {
        Numbers {
            key: key.clone(),
            user: user.to_string(),
            accounts: BTreeMap::new(),
        }
    }

    pub fn with(self, accounts: impl IntoIterator<Item = AccountId>) -> Numbers {
        let new: Vec<_> = accounts
            .into_iter()
            .map(|account| (self.id(&account), account))
            .collect();
        let accounts = self.accounts.into_iter().chain(new).collect();
        Numbers { accounts, ..self }
    }

    pub fn id(&self, account: &AccountId) -> String {
        self.opaque("account", &account.0)
    }

    /// Only an account of this user is found.
    pub fn find(&self, id: &str) -> Option<&AccountId> {
        self.accounts.get(id)
    }

    /// An ID for something whose own ID holds an account number.
    pub fn opaque(&self, what: &str, id: &str) -> String {
        // Hashed twice, and with the lengths, so that nothing can be added to it and
        // no two different ones look the same.
        let (user, what) = (&self.user, what);
        let one = format!("{}:{user}{}:{what}{id}", user.len(), what.len());
        hash(&format!("{}{}", self.key.expose(), hash(&one)))
    }

    /// The text with the end of each number instead of all of it.
    pub fn hide(&self, text: &str) -> String {
        let numbers = self.accounts.values().map(|account| account.0.as_str());
        let mut numbers: Vec<_> = numbers.filter(|number| is_long(number)).collect();
        // One can be a part of another.
        numbers.sort_by_key(|number| std::cmp::Reverse(number.len()));
        numbers.iter().fold(text.to_string(), hidden)
    }
}

fn is_long(number: &str) -> bool {
    number.chars().count() > SHOWN
}

pub fn tail(account: &AccountId) -> &str {
    let mut ends = account.0.char_indices().rev();
    let begin = ends.nth(SHOWN - 1).map_or(0, |(begin, _)| begin);
    &account.0[begin..]
}

/// However it is written: a broker can use small letters.
fn hidden(text: String, number: &&str) -> String {
    let (lower, wanted) = (text.to_ascii_lowercase(), number.to_ascii_lowercase());
    let number = AccountId((*number).to_string());
    let shown = format!("…{}", tail(&number));
    let mut done = String::with_capacity(text.len());
    let mut rest = 0;
    for (begin, _) in lower.match_indices(&wanted) {
        done.push_str(&text[rest..begin]);
        done.push_str(&shown);
        rest = begin + wanted.len();
    }
    done.push_str(&text[rest..]);
    done
}

#[cfg(test)]
mod tests {
    use super::*;

    fn numbers(user: &str, all: &[&str]) -> Numbers {
        let numbers = Numbers::new(&Secret::new("key"), user);
        numbers.with(all.iter().map(|number| AccountId((*number).to_string())))
    }

    #[test]
    fn a_number_is_shown_by_its_end_only() {
        let numbers = numbers("U1", &["ABC123456", "123456", "L1"]);
        let text = "ABC123456 and abc123456, 123456. L1 stays, é too";
        let expected = "…3456 and …3456, …3456. L1 stays, é too";
        assert_eq!(numbers.hide(text), expected);
        let tails = ["ABC123456", "L1", "né1234"].map(|id| tail(&AccountId(id.into())).to_string());
        assert_eq!(tails, ["3456", "L1", "1234"]);
    }

    #[test]
    fn an_id_is_always_the_same_and_only_for_one_user() {
        let account = AccountId("ABC123456".into());
        let (one, other) = (numbers("U1", &["ABC123456"]), numbers("U2", &[]));
        let id = one.id(&account);
        assert_eq!(id, numbers("U1", &[]).id(&account));
        assert_eq!(one.find(&id), Some(&account));
        assert_eq!((other.find(&id), one.find("ABC123456")), (None, None));
        assert_ne!(id, other.id(&account));
        assert_ne!(id, one.opaque("copy", "ABC123456"));
        let other_key = Numbers::new(&Secret::new("other"), "U1");
        assert_ne!(id, other_key.id(&account));
    }
}
