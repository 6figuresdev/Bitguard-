![Bitguard](brand/bitguard-lockup.png)

# Bitguard

A safety layer for Bitcoin-backed loans on Stellar: a dual-oracle price guard (Reflector + Pyth) with a circuit breaker, so lending fails safe when price feeds disagree or go stale. Contract: `OracleGuard` (Soroban).

It protects against oracle failure, staleness and divergence. It does not assume BTC will be
attacked the way thin-liquidity collateral was in the YieldBlox/USTRY incident; it makes a
lending protocol fail safe when its price inputs stop agreeing or stop updating.

## What it does

- Reads **Reflector** (cross-contract) and a **pushed price** (Pyth Pro, verified on-chain) and
  normalizes both to 14 decimals.
- Computes a spread between the two and a status:
  - `Normal`: feeds fresh and within `warn_bps`. Price = mean.
  - `Degraded`: spread >= `warn_bps`, or one feed stale. Price = the lower feed.
  - `Tripped`: spread >= `trip_bps`, or too few fresh feeds. New borrows and collateral withdrawals blocked.
- Escalates immediately; recovers only after both feeds stay within `recover_bps` for `cooldown_secs`
  (hysteresis, so it does not flap).
- `can_repay()` is always `true`: the guard never blocks repayment or deleveraging.
- A failing Reflector call counts as a missing feed, never as a revert.
- Pushed prices must have strictly increasing timestamps (replay of older signed prices is rejected).

## Interface

| Function | Who | Purpose |
|---|---|---|
| `refresh()` | anyone | Recompute status with hysteresis, emit `StatusChanged` |
| `get_price()` | view | Guarded price, spread, status, fresh feed count |
| `status()`, `can_borrow()`, `can_repay()` | view | Consumer gates |
| `submit_pyth_update(bytes)` | anyone | Relay a signed Pyth Pro update (verified via the Pyth verifier) |
| `admin_push_price(price, exponent, ts)` | admin | Testnet/demo only, off unless `allow_admin_push` |
| `set_config`, `set_sources`, `admin_reset` | admin | Configuration |

`get_price()` never reports a better status than the stored one and escalates live, so consumers
see a trip even before anyone calls `refresh()`.

## Build and test

```bash
cargo test                      # 16 unit tests, mock Reflector
stellar contract build          # needs the wasm32v1-none target (Rust >= 1.84)
```

## Status and known gaps

- Unit tests cover: agreement, warn/trip bands, live escalation, stale feeds, single-feed policy,
  last-good fallback, hysteresis and flapping, replay rejection, invalid pushes, disabled admin push,
  config validation, exponent normalization.
- **Not yet tested:** `submit_pyth_update` against a real or mock Pyth verifier contract.
- **Not yet verified against live contracts:** Reflector's `lastprice` return shape, timestamp unit
  (seconds assumed) and decimals; Pyth Pro testnet access. Check these before deploying.
- WASM build was not run in the authoring environment.
- Default thresholds (1% warn, 3% trip, 0.5% recover, 300s staleness, 600s cooldown) are placeholders.
- Disable `allow_admin_push` for any non-demo deployment.

## Dependencies

- `soroban-sdk` 26
- `pyth-lazer-stellar-sdk` 0.4 (Pyth Pro on Stellar)
