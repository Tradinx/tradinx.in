//! Words of the texts after which the user exits units by hand.

/// Why nothing may be exited by hand in a setup that is on.
pub const UNSEEN: &str = "this service does not see what you exit, and would otherwise exit as \
                          many again later, also units of your own.";

/// For texts that name no units, so that "Done" cannot take any out of the book, and
/// after which a user may exit some by hand. `which` setups, with "is" or "are".
/// Turning a setup on again begins a new book, and its alert names what the old one
/// still had.
pub fn off_first(which: &str) -> String {
    format!("make sure first that {which} turned off: {UNSEEN}")
}

/// After the number of units of a short position.
pub const SOLD: &str = " (sold, to be bought back)";

/// Of two alerts about the same position one can be closed already.
pub const NOT_AMONG: &str = "Units that you have marked as done already are not among them.";

/// What the user does with units of one position. Whoever also holds units of
/// their own sees a long position in the app, and would sell for "exit".
pub(super) struct Words {
    pub exit: &'static str,
    exited: &'static str,
    /// What nothing does any more after "Done".
    pub exits: &'static str,
    exited_any: &'static str,
    exited_some: &'static str,
    unwanted: &'static str,
}

const EXIT: Words = Words {
    exit: "exit them",
    exited: "exited them",
    exits: "exits them",
    exited_any: "exited any of them",
    exited_some: "If you have exited some of them, exit only the others.",
    unwanted: "you do not want them",
};

const BUY_BACK: Words = Words {
    exit: "buy them back",
    exited: "bought them back",
    exits: "buys them back",
    exited_any: "bought back any of them",
    exited_some: "If you have bought back some of them, buy back only the others.",
    unwanted: "you do not want them to stay sold",
};

impl Words {
    pub fn of(is_sold: bool) -> &'static Words {
        match is_sold {
            true => &BUY_BACK,
            false => &EXIT,
        }
    }

    /// For units that one of the two buttons takes care of. "Done" comes before the
    /// user exits anything: until then an exit can still take units of their own.
    pub fn choose(&self) -> String {
        format!(
            "Choose \"Exit now\" to {}. If you have {} in your broker's app already, or want to do \
             that yourself, first cancel every open order for them there, and then choose \"Done\" \
             instead: nothing here {} any more after that, and you {} there as far as they are \
             still open. {NOT_AMONG}",
            self.exit, self.exited_any, self.exits, self.exit
        )
    }

    /// For units that may be sold already while nothing exits them any more.
    pub fn look_and_exit(&self) -> String {
        format!(
            "{} {} If {}, first cancel every open order for them in your broker's app, and then {} \
             there. {} {NOT_AMONG}",
            self.only_done(),
            self.exited_some,
            self.unwanted,
            self.exit,
            self.done_once()
        )
    }

    /// The same for units that no book knows. `also` is what must be so besides.
    pub fn exit_there(&self, also: &str) -> String {
        format!(
            "{} {} Otherwise check the position in your broker's app and {} there if {also}{}. {} \
             {NOT_AMONG}",
            self.only_done(),
            self.exited_some,
            self.exit,
            self.unwanted,
            self.done_once()
        )
    }

    /// Nobody but the user knows whether they are units that an earlier alert has
    /// named.
    fn only_done(&self) -> String {
        format!(
            "If you have {} yourself already, only choose \"Done\".",
            self.exited
        )
    }

    fn done_once(&self) -> String {
        format!("Choose \"Done\" once you have {}.", self.exited)
    }
}
