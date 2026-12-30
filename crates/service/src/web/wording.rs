//! The texts of the service, in the words of the site: it knows a setup by its name, an
//! instrument by what Cirrus calls it, and "Done" as another button.

use std::collections::BTreeSet;

use tradinx_core::InstrumentId;

use super::labels::Known;
use super::look::Look;
use super::Shared;
use crate::alerts::SavedAlert;

const SETUP: &str = "setup ";
const OF: &str = "of ";

impl Look {
    /// A text of the service for the site.
    pub fn text(&self, text: &str) -> String {
        let text = self.numbers.hide(text);
        let text = text.replace("\"Done\"", "\"Mark as done\"");
        let names = self.names.iter();
        names.fold(text, |text, (id, name)| renamed(&text, SETUP, id, name))
    }
}

impl Known {
    /// The text with the names of these instruments.
    pub fn named_in(&self, text: String) -> String {
        self.all().fold(text, |text, (instrument, name)| {
            let text = renamed(&text, OF, &instrument.0, name);
            // A text can also begin with it.
            match text.strip_prefix(&instrument.0) {
                Some(rest) if is_end(rest) => format!("{name}{rest}"),
                _ => text,
            }
        })
    }
}

/// The names of all instruments that these alerts are about.
pub async fn labels_in<'a>(
    shared: &Shared,
    look: &Look,
    alerts: impl Iterator<Item = &'a SavedAlert>,
) -> Known {
    let traded = look.now.positions.values();
    let traded = traded.flat_map(|positions| positions.nets.keys());
    let traded: BTreeSet<&InstrumentId> = traded.map(|key| &key.instrument).collect();
    let mut named = BTreeSet::new();
    for saved in alerts {
        let own = saved.parts.iter().filter_map(|part| part.key.as_ref());
        named.extend(own.map(|key| key.instrument.clone()));
        // One about an account names what it is about only in its text.
        let is_in = |instrument: &&&InstrumentId| saved.alert.text.contains(&instrument.0);
        named.extend(traded.iter().filter(is_in).map(|one| (*one).clone()));
    }
    shared.labels.of(&look.user, named).await
}

/// Whole words only, and only right after `before`: a number can also be one of units.
fn renamed(text: &str, before: &str, from: &str, to: &str) -> String {
    let wanted = format!("{before}{from}");
    let mut done = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(begin) = rest.find(&wanted) {
        let (own, after) = rest.split_at(begin + wanted.len());
        match is_end(after) {
            true => done.extend([&own[..begin], before, to]),
            false => done.push_str(own),
        }
        rest = after;
    }
    done + rest
}

fn is_end(rest: &str) -> bool {
    !rest.starts_with(|next: char| next.is_alphanumeric())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_whole_name_after_its_word_is_another_one() {
        let text = "75 units of 75, 75 units of 755 and 1 of 75. The setup 75";
        let expected = "75 units of NIFTY, 75 units of 755 and 1 of NIFTY. The setup 75";
        assert_eq!(renamed(text, OF, "75", "NIFTY"), expected);
        assert_eq!(
            renamed("The setup s1.", SETUP, "s1", "Mine"),
            "The setup Mine."
        );
    }
}
