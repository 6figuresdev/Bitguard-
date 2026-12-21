//! OracleGuard: dual-oracle BTC/USD price guard with a circuit breaker for Soroban.
//!
//! Sources: Reflector (read via cross-contract call) and a pushed price
//! (Pyth Pro via a verified signed update, or an admin push for testnet demos).
//! Prices are normalized to 14 decimals before comparison.
#![no_std]

use pyth_lazer_stellar_sdk::PythLazerClient;
use soroban_sdk::{
    contract, contractclient, contracterror, contractevent, contractimpl, contracttype, Address,
    Bytes, Env, Symbol,
};

pub const PRICE_DECIMALS: u32 = 14;
const BPS: i128 = 10_000;
const TTL_THRESHOLD: u32 = 100_000;
const TTL_EXTEND: u32 = 500_000;
const FUTURE_TOLERANCE_SECS: u64 = 60;

// ---------- Reflector (SEP-40 style) interface ----------
#[contracttype]
#[derive(Clone)]
pub enum Asset {
    Stellar(Address),
    Other(Symbol),
}

#[contracttype]
#[derive(Clone)]
pub struct PriceData {
    pub price: i128,
    pub timestamp: u64,
}

#[contractclient(name = "ReflectorClient")]
pub trait Reflector {
    fn lastprice(env: Env, asset: Asset) -> Option<PriceData>;
    fn decimals(env: Env) -> u32;
}

// ---------- Guard types ----------
#[contracttype]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Normal,
    Degraded,
    Tripped,
}

impl Status {
    fn severity(&self) -> u32 {
        match self {
            Status::Normal => 0,
            Status::Degraded => 1,
            Status::Tripped => 2,
        }
    }
}

#[contracttype]
#[derive(Clone)]
pub struct GuardConfig {
    pub warn_bps: u32,
    pub trip_bps: u32,
    pub recover_bps: u32,
    pub max_staleness_secs: u64,
    pub cooldown_secs: u64,
    /// 1 = a single fresh feed only degrades; 2 = a single fresh feed trips.
    pub min_fresh_feeds: u32,
    /// Testnet/demo only. Must be false on mainnet.
    pub allow_admin_push: bool,
}

#[contracttype]
#[derive(Clone)]
pub struct Sources {
    pub reflector: Address,
    pub reflector_asset: Symbol,
    pub pyth_verifier: Address,
    pub pyth_feed_id: u32,
}

#[contracttype]
#[derive(Clone)]
pub struct Observation {
    pub price: i128, // PRICE_DECIMALS
    pub timestamp: u64, // seconds
}

#[contracttype]
#[derive(Clone)]
pub struct GuardState {
    pub status: Status,
    pub recover_since: u64,
    pub last_spread_bps: u32,
    pub last_good_price: i128,
    pub last_good_ts: u64,
}

#[contracttype]
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GuardedPrice {
    pub price: i128,
    pub spread_bps: u32,
    pub status: Status,
    pub fresh_feeds: u32,
}

#[contracttype]
enum DataKey {
    Admin,
    Config,
    Sources,
    Pushed,
    State,
}

#[contracterror]
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum GuardError {
    NotInitialized = 1,
    InvalidConfig = 2,
    NoFreshFeeds = 3,
    BadPythUpdate = 4,
    StaleUpdate = 5,
    AdminPushDisabled = 6,
}

#[contractevent]
pub struct StatusChanged {
    pub from: Status,
    pub to: Status,
    pub spread_bps: u32,
}

// ---------- helpers ----------
fn pow10(n: u32) -> Option<i128> {
    10i128.checked_pow(n)
}

/// value * 10^(PRICE_DECIMALS + exp10)
fn scale_to_14(value: i128, exp10: i32) -> Option<i128> {
    let shift = PRICE_DECIMALS as i32 + exp10;
    if shift >= 0 {
        value.checked_mul(pow10(shift as u32)?)
    } else {
        Some(value / pow10((-shift) as u32)?)
    }
}

fn is_fresh(now: u64, ts: u64, max_staleness: u64) -> bool {
    ts <= now.saturating_add(FUTURE_TOLERANCE_SECS) && now.saturating_sub(ts) <= max_staleness
}

fn validate(cfg: &GuardConfig) -> Result<(), GuardError> {
    if cfg.warn_bps == 0
        || cfg.warn_bps >= cfg.trip_bps
        || cfg.recover_bps > cfg.warn_bps
        || cfg.max_staleness_secs == 0
        || cfg.min_fresh_feeds == 0
        || cfg.min_fresh_feeds > 2
    {
        return Err(GuardError::InvalidConfig);
    }
    Ok(())
}

