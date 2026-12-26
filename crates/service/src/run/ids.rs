//! The marks on the orders that TradinX places. The same copy always gets the
//! same ones, also after a restart.

use sha2::{Digest, Sha256};

/// Orders of the lead with this start are not copied.
pub(super) const PREFIX: &str = "tdx-";
/// Bytes of the hash that are kept, two characters each. A client tag may have
/// 64 characters.
const HASH_BYTES: usize = 20;

/// Each part with its length first, so two different lists never look the same.
fn hash(parts: [&str; 2]) -> String {
    let hash = parts.iter().fold(Sha256::new(), |hash, part| {
        let length = (part.len() as u64).to_be_bytes();
        hash.chain_update(length).chain_update(part)
    });
    let bytes = hash.finalize();
    let text = bytes.iter().take(HASH_BYTES);
    text.map(|byte| format!("{byte:02x}")).collect()
}

/// The tag that every order of this copy carries.
pub fn client_tag(user: &str, copy_id: &str) -> String {
    format!("{PREFIX}{}", hash([user, copy_id]))
}

/// The key of a request with entries of one fill. Cirrus remembers it with the
/// request, so it must never stand for two of them: `attempt` is 0 for the
/// first request of the fill, and for an entry that is sent alone it is the
/// place of that entry in the fill, from 1.
pub fn entry_key(user: &str, fill_id: &str, attempt: u32) -> String {
    let name = format!("{PREFIX}{}-e", hash([user, fill_id]));
    match attempt {
        0 => name,
        place => format!("{name}{place}"),
    }
}

/// The key of an exit. `attempt` goes up only once it is clear what became of
/// the try before.
pub fn exit_key(user: &str, copy_id: &str, attempt: u32) -> String {
    format!("{PREFIX}{}-x{attempt}", hash([user, copy_id]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_has_the_prefix_and_40_characters() {
        let tag = client_tag("U1", "C1");
        // Worked out apart from this code.
        assert_eq!(tag, "tdx-91acbc7e9b81603fb0b118f7c58cbfce961df3f3");
        assert_eq!(client_tag("U1", "C1"), tag);
    }

    #[test]
    fn users_copies_and_fills_never_share_one() {
        assert_ne!(client_tag("U1", "2C"), client_tag("U12", "C"));
        assert_ne!(client_tag("U1", "C1"), client_tag("U2", "C1"));
        let first = entry_key("U1", "F1", 0);
        assert!(first.ends_with("-e"));
        assert_eq!(entry_key("U1", "F1", 2), format!("{first}2"));
        assert_ne!(entry_key("U2", "F1", 0), first);
        assert_ne!(entry_key("U1", "F2", 0), first);
        let exit = exit_key("U1", "C1", 5);
        assert_eq!(exit, format!("{}-x5", client_tag("U1", "C1")));
        assert_ne!(exit_key("U1", "C1", 4), exit);
        assert_ne!(exit_key("U2", "C1", 5), exit);
    }
}
