use tokio::time::advance;

use super::*;

const LOGIN_WAIT: Duration = Duration::from_secs(3);
const MINUTE: Duration = Duration::from_secs(60);
/// After so many refused calls in a minute Cirrus answers nothing any more.
const CIRRUS_STOPS_AT: usize = 30;

fn token(name: &str) -> Secret {
    Secret::new(name)
}

async fn refuse(budget: &Budget, need: Need, token: Option<&Secret>) {
    budget.begin(need, token).await.ok().unwrap().refused();
}

/// So many exits, each with a token of its own, were refused.
async fn refuse_exits(budget: &Budget, times: usize) {
    for n in 0..times {
        refuse(budget, Need::Exit, Some(&token(&format!("ended-{n}")))).await;
    }
}

async fn why_held(budget: &Budget, need: Need, token: Option<&Secret>) -> Option<Held> {
    budget.begin(need, token).await.err()
}

/// How many of these calls Cirrus gets when it refuses each of them.
async fn sent(budget: &Budget, need: Need, tries: usize) -> usize {
    let mut sent = 0;
    for n in 0..tries {
        let token = token(&format!("{need:?}-{n}"));
        if let Ok(mut pass) = budget.begin(need, Some(&token)).await {
            pass.refused();
            sent += 1;
        }
    }
    sent
}