fn load_cfg(env: &Env) -> Result<GuardConfig, GuardError> {
    env.storage().instance().get(&DataKey::Config).ok_or(GuardError::NotInitialized)
}
fn load_sources(env: &Env) -> Result<Sources, GuardError> {
    env.storage().instance().get(&DataKey::Sources).ok_or(GuardError::NotInitialized)
}
fn load_state(env: &Env) -> Result<GuardState, GuardError> {
    env.storage().instance().get(&DataKey::State).ok_or(GuardError::NotInitialized)
}
fn require_admin(env: &Env) -> Result<(), GuardError> {
    let admin: Address =
        env.storage().instance().get(&DataKey::Admin).ok_or(GuardError::NotInitialized)?;
    admin.require_auth();
    Ok(())
}
fn bump(env: &Env) {
    env.storage().instance().extend_ttl(TTL_THRESHOLD, TTL_EXTEND);
}

/// A failing or empty Reflector call counts as a missing feed, never as a revert.
fn read_reflector(env: &Env, s: &Sources) -> Option<Observation> {
    let c = ReflectorClient::new(env, &s.reflector);
    let pd = c.try_lastprice(&Asset::Other(s.reflector_asset.clone())).ok()?.ok()??;
    let decimals = c.try_decimals().ok()?.ok()?;
    if pd.price <= 0 {
        return None;
    }
    let price = scale_to_14(pd.price, -(decimals as i32))?;
    if price <= 0 {
        return None;
    }
    Some(Observation { price, timestamp: pd.timestamp })
}

struct Eval {
    target: Status,
    low: i128,
    mean: i128,
    spread_bps: u32,
    fresh: u32,
}

fn evaluate(env: &Env, cfg: &GuardConfig, src: &Sources) -> Eval {
    let now = env.ledger().timestamp();
    let a = read_reflector(env, src).filter(|o| is_fresh(now, o.timestamp, cfg.max_staleness_secs));
    let b = env
        .storage()
        .instance()
        .get::<_, Observation>(&DataKey::Pushed)
        .filter(|o| is_fresh(now, o.timestamp, cfg.max_staleness_secs));
    match (a, b) {
        (Some(a), Some(b)) => {
            let (lo, hi) = if a.price <= b.price { (a.price, b.price) } else { (b.price, a.price) };
            let spread = (hi - lo).saturating_mul(BPS) / lo;
            let spread_bps = if spread > u32::MAX as i128 { u32::MAX } else { spread as u32 };
            let target = if spread_bps >= cfg.trip_bps {
                Status::Tripped
            } else if spread_bps >= cfg.warn_bps {
                Status::Degraded
            } else {
                Status::Normal
            };
            Eval { target, low: lo, mean: (a.price + b.price) / 2, spread_bps, fresh: 2 }
        }
        (Some(x), None) | (None, Some(x)) => {
            let target =
                if cfg.min_fresh_feeds <= 1 { Status::Degraded } else { Status::Tripped };
            Eval { target, low: x.price, mean: x.price, spread_bps: 0, fresh: 1 }
        }
        (None, None) => Eval { target: Status::Tripped, low: 0, mean: 0, spread_bps: 0, fresh: 0 },
    }
}

fn store_pushed(
    env: &Env,
    cfg: &GuardConfig,
    price_raw: i64,
    exponent: i32,
    ts_secs: u64,
) -> Result<(), GuardError> {
    if price_raw <= 0 {
        return Err(GuardError::BadPythUpdate);
    }
    let price = scale_to_14(price_raw as i128, exponent).ok_or(GuardError::BadPythUpdate)?;
    if price <= 0 {
        return Err(GuardError::BadPythUpdate);
    }
    if !is_fresh(env.ledger().timestamp(), ts_secs, cfg.max_staleness_secs) {
        return Err(GuardError::StaleUpdate);
    }
    // Reject replays of older signed prices: timestamps must strictly increase.
    if let Some(prev) = env.storage().instance().get::<_, Observation>(&DataKey::Pushed) {
        if ts_secs <= prev.timestamp {
            return Err(GuardError::StaleUpdate);
        }
    }
    env.storage().instance().set(&DataKey::Pushed, &Observation { price, timestamp: ts_secs });
    bump(env);
    Ok(())
}

#[contract]
pub struct OracleGuard;

#[contractimpl]
impl OracleGuard {
    pub fn __constructor(env: Env, admin: Address, cfg: GuardConfig, sources: Sources) {
        if validate(&cfg).is_err() {
            panic!("invalid config");
        }
        let s = env.storage().instance();
        s.set(&DataKey::Admin, &admin);
        s.set(&DataKey::Config, &cfg);
        s.set(&DataKey::Sources, &sources);
        s.set(
            &DataKey::State,
            &GuardState {
                status: Status::Normal,
                recover_since: 0,
                last_spread_bps: 0,
                last_good_price: 0,
                last_good_ts: 0,
            },
        );
        bump(&env);
    }

    // ---- admin ----
    pub fn set_config(env: Env, cfg: GuardConfig) -> Result<(), GuardError> {
        require_admin(&env)?;
        validate(&cfg)?;
        env.storage().instance().set(&DataKey::Config, &cfg);
        Ok(())
    }

