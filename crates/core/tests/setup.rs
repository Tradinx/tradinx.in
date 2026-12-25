use rust_decimal_macros::dec;
use std::collections::BTreeSet;
use tradinx_core::{
    validate, AccountId, Follower, FollowerState, OrderState, Product, Segment, Setup, SetupError,
    SetupState, Side, Size,
};

fn acc(id: &str) -> AccountId {
    AccountId(id.to_string())
}

fn follower(id: &str) -> Follower {
    Follower::with_starting_limits(acc(id), Size::FixedLots(1))
}

fn setup_of(id: &str, lead: &str, followers: Vec<Follower>) -> Setup {
    Setup {
        id: id.to_string(),
        user: "U1".to_string(),
        lead: acc(lead),
        followers,
        state: SetupState::Off,
    }
}

fn setup(lead: &str, count: usize) -> Setup {
    let followers = (1..=count).map(|n| follower(&format!("F{n}"))).collect();
    setup_of("S1", lead, followers)
}

fn with_follower(change: impl FnOnce(Follower) -> Follower) -> Setup {
    setup_of("S1", "L", vec![change(follower("F1"))])
}

#[test]
fn starting_limits_match_the_design() {
    let f = Follower::with_starting_limits(acc("F1"), Size::FixedLots(1));
    assert_eq!(
        (f.max_lots, f.daily_loss, f.max_delay_secs, f.max_gap_pct),
        (20, dec!(10000), 10, dec!(1))
    );
    assert_eq!(
        f.segments,
        BTreeSet::from([Segment::IntradayStocks, Segment::Futures, Segment::Options])
    );
    assert_eq!(
        f.products,
        BTreeSet::from([Product::Mis, Product::Carryforward])
    );
    assert_eq!(f.state, FollowerState::On);
    assert_eq!((f.account, f.size), (acc("F1"), Size::FixedLots(1)));
}

#[test]
fn accepts_1_to_20_followers() {
    assert_eq!(validate(&setup("L", 0), &[]), Err(SetupError::NoFollowers));
    assert_eq!(validate(&setup("L", 1), &[]), Ok(()));
    assert_eq!(validate(&setup("L", 20), &[]), Ok(()));
    assert_eq!(
        validate(&setup("L", 21), &[]),
        Err(SetupError::TooManyFollowers)
    );
}

#[test]
fn a_lead_cannot_follow_itself() {
    let s = setup_of("S1", "L", vec![follower("L")]);
    assert_eq!(validate(&s, &[]), Err(SetupError::LeadIsFollower(acc("L"))));
}

#[test]
fn an_account_follows_one_lead() {
    let other = setup_of("S2", "L2", vec![follower("F1")]);
    assert_eq!(
        validate(&setup("L", 1), &[other]),
        Err(SetupError::AlreadyFollows(acc("F1")))
    );
}

#[test]
fn an_account_is_listed_once_in_a_setup() {
    let s = setup_of("S1", "L", vec![follower("F1"), follower("F1")]);
    assert_eq!(
        validate(&s, &[]),
        Err(SetupError::AlreadyFollows(acc("F1")))
    );
}

#[test]
fn a_lead_cannot_be_a_follower_elsewhere() {
    let follows_it = setup_of("S2", "L2", vec![follower("L")]);
    assert_eq!(
        validate(&setup("L", 1), &[follows_it]),
        Err(SetupError::LeadIsFollower(acc("L")))
    );
    let leads = setup_of("S2", "F1", vec![follower("F9")]);
    assert_eq!(
        validate(&setup("L", 1), &[leads]),
        Err(SetupError::LeadIsFollower(acc("F1")))
    );
}

#[test]
fn one_setup_per_lead() {
    let other = setup_of("S2", "L", vec![follower("F9")]);
    assert_eq!(
        validate(&setup("L", 1), &[other]),
        Err(SetupError::LeadInUse(acc("L")))
    );
}

#[test]
fn editing_a_setup_ignores_its_saved_copy() {
    let saved = setup("L", 2);
    assert_eq!(validate(&setup("L", 3), &[saved]), Ok(()));
}

#[test]
fn zero_multiplier_and_zero_lots_are_refused() {
    for size in [
        Size::Multiplier(dec!(0)),
        Size::Multiplier(dec!(-1)),
        Size::FixedLots(0),
    ] {
        let s = with_follower(|f| Follower { size, ..f });
        assert_eq!(validate(&s, &[]), Err(SetupError::BadSize));
    }
    let s = with_follower(|f| Follower {
        size: Size::Multiplier(dec!(0.5)),
        ..f
    });
    assert_eq!(validate(&s, &[]), Ok(()));
}

#[test]
fn gap_must_be_above_0_and_at_most_10() {
    let check = |max_gap_pct| validate(&with_follower(|f| Follower { max_gap_pct, ..f }), &[]);
    assert_eq!(check(dec!(0)), Err(SetupError::BadLimit));
    assert_eq!(check(dec!(-1)), Err(SetupError::BadLimit));
    assert_eq!(check(dec!(10.01)), Err(SetupError::BadLimit));
    assert_eq!(check(dec!(0.01)), Ok(()));
    assert_eq!(check(dec!(10)), Ok(()));
}

#[test]
fn zero_limits_are_refused() {
    let broken = [
        with_follower(|f| Follower { max_lots: 0, ..f }),
        with_follower(|f| Follower {
            daily_loss: dec!(0),
            ..f
        }),
        with_follower(|f| Follower {
            daily_loss: dec!(-1),
            ..f
        }),
        with_follower(|f| Follower {
            max_delay_secs: 0,
            ..f
        }),
    ];
    for s in broken {
        assert_eq!(validate(&s, &[]), Err(SetupError::BadLimit));
    }
}

#[test]
fn delivery_and_mtf_are_refused() {
    for product in [Product::Delivery, Product::Mtf] {
        let s = with_follower(|f| Follower {
            products: BTreeSet::from([Product::Mis, product]),
            ..f
        });
        assert_eq!(
            validate(&s, &[]),
            Err(SetupError::ProductNotSupported(product))
        );
    }
}

#[test]
fn errors_read_as_plain_sentences() {
    let error: Box<dyn std::error::Error> = Box::new(SetupError::AlreadyFollows(acc("F1")));
    assert_eq!(error.to_string(), "Account F1 already follows a lead.");
}

#[test]
fn buy_counts_up_and_sell_counts_down() {
    assert_eq!((Side::Buy.sign(), Side::Sell.sign()), (1, -1));
}

#[test]
fn only_finished_orders_are_final() {
    use OrderState::*;
    for state in [Filled, Cancelled, Rejected, Expired] {
        assert!(state.is_final(), "{state:?}");
    }
    for state in [Submitted, Open, TriggerPending, PartiallyFilled, Unknown] {
        assert!(!state.is_final(), "{state:?}");
    }
}

#[test]
fn delivery_and_mtf_are_the_unsupported_products() {
    let products = [
        Product::Mis,
        Product::Carryforward,
        Product::Delivery,
        Product::Mtf,
    ];
    assert_eq!(
        products.map(Product::is_supported),
        [true, true, false, false]
    );
}