#[tokio::test(start_paused = true)]
async fn a_refused_token_is_used_once_more_and_then_never_again() {
    let (budget, token) = (Budget::new(LOGIN_WAIT), token("ended"));
    refuse(&budget, Need::Read, Some(&token)).await;

    for need in [Need::Read, Need::Entry, Need::Stream, Need::Exit] {
        let held = why_held(&budget, need, Some(&token)).await;
        assert_eq!(held, Some(Held::Refused), "{need:?}");
    }
    advance(LOGIN_WAIT).await;
    refuse(&budget, Need::Exit, Some(&token)).await;

    for wait in [LOGIN_WAIT, MINUTE, 60 * MINUTE] {
        advance(wait).await;
        let held = why_held(&budget, Need::Exit, Some(&token)).await;
        assert_eq!(held, Some(Held::Refused), "{wait:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn after_a_wrong_refusal_the_token_is_as_good_as_before() {
    let (budget, token) = (Budget::new(LOGIN_WAIT), token("good"));
    for _ in 0..3 {
        refuse(&budget, Need::Read, Some(&token)).await;
        advance(LOGIN_WAIT).await;

        let again = budget.begin(Need::Read, Some(&token)).await;
        again.ok().unwrap().taken();
        assert_eq!(why_held(&budget, Need::Read, Some(&token)).await, None);
    }
}

/// Whoever exits gives up when it has to wait for more than a minute.
#[tokio::test(start_paused = true)]
async fn an_exit_is_never_told_to_wait_for_more_than_a_minute() {
    let (budget, token) = (Budget::new(LOGIN_WAIT), token("ended"));
    refuse(&budget, Need::Read, Some(&token)).await;
    refuse_exits(&budget, CIRRUS_STOPS_AT).await;
    advance(LOGIN_WAIT).await;

    let held = why_held(&budget, Need::Exit, Some(&token)).await;
    assert_eq!(held, Some(Held::Later(MINUTE)));
    let held = why_held(&budget, Need::Read, Some(&token)).await;
    assert_eq!(held, Some(Held::Later(WINDOW - LOGIN_WAIT)));

    advance(MINUTE).await;
    let held = why_held(&budget, Need::Exit, Some(&token)).await;
    assert_eq!(held, Some(Held::Later(WINDOW - LOGIN_WAIT - MINUTE)));
    advance(WINDOW - LOGIN_WAIT - MINUTE).await;
    assert_eq!(why_held(&budget, Need::Exit, Some(&token)).await, None);
}

/// What was asked before the refusal can be answered after it.
#[tokio::test(start_paused = true)]
async fn an_older_yes_does_not_make_a_refused_token_good() {
    let (budget, token) = (Budget::new(LOGIN_WAIT), token("ended"));
    let mut older = budget.begin(Need::Read, Some(&token)).await.ok().unwrap();
    refuse(&budget, Need::Read, Some(&token)).await;

    older.taken();

    let held = why_held(&budget, Need::Read, Some(&token)).await;
    assert_eq!(held, Some(Held::Refused));
}

/// Several calls at the same moment are one refusal, which can be wrong.
#[tokio::test(start_paused = true)]
async fn calls_that_were_under_way_together_count_as_one_doubt() {
    let (budget, token) = (Budget::new(LOGIN_WAIT), token("good"));
    let mut passes = Vec::new();
    for _ in 0..3 {
        passes.push(budget.begin(Need::Exit, Some(&token)).await.ok().unwrap());
    }

    passes.iter_mut().for_each(Pass::refused);
    advance(LOGIN_WAIT).await;

    assert_eq!(why_held(&budget, Need::Exit, Some(&token)).await, None);
}

#[tokio::test(start_paused = true)]
async fn one_caller_tries_again_and_the_others_wait_for_its_answer() {
    for is_taken in [true, false] {
        let (budget, token) = (Budget::new(LOGIN_WAIT), token("doubtful"));
        refuse(&budget, Need::Read, Some(&token)).await;
        advance(LOGIN_WAIT).await;
        let mut first = budget.begin(Need::Read, Some(&token)).await.ok().unwrap();

        let (other, of_other) = (budget.clone(), token.clone());
        let other =
            tokio::spawn(async move { why_held(&other, Need::Exit, Some(&of_other)).await });
        tokio::task::yield_now().await;
        assert!(!other.is_finished());
        match is_taken {
            true => first.taken(),
            false => first.refused(),
        }

        let expected = (!is_taken).then_some(Held::Refused);
        assert_eq!(other.await.unwrap(), expected);
    }
}

/// The connection was lost, or the caller went away.
#[tokio::test(start_paused = true)]
async fn after_a_try_without_an_answer_somebody_else_tries() {
    let (budget, token) = (Budget::new(LOGIN_WAIT), token("doubtful"));
    refuse(&budget, Need::Read, Some(&token)).await;
    advance(LOGIN_WAIT).await;

    drop(budget.begin(Need::Read, Some(&token)).await);

    assert_eq!(why_held(&budget, Need::Exit, Some(&token)).await, None);
}

#[tokio::test(start_paused = true)]
async fn a_caller_does_not_wait_for_ever_for_another() {
    let (budget, token) = (Budget::new(LOGIN_WAIT), token("doubtful"));
    refuse(&budget, Need::Read, Some(&token)).await;
    advance(LOGIN_WAIT).await;
    let _slow = budget.begin(Need::Read, Some(&token)).await;

    let held = why_held(&budget, Need::Exit, Some(&token)).await;

    assert_eq!(held, Some(Held::Later(A_MOMENT)));
}

#[tokio::test(start_paused = true)]
async fn what_can_wait_waits_first() {
    let order = [
        (Need::Login, 12),
        (Need::Read, 15),
        (Need::Entry, 18),
        (Need::Renewal, 22),
        (Need::Stream, 26),
    ];
    for (need, limit) in order {
        let budget = Budget::default();
        refuse_exits(&budget, limit - 1).await;
        assert_eq!(why_held(&budget, need, None).await, None, "{need:?}");

        refuse(&budget, Need::Exit, Some(&token("one more"))).await;
        let held = why_held(&budget, need, None).await;
        assert!(matches!(held, Some(Held::Later(_))), "{need:?}");
    }
}

/// However many were refused: their own access is not over.
#[tokio::test(start_paused = true)]
async fn an_exit_with_a_good_token_is_never_held_back() {
    let budget = Budget::default();
    refuse_exits(&budget, 100).await;

    let good = token("good");
    for _ in 0..100 {
        let pass = budget.begin(Need::Exit, Some(&good)).await;
        pass.ok().unwrap().taken();
    }
}

#[tokio::test(start_paused = true)]
async fn all_that_can_wait_together_stays_below_the_limit_of_cirrus() {
    let budget = Budget::default();
    let mut all = 0;
    for need in [
        Need::Login,
        Need::Read,
        Need::Entry,
        Need::Renewal,
        Need::Stream,
    ] {
        all += sent(&budget, need, 100).await;
    }
    assert!(all < CIRRUS_STOPS_AT, "{all} calls were refused");
}

/// All of them ask before one of them is answered.
#[tokio::test(start_paused = true)]
async fn doubtful_calls_count_while_they_are_under_way() {
    for (need, most) in [(Need::Login, MOST_LOGINS), (Need::Renewal, MOST_DOUBTFUL)] {
        let budget = Budget::default();
        let mut under_way = Vec::new();
        for _ in 0..most {
            under_way.push(budget.begin(need, None).await.ok().unwrap());
        }
        let held = why_held(&budget, need, None).await;
        assert_eq!(held, Some(Held::Later(A_MOMENT)), "{need:?}");
        // They hold up nothing else.
        assert_eq!(why_held(&budget, Need::Read, None).await, None);

        under_way.pop().unwrap().taken();
        assert_eq!(why_held(&budget, need, None).await, None);
    }
}

#[tokio::test(start_paused = true)]
async fn repeats_with_refused_tokens_are_limited_whatever_they_are_for() {
    let budget = Budget::default();
    refuse_exits(&budget, 20).await;
    let mut repeated = 0;
    for n in 0..20 {
        let ended = token(&format!("ended-{n}"));
        if let Ok(mut pass) = budget.begin(Need::Exit, Some(&ended)).await {
            pass.refused();
            repeated += 1;
        }
    }
    assert_eq!(repeated, MOST_DOUBTFUL - 20);
}

#[tokio::test(start_paused = true)]
async fn made_up_codes_leave_room_for_the_others() {
    let budget = Budget::default();
    assert_eq!(sent(&budget, Need::Login, 100).await, MOST_LOGINS);
    for need in [Need::Read, Need::Entry, Need::Renewal, Need::Stream] {
        assert_eq!(why_held(&budget, need, None).await, None, "{need:?}");
    }
}

#[tokio::test(start_paused = true)]
async fn after_a_minute_there_is_room_again() {
    let budget = Budget::default();
    refuse_exits(&budget, 5).await;
    advance(MINUTE / 2).await;
    refuse_exits(&budget, 15).await;

    let Some(Held::Later(wait)) = why_held(&budget, Need::Read, None).await else {
        panic!("it is not held back");
    };
    assert!(wait > MINUTE / 2 && wait <= WINDOW, "{wait:?}");
    advance(wait).await;
    assert_eq!(why_held(&budget, Need::Read, None).await, None);
}

#[test]
fn a_call_that_is_held_back_looks_like_an_answer_of_cirrus() {
    let wait = Duration::from_millis(1500);
    let error = CirrusError::from(Held::Later(wait));
    assert!(error.is_retryable());
    let CirrusError::Refused {
        status,
        retry_after_ms,
        ..
    } = error
    else {
        panic!("another error");
    };
    assert_eq!((status, retry_after_ms), (429, Some(1500)));
    let refused = CirrusError::from(Held::Refused);
    assert!(matches!(refused, CirrusError::Unauthorized));
}
