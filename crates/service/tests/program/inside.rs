//! The service inside of the test, with a clock of its own. An entry is only copied
//! while the market is open, and a test must not depend on the hour. The program
//! has no setting for the clock, because somebody could trade by it.

use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use chrono::{DateTime, Datelike, NaiveTime, TimeDelta, Utc, Weekday};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tracing::subscriber::{set_default, DefaultGuard};
use tradinx::clock::Clock;
use tradinx::config::Config;
use tradinx::logs;
use tradinx::serve::{serve, ServeError};

use crate::site::{in_charge, Site};

/// 10 o'clock in India on the next day from Monday to Friday. It is never in the
/// past, where the database would delete what is new as too old.
fn in_market_hours(now: DateTime<Utc>) -> DateTime<Utc> {
    let ten = NaiveTime::from_hms_opt(4, 30, 0).unwrap();
    let days = now.date_naive().iter_days().skip(1);
    let is_open = |day: &chrono::NaiveDate| !matches!(day.weekday(), Weekday::Sat | Weekday::Sun);
    let day = days.into_iter().find(is_open).unwrap();
    day.and_time(ten).and_utc()
}

/// It goes on from there as fast as the real time, also over a restart.
fn open_market() -> Clock {
    static AHEAD: OnceLock<TimeDelta> = OnceLock::new();
    let ahead = *AHEAD.get_or_init(|| in_market_hours(Utc::now()) - Utc::now());
    let start = Instant::now();
    Clock::new(
        move || Utc::now() + ahead,
        move || start.elapsed(),
        tokio::time::sleep,
    )
}

pub struct Inside {
    stop: CancellationToken,
    serving: JoinHandle<Result<(), ServeError>>,
    log: Arc<Mutex<Vec<u8>>>,
    /// The log of this thread, where nothing but this test runs.
    _logs: DefaultGuard,
}

impl Inside {
    /// The service is in charge. It has the settings of the site.
    pub async fn started(site: &Site) -> Inside {
        let clock = open_market();
        let of_fake = clock.clone();
        site.fake.use_clock(move || of_fake.now());
        let config = Config::from_lookup(|name| site.setting(name)).unwrap();
        let log = Arc::<Mutex<Vec<u8>>>::default();
        let lines = log.clone();
        let logs = logs::written_by(&config, move |line| {
            lines.lock().unwrap().extend_from_slice(line);
        });
        let logs = set_default(logs);
        let stop = CancellationToken::new();
        let serving = tokio::spawn(serve(config, clock, stop.clone()));
        in_charge(site.listen).await;
        Inside {
            stop,
            serving,
            log,
            _logs: logs,
        }
    }

    /// Everything that it wrote until now.
    pub fn log(&self) -> String {
        String::from_utf8(self.log.lock().unwrap().clone()).unwrap()
    }

    pub async fn stop(self) {
        self.stop.cancel();
        let limit = Duration::from_secs(60);
        let served = tokio::time::timeout(limit, self.serving).await;
        served.expect("it goes on").unwrap().unwrap();
    }
}

#[test]
fn the_market_is_open_whenever_a_test_runs() {
    for (now, open) in [
        ("2027-01-14T03:00:00Z", "2027-01-15T04:30:00Z"),
        // Friday, Saturday and Sunday.
        ("2027-01-15T10:30:00Z", "2027-01-18T04:30:00Z"),
        ("2027-01-16T23:59:59Z", "2027-01-18T04:30:00Z"),
        ("2027-01-17T00:00:00Z", "2027-01-18T04:30:00Z"),
    ] {
        let open: DateTime<Utc> = open.parse().unwrap();
        assert_eq!(in_market_hours(now.parse().unwrap()), open, "{now}");
    }
}
