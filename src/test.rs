extern crate std;

use super::*;
use soroban_sdk::{
    contract, contractimpl, symbol_short, testutils::{Address as _, Ledger}, Address, Env,
};

// Mock Reflector: price/timestamp set by the test, 14 decimals.
#[contract]
pub struct MockReflector;

#[contractimpl]
impl MockReflector {
    pub fn set(env: Env, price: i128, timestamp: u64) {
        env.storage().instance().set(&symbol_short!("p"), &(price, timestamp));
    }
    pub fn lastprice(env: Env, _asset: Asset) -> Option<PriceData> {
        let v: Option<(i128, u64)> = env.storage().instance().get(&symbol_short!("p"));
        v.map(|(price, timestamp)| PriceData { price, timestamp })
    }
    pub fn decimals(_env: Env) -> u32 {
        14
    }
}

const T0: u64 = 1_000_000;
const BTC: i128 = 80_000 * 100_000_000_000_000; // 80,000 at 14 decimals

fn cfg(allow_push: bool) -> GuardConfig {
    GuardConfig {
        warn_bps: 100,
        trip_bps: 300,
        recover_bps: 50,
        max_staleness_secs: 300,
        cooldown_secs: 600,
        min_fresh_feeds: 1,
        allow_admin_push: allow_push,
    }
}

struct Ctx<'a> {
    env: Env,
    guard: OracleGuardClient<'a>,
    reflector: MockReflectorClient<'a>,
}

fn setup<'a>(allow_push: bool) -> Ctx<'a> {
    let env = Env::default();
    env.mock_all_auths();
    env.ledger().set_timestamp(T0);
    let reflector_id = env.register(MockReflector, ());
    let sources = Sources {
        reflector: reflector_id.clone(),
        reflector_asset: symbol_short!("BTC"),
        pyth_verifier: Address::generate(&env),
        pyth_feed_id: 1,
    };
    let admin = Address::generate(&env);
    let guard_id = env.register(OracleGuard, (admin, cfg(allow_push), sources));
    let guard = OracleGuardClient::new(&env, &guard_id);
    let reflector = MockReflectorClient::new(&env, &reflector_id);
    Ctx { env, guard, reflector }
}

// BTC price in Pyth units (exponent -8): price_usd * 1e8
fn pyth_raw(usd_x100: i64) -> i64 {
    usd_x100 * 1_000_000 // usd*100 -> usd*1e8
}

/// Advance time by `dt`, then publish fresh prices on both feeds.
fn tick(c: &Ctx, dt: u64, reflector_price: i128, pyth_usd_x100: i64) {
    let now = c.env.ledger().timestamp() + dt;
    c.env.ledger().set_timestamp(now);
    c.reflector.set(&reflector_price, &now);
    c.guard.admin_push_price(&pyth_raw(pyth_usd_x100), &-8, &now);
}

#[test]
fn normal_when_feeds_agree() {
    let c = setup(true);
    tick(&c, 1, BTC, 8_000_000);
    assert_eq!(c.guard.refresh(), Status::Normal);
    let p = c.guard.get_price();
    assert_eq!(p.status, Status::Normal);
    assert_eq!(p.price, BTC);
    assert_eq!(p.fresh_feeds, 2);
    assert!(c.guard.can_borrow());
}

#[test]
fn warn_band_degrades_and_uses_lower_price() {
    let c = setup(true);
    tick(&c, 1, BTC, 8_120_000); // pyth 1.5% higher
    assert_eq!(c.guard.refresh(), Status::Degraded);
    let p = c.guard.get_price();
    assert_eq!(p.price, BTC); // conservative: the lower feed
    assert_eq!(p.spread_bps, 150);
    assert!(!c.guard.can_borrow());
}

#[test]
fn large_divergence_trips_but_repay_stays_open() {
    let c = setup(true);
    tick(&c, 1, BTC, 7_600_000); // pyth 5% lower
    assert_eq!(c.guard.refresh(), Status::Tripped);
    assert!(!c.guard.can_borrow());
    assert!(c.guard.can_repay());
}

#[test]
fn view_escalates_before_refresh_is_called() {
    let c = setup(true);
    tick(&c, 1, BTC, 8_000_000);
    assert_eq!(c.guard.refresh(), Status::Normal);
    tick(&c, 1, BTC, 7_600_000); // diverge, no refresh
    assert_eq!(c.guard.get_price().status, Status::Tripped);
    assert!(!c.guard.can_borrow());
}

#[test]
fn one_stale_feed_degrades() {
    let c = setup(true);
    tick(&c, 1, BTC, 8_000_000);
    // advance 400s (> 300s staleness); only the pushed feed gets refreshed
    let now = c.env.ledger().timestamp() + 400;
    c.env.ledger().set_timestamp(now);
    c.guard.admin_push_price(&pyth_raw(8_000_000), &-8, &now);
    assert_eq!(c.guard.refresh(), Status::Degraded);
    assert_eq!(c.guard.get_price().fresh_feeds, 1);
}

#[test]
fn single_feed_trips_when_two_required() {
    let c = setup(true);
    let mut k = cfg(true);
    k.min_fresh_feeds = 2;
    c.guard.set_config(&k);
    let now = c.env.ledger().timestamp() + 1;
    c.env.ledger().set_timestamp(now);
    c.guard.admin_push_price(&pyth_raw(8_000_000), &-8, &now); // reflector never set
    assert_eq!(c.guard.refresh(), Status::Tripped);
}

