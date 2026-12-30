//! The calendar of the markets, which a start can need.

use tradinx::run::{DayKind, MarketCalendar, MarketDay};

use crate::mongo::TestDb;

/// Each user has one of their own, and the new one takes its place.
#[tokio::test]
async fn the_last_calendar_that_was_saved_is_kept() {
    let db = TestDb::new("calendar").await;
    assert_eq!(db.store.calendar("user-a").await, Ok(None));
    let of = |read_on: &str| MarketCalendar {
        read_on: read_on.parse().unwrap(),
        days: vec![MarketDay {
            date: "2027-01-26".parse().unwrap(),
            kind: DayKind::Holiday,
            exchanges: vec!["NSE".into()],
        }],
    };
    for read_on in ["2027-01-15", "2027-01-16"] {
        let calendar = of(read_on);
        db.store.save_calendar("user-a", &calendar).await.unwrap();
        assert_eq!(db.store.calendar("user-a").await, Ok(Some(calendar)));
    }
    assert_eq!(db.store.calendar("user-b").await, Ok(None));
}
