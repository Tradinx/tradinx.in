//! What is only read to be shown: the newest copies, and who is connected.

use mongodb::bson::{doc, Bson, Document};
use mongodb::options::IndexOptions;
use tradinx_core::Copy;

use super::{connections, index, limited, names, Store, StoreError};

impl Store {
    pub(super) async fn make_watch_index(&self) -> Result<(), StoreError> {
        let newest = index(newest_first(), IndexOptions::default());
        self.copies().create_index(newest).await?;
        Ok(())
    }

    /// The newest copies of a user, the oldest of them first. Without those that
    /// cannot be read.
    pub async fn newest_copies(&self, user: &str, most: i64) -> Result<Vec<Copy>, StoreError> {
        let copies = self.copies();
        let mut order = newest_first();
        order.remove("user");
        let find = copies.find(doc! { "user": user }).sort(order).limit(most);
        let found = limited(async {
            let account = ["copy", "follower"];
            self.found(("copies", &account), find.await?).await
        });
        let rows = found.await?.rows.into_iter().rev();
        Ok(rows.map(|row| row.copy).collect())
    }

    /// Everybody who has ever logged in, also when the access was removed since.
    pub async fn connected_users(&self) -> Result<Vec<String>, StoreError> {
        let rows = self.db.collection::<Document>(connections::COLLECTION);
        let users: Vec<Bson> = limited(async { rows.distinct("_id", doc! {}).await }).await?;
        names(users)
    }
}

fn newest_first() -> Document {
    // The last field, because two setups can have the same version at one moment.
    doc! { "user": 1, "created_at": -1, "version": -1, "position": -1, "setup_id": -1 }
}