    pub fn set_sources(env: Env, sources: Sources) -> Result<(), GuardError> {
        require_admin(&env)?;
        env.storage().instance().set(&DataKey::Sources, &sources);
        Ok(())
    }

    pub fn admin_reset(env: Env) -> Result<(), GuardError> {
        require_admin(&env)?;
        let mut st = load_state(&env)?;
        st.status = Status::Normal;
        st.recover_since = 0;
        env.storage().instance().set(&DataKey::State, &st);
        Ok(())
    }

    /// Testnet/demo only; disabled unless config.allow_admin_push.
    pub fn admin_push_price(
        env: Env,
        price: i64,
        exponent: i32,
        timestamp: u64,
    ) -> Result<(), GuardError> {
        require_admin(&env)?;
        let cfg = load_cfg(&env)?;
        if !cfg.allow_admin_push {
            return Err(GuardError::AdminPushDisabled);
        }
        store_pushed(&env, &cfg, price, exponent, timestamp)
    }

    // ---- feed input ----
    /// Permissionless: anyone may relay a signed Pyth Pro update. It is verified
    /// through the Pyth verifier contract before it is stored.
    pub fn submit_pyth_update(env: Env, update: Bytes) -> Result<(), GuardError> {
        let cfg = load_cfg(&env)?;
        let src = load_sources(&env)?;
        let payload = PythLazerClient::new(&env, &src.pyth_verifier)
            .verify_update(&update)
            .map_err(|_| GuardError::BadPythUpdate)?;
        let feed = payload
            .feeds
            .iter()
            .find(|f| f.feed_id == src.pyth_feed_id)
            .ok_or(GuardError::BadPythUpdate)?;
        let price = feed.price.ok_or(GuardError::BadPythUpdate)?;
        let exponent = feed.exponent.ok_or(GuardError::BadPythUpdate)?;
        let ts_us = feed.feed_update_timestamp.unwrap_or(payload.timestamp);
        store_pushed(&env, &cfg, price, exponent as i32, ts_us / 1_000_000)
    }

    /// Permissionless poke: recompute status with hysteresis and emit on change.
    pub fn refresh(env: Env) -> Result<Status, GuardError> {
        let cfg = load_cfg(&env)?;
        let src = load_sources(&env)?;
        let mut st = load_state(&env)?;
        let e = evaluate(&env, &cfg, &src);
        let now = env.ledger().timestamp();
        let prev = st.status;

        if e.fresh > 0 {
            st.last_good_price = e.mean;
            st.last_good_ts = now;
        }
        st.last_spread_bps = e.spread_bps;

        if e.target.severity() > st.status.severity() {
            st.status = e.target; // escalate immediately
            st.recover_since = 0;
        } else if st.status != Status::Normal {
            // De-escalate only after both feeds agree tightly for the cooldown.
            let clean = e.fresh == 2 && e.spread_bps <= cfg.recover_bps;
            if clean {
                if st.recover_since == 0 {
                    st.recover_since = now;
                }
                if now.saturating_sub(st.recover_since) >= cfg.cooldown_secs {
                    st.status = Status::Normal;
                    st.recover_since = 0;
                }
            } else {
                st.recover_since = 0;
            }
        } else {
            st.recover_since = 0;
        }

        if st.status != prev {
            StatusChanged { from: prev, to: st.status, spread_bps: e.spread_bps }.publish(&env);
        }
        env.storage().instance().set(&DataKey::State, &st);
        bump(&env);
        Ok(st.status)
    }

    // ---- views for consumers ----
    /// Never reports a better status than the stored one; escalates live.
    pub fn get_price(env: Env) -> Result<GuardedPrice, GuardError> {
        let cfg = load_cfg(&env)?;
        let src = load_sources(&env)?;
        let st = load_state(&env)?;
        let e = evaluate(&env, &cfg, &src);
        let status = if e.target.severity() > st.status.severity() { e.target } else { st.status };
        let price = if e.fresh == 0 {
            if st.last_good_price > 0 {
                st.last_good_price
            } else {
                return Err(GuardError::NoFreshFeeds);
            }
        } else if status == Status::Normal {
            e.mean
        } else {
            e.low
        };
        Ok(GuardedPrice { price, spread_bps: e.spread_bps, status, fresh_feeds: e.fresh })
    }

    pub fn status(env: Env) -> Status {
        Self::get_price(env.clone()).map(|p| p.status).unwrap_or(Status::Tripped)
    }

    /// Gate for new borrows and collateral withdrawals.
    pub fn can_borrow(env: Env) -> bool {
        Self::status(env) == Status::Normal
    }

    /// Repayment and deleveraging are never blocked by the guard.
    pub fn can_repay(_env: Env) -> bool {
        true
    }

    pub fn config(env: Env) -> Result<GuardConfig, GuardError> {
        load_cfg(&env)
    }
}

#[cfg(test)]
mod test;