#[test]
fn both_stale_trips_and_returns_last_good_price() {
    let c = setup(true);
    tick(&c, 1, BTC, 8_000_000);
    assert_eq!(c.guard.refresh(), Status::Normal);
    c.env.ledger().set_timestamp(c.env.ledger().timestamp() + 1_000);
    assert_eq!(c.guard.refresh(), Status::Tripped);
    let p = c.guard.get_price();
    assert_eq!(p.price, BTC);
    assert_eq!(p.fresh_feeds, 0);
    assert!(!c.guard.can_borrow());
}

#[test]
fn no_feeds_ever_returns_error() {
    let c = setup(true);
    assert_eq!(c.guard.try_get_price(), Err(Ok(GuardError::NoFreshFeeds)));
    assert_eq!(c.guard.status(), Status::Tripped);
}

#[test]
fn missing_reflector_counts_as_missing_not_revert() {
    let c = setup(true);
    let now = c.env.ledger().timestamp() + 1;
    c.env.ledger().set_timestamp(now);
    c.guard.admin_push_price(&pyth_raw(8_000_000), &-8, &now);
    // reflector mock has no price stored -> lastprice returns None
    assert_eq!(c.guard.refresh(), Status::Degraded);
}

#[test]
fn hysteresis_requires_cooldown_before_recovery() {
    let c = setup(true);
    tick(&c, 1, BTC, 7_600_000);
    assert_eq!(c.guard.refresh(), Status::Tripped);
    // feeds agree again: still Tripped, cooldown (600s) starts
    tick(&c, 10, BTC, 8_000_000);
    assert_eq!(c.guard.refresh(), Status::Tripped);
    tick(&c, 300, BTC, 8_000_000); // 300s into cooldown
    assert_eq!(c.guard.refresh(), Status::Tripped);
    tick(&c, 300, BTC, 8_000_000); // 600s into cooldown
    assert_eq!(c.guard.refresh(), Status::Normal);
    assert!(c.guard.can_borrow());
}

#[test]
fn flapping_resets_the_cooldown() {
    let c = setup(true);
    tick(&c, 1, BTC, 7_600_000);
    assert_eq!(c.guard.refresh(), Status::Tripped);
    tick(&c, 10, BTC, 8_000_000);
    c.guard.refresh(); // cooldown starts at t1
    tick(&c, 350, BTC, 8_200_000); // 2.5% spread: not clean, cooldown resets
    assert_eq!(c.guard.refresh(), Status::Tripped);
    tick(&c, 10, BTC, 8_000_000);
    c.guard.refresh(); // cooldown restarts at t2 (360s after t1)
    tick(&c, 300, BTC, 8_000_000); // 660s after t1 but only 300s after t2
    assert_eq!(c.guard.refresh(), Status::Tripped);
    tick(&c, 300, BTC, 8_000_000); // 600s after t2
    assert_eq!(c.guard.refresh(), Status::Normal);
}

#[test]
fn replayed_older_price_is_rejected() {
    let c = setup(true);
    let now = c.env.ledger().timestamp() + 100;
    c.env.ledger().set_timestamp(now);
    c.guard.admin_push_price(&pyth_raw(8_000_000), &-8, &now);
    assert_eq!(
        c.guard.try_admin_push_price(&pyth_raw(7_000_000), &-8, &(now - 10)),
        Err(Ok(GuardError::StaleUpdate))
    );
    assert_eq!(
        c.guard.try_admin_push_price(&pyth_raw(7_000_000), &-8, &now),
        Err(Ok(GuardError::StaleUpdate))
    );
}

#[test]
fn stale_or_invalid_pushes_are_rejected() {
    let c = setup(true);
    let now = c.env.ledger().timestamp();
    assert_eq!(
        c.guard.try_admin_push_price(&pyth_raw(8_000_000), &-8, &(now - 1_000)),
        Err(Ok(GuardError::StaleUpdate))
    );
    assert_eq!(
        c.guard.try_admin_push_price(&0, &-8, &now),
        Err(Ok(GuardError::BadPythUpdate))
    );
    assert_eq!(
        c.guard.try_admin_push_price(&-5, &-8, &now),
        Err(Ok(GuardError::BadPythUpdate))
    );
}

#[test]
fn admin_push_can_be_disabled() {
    let c = setup(false);
    let now = c.env.ledger().timestamp();
    assert_eq!(
        c.guard.try_admin_push_price(&pyth_raw(8_000_000), &-8, &now),
        Err(Ok(GuardError::AdminPushDisabled))
    );
}

#[test]
fn exponent_normalization() {
    assert_eq!(scale_to_14(8_000_000_000_000, -8), Some(80_000 * 100_000_000_000_000));
    assert_eq!(scale_to_14(8_000_000_000_000, -14), Some(8_000_000_000_000));
    assert_eq!(scale_to_14(8_000_000_000_000, -16), Some(80_000_000_000));
}

#[test]
#[should_panic]
fn invalid_config_is_rejected() {
    let env = Env::default();
    let mut bad = cfg(true);
    bad.warn_bps = 300; // warn >= trip
    let src = Sources {
        reflector: Address::generate(&env),
        reflector_asset: symbol_short!("BTC"),
        pyth_verifier: Address::generate(&env),
        pyth_feed_id: 1,
    };
    env.register(OracleGuard, (Address::generate(&env), bad, src));
}
