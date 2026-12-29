//! Words of the texts after which the user exits units by hand.

/// For every text that names units which an earlier alert can have named: nobody
/// but the user knows that they are the same ones.
pub const EXITED: &str = "If you have exited them yourself already, only mark this as done.";
/// The alert before can have named fewer of them.
pub const EXITED_SOME: &str = "If you have exited some of them, exit only the others.";

/// Why nothing may be exited by hand in a setup that is on.
pub const UNSEEN: &str = "this service does not see what you exit, and would otherwise exit as \
                          many again later, also units of your own.";

/// For every text after which a user may exit units by hand. `which` setups, with
/// "is" or "are". Turning a setup on again begins a new book, and its alert names
/// what the old one still had.
pub fn off_first(which: &str) -> String {
    format!("make sure first that {which} turned off: {UNSEEN}")
}

/// An order from before can still be open at the broker, and it would exit as many
/// again.
pub const CANCEL_AND_EXIT: &str =
    "If you do not want them, first cancel every open order for them in \
                            your broker's app, and then exit them there.";

/// After the number of units of a short position.
pub const SOLD: &str = " (sold, to be bought back)";

/// What the user does with units of one position. Whoever also holds units of
/// their own sees a long position in the app, and would sell for "exit".
pub(super) struct Words {
    pub exit: &'static str,
    pub exited_all: &'static str,
    pub exited_some: &'static str,
    pub unwanted: &'static str,
    pub cancel_and_exit: &'static str,
    /// This service does not see what is done by hand, so only this ends the alert.
    pub mark: &'static str,
}

const EXIT: Words = Words {
    exit: "exit them",
    exited_all: EXITED,
    exited_some: EXITED_SOME,
    unwanted: "you do not want them",
    cancel_and_exit: CANCEL_AND_EXIT,
    mark: "Mark this as done once you have exited them.",
};

const BUY_BACK: Words = Words {
    exit: "buy them back",
    exited_all: "If you have bought them back yourself already, only mark this as done.",
    exited_some: "If you have bought back some of them, buy back only the others.",
    unwanted: "you do not want them to stay sold",
    cancel_and_exit: "If you do not want them to stay sold, first cancel every open order for \
                      them in your broker's app, and then buy them back there.",
    mark: "Mark this as done once you have bought them back.",
};

impl Words {
    pub fn of(is_sold: bool) -> &'static Words {
        match is_sold {
            true => &BUY_BACK,
            false => &EXIT,
        }
    }

    /// For units that nothing exits any more.
    pub fn only_by_the_user(&self) -> String {
        format!(
            "{} {} {} {}",
            self.exited_all, self.exited_some, self.cancel_and_exit, self.mark
        )
    }
}
