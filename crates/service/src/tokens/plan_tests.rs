use super::*;

fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap()
}

/// At second 0, for a token that lasted a day and has this many seconds left.
fn seen(left: i64, first_try: Option<i64>, next_try: Option<i64>) -> Seen {
    let marks = match next_try {
        Some(next) => Marks::new(first_try.map(at), at(next), None),
        None => Marks::default(),
    };
    Seen {
        expires_at: at(left),
        refresh_at: at(left - 3600),
        marks,
        is_refused: false,
        age: first_try.and_then(|first| age(at(first), at(0), None)),
        now: at(0),
    }
}

fn step(left: i64, first_try: Option<i64>, next_try: Option<i64>) -> Step {
    next_step(&seen(left, first_try, next_try))
}

fn refused(left: i64, marks: Marks) -> Step {
    let first = marks.first_try_at();
    next_step(&Seen {
        marks,
        is_refused: true,
        age: first.and_then(|first| age(first, at(0), None)),
        ..seen(left, None, None)
    })
}

fn first(is_urgent: bool) -> Try {
    Try {
        first_try_at: at(0),
        is_first: true,
        is_urgent,
        is_repeated: false,
        forced_at: None,
    }
}

fn repeated(first_try: i64, is_urgent: bool) -> Try {
    Try {
        first_try_at: at(first_try),
        is_first: first_try == 0,
        is_repeated: true,
        ..first(is_urgent)
    }
}

#[test]
fn a_token_is_refreshed_when_under_an_hour_is_left() {
    assert_eq!(step(3600, None, None), Step::Use);
    assert_eq!(step(3599, None, None), Step::Try(first(false)));
    assert_eq!(step(10, None, None), Step::Try(first(true)));
}

#[test]
fn a_short_life_is_refreshed_at_its_half() {
    let after = |lasts| (refresh_at(at(0), TimeDelta::seconds(lasts)) - at(0)).num_seconds();
    assert_eq!(after(86_400), 82_800);
    assert_eq!(after(7_200), 3_600);
    assert_eq!(after(7_198), 3_599);
    assert_eq!(after(300), 150);
}

#[test]
fn it_is_repeated_only_in_time() {
    let again = Step::Try(repeated(-14, false));
    assert_eq!(step(600, Some(-14), Some(-10)), again);
    assert_eq!(step(600, Some(-14), Some(3)), Step::Wait);
    assert_eq!(step(600, Some(-15), Some(-10)), Step::Use);
    assert_eq!(step(600, Some(-3000), Some(-2990)), Step::Use);
}

#[test]
fn the_longer_time_since_the_first_try_counts() {
    let age = |by_clock: i64, steady: Option<u64>| {
        let age = age(at(-by_clock), at(0), steady.map(Duration::from_secs));
        age.map(|age| age.num_seconds())
    };
    assert_eq!(age(9, None), Some(9), "a try of another process");
    assert_eq!(age(-5, None), None, "nobody knows");
    assert_eq!(age(-5, Some(4)), Some(4), "the clock was set back");
    assert_eq!(age(3, Some(20)), Some(20), "the clock was set back");
    assert_eq!(age(3600, Some(4)), Some(3600), "the computer slept");
    assert!(!may_repeat(None));
}

#[test]
fn without_a_good_token_it_is_sent_again() {
    let anew = Step::Try(repeated(0, true));
    assert_eq!(step(10, Some(-3000), Some(-2990)), anew);
    assert_eq!(
        step(-90, Some(-14), Some(0)),
        Step::Try(repeated(-14, true))
    );
    assert_eq!(step(-90, Some(-15), Some(1)), Step::GiveUp);
}

#[test]
fn a_pause_after_nothing_was_sent_is_kept() {
    assert_eq!(step(600, None, Some(1)), Step::Use);
    assert_eq!(step(5, None, Some(1)), Step::GiveUp);
}

#[test]
fn a_refused_token_is_replaced_once_a_minute() {
    let forced = |this: Try| {
        let forced_at = Some(at(0));
        Step::Try(Try { forced_at, ..this })
    };
    let marks = |first: Option<i64>, next, forced: Option<i64>| {
        Marks::new(first.map(at), at(next), forced.map(at))
    };
    let day = 86_400;
    assert_eq!(refused(day, Marks::default()), forced(first(true)));
    assert_eq!(refused(day, marks(None, 0, Some(-59))), Step::GiveUp);
    assert_eq!(refused(day, marks(None, 0, Some(-60))), forced(first(true)));
    assert_eq!(refused(day, marks(None, 5, None)), Step::GiveUp);
    // A lost answer is still asked for again.
    let lost = marks(Some(-9), 0, Some(-9));
    assert_eq!(refused(day, lost), forced(repeated(-9, true)));
    // A token that is over anyway is refreshed as always.
    let this = first(true);
    let forced_at = Some(at(-9));
    let ordinary = Step::Try(Try { forced_at, ..this });
    assert_eq!(refused(-1, marks(None, 0, Some(-9))), ordinary);
}

#[test]
fn nothing_leaves_after_18_seconds() {
    let limit = |age| Try::limit(Some(TimeDelta::seconds(age))).map(|limit| limit.as_secs());
    assert_eq!(limit(0), Some(8));
    assert_eq!(limit(10), Some(8));
    assert_eq!(limit(14), Some(4));
    assert_eq!(limit(18), None);
    assert_eq!(limit(60), None);
    assert_eq!(Try::limit(None), None);
}

#[test]
fn only_a_first_try_that_did_nothing_clears_the_mark() {
    let did_nothing = [
        OAuthError::NotSent("x".into()),
        OAuthError::OurFault("invalid_client"),
        OAuthError::SlowDown { wait: None },
    ];
    for error in did_nothing {
        let cleared = first(false).marks_after(&error, at(5));
        assert_eq!(cleared.first_try_at(), None, "{error:?}");
        let kept = repeated(-9, false).marks_after(&error, at(5));
        assert_eq!(kept.first_try_at(), Some(at(-9)), "{error:?}");
    }
    let lost = first(false).marks_after(&OAuthError::NoAnswer("x".into()), at(5));
    assert_eq!(lost.first_try_at(), Some(at(0)));
    assert_eq!(lost.next_try_at(), Some(at(6)));
}

#[test]
fn after_a_fault_of_ours_there_is_always_a_minute() {
    for this in [first(true), repeated(-9, true)] {
        let marks = this.marks_after(&OAuthError::OurFault("invalid_client"), at(0));
        assert_eq!(marks.next_try_at(), Some(at(60)));
    }
}

#[test]
fn cirrus_can_ask_for_a_pause_but_not_for_a_day() {
    let next = |wait| {
        let error = OAuthError::SlowDown { wait };
        let marks = first(false).marks_after(&error, at(0));
        (marks.next_try_at().unwrap() - at(0)).num_seconds()
    };
    assert_eq!(next(None), 30);
    assert_eq!(next(Some(Duration::ZERO)), 1);
    assert_eq!(next(Some(Duration::from_secs(90))), 90);
    assert_eq!(next(Some(Duration::MAX)), 30);
    assert_eq!(next(Some(Duration::from_secs(86_400))), 300);
}
