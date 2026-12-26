use super::*;

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
}

/// The step at second 0 for an access token with this many seconds left.
fn step(left: i64, first_try: Option<i64>, next_try: Option<i64>) -> Step {
    let marks = match next_try {
        Some(next) => Marks::new(first_try.map(at), at(next)),
        None => Marks::default(),
    };
    next_step(at(left), marks, at(0))
}

fn repeated(first_try: i64, is_urgent: bool) -> Step {
    Step::Try(Try {
        first_try_at: at(first_try),
        is_repeated: true,
        is_urgent,
    })
}

#[test]
fn a_token_is_refreshed_when_under_an_hour_is_left() {
    let first = |is_urgent| {
        Step::Try(Try {
            first_try_at: at(0),
            is_repeated: false,
            is_urgent,
        })
    };
    assert_eq!(step(3600, None, None), Step::Use);
    assert_eq!(step(3599, None, None), first(false));
    assert_eq!(step(10, None, None), first(true));
}

#[test]
fn it_is_repeated_only_in_time() {
    assert_eq!(step(600, Some(-24), Some(-20)), repeated(-24, false));
    assert_eq!(step(600, Some(-24), Some(3)), Step::Wait);
    assert_eq!(step(600, Some(-25), Some(-20)), Step::Use);
    assert_eq!(step(600, Some(-3000), Some(-2990)), Step::Use);
}

#[test]
fn a_clock_that_was_set_back_repeats_nothing() {
    assert_eq!(step(600, Some(5), Some(-1)), Step::Use);
}

#[test]
fn without_a_good_token_it_is_sent_again() {
    assert_eq!(step(10, Some(-3000), Some(-2990)), repeated(0, true));
    assert_eq!(step(-90, Some(-24), Some(0)), repeated(-24, true));
    assert_eq!(step(-90, Some(-25), Some(1)), Step::GiveUp);
}

#[test]
fn a_pause_after_nothing_was_sent_is_kept() {
    assert_eq!(step(600, None, Some(1)), Step::Use);
    assert_eq!(step(5, None, Some(1)), Step::GiveUp);
}

fn a_try(is_repeated: bool) -> Try {
    Try {
        first_try_at: at(-20),
        is_repeated,
        is_urgent: false,
    }
}

#[test]
fn nothing_leaves_after_28_seconds() {
    let limit = |now| a_try(true).limit(at(now)).map(|limit| limit.as_secs());
    assert_eq!(limit(-20), Some(8));
    assert_eq!(limit(0), Some(8));
    assert_eq!(limit(5), Some(3));
    assert_eq!(limit(8), None);
    assert_eq!(limit(60), None);
}

#[test]
fn only_a_first_try_that_did_nothing_clears_the_mark() {
    let did_nothing = [
        OAuthError::NotSent("x".into()),
        OAuthError::OurFault("invalid_client"),
        OAuthError::SlowDown { wait: None },
    ];
    for error in did_nothing {
        let after = |is_repeated| a_try(is_repeated).marks_after(&error, at(0));
        assert_eq!(after(false).first_try_at(), None, "{error:?}");
        assert_eq!(after(true).first_try_at(), Some(at(-20)), "{error:?}");
    }
    let lost = a_try(false).marks_after(&OAuthError::NoAnswer("x".into()), at(0));
    assert_eq!(lost.first_try_at(), Some(at(-20)));
    assert_eq!(lost.next_try_at(), Some(at(1)));
}

#[test]
fn cirrus_can_ask_for_a_pause_but_not_for_a_day() {
    let next = |wait| {
        let error = OAuthError::SlowDown { wait };
        let marks = a_try(false).marks_after(&error, at(0));
        (marks.next_try_at().unwrap() - at(0)).num_seconds()
    };
    assert_eq!(next(None), 30);
    assert_eq!(next(Some(Duration::ZERO)), 1);
    assert_eq!(next(Some(Duration::from_secs(90))), 90);
    assert_eq!(next(Some(Duration::MAX)), 30);
    assert_eq!(next(Some(Duration::from_secs(86_400))), 300);
}
