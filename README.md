

# Bitguard
![Bitguard](brand/bitguard-lockup.png)

[![CI](https://github.com/6figuresdev/Bitguard-/actions/workflows/ci.yml/badge.svg)](https://github.com/6figuresdev/Bitguard-/actions)

# Bitguard

A safety layer for Bitcoin-backed loans on Stellar: a dual-oracle price guard (Reflector + Pyth) with a circuit breaker, so lending fails safe when price feeds disagree or go stale. Contract: `OracleGuard` (Soroban).

Built for **Stellar Hacks: Full Orbit**. MIT licensed.

- **Site:** https://bitguard-omega.vercel.app/
- **Live dashboard (simulator + testnet):** https://bitguard-omega.vercel.app/app/
- **Testnet contract:** [`CDOSKTE3KVGB2XV43LLYFCYNOKMSQWPWITRNO7RYBFO6YY5S2SYDSWIZ`](https://stellar.expert/explorer/testnet/contract/CDOSKTE3KVGB2XV43LLYFCYNOKMSQWPWITRNO7RYBFO6YY5S2SYDSWIZ)

## What it does

Bitguard sits between a lending protocol and its price sources. It reads two feeds, normalizes both to 14 decimals, and returns one guarded price with a status:

| Status | When | Effect |
|---|---|---|
| `Normal` | Feeds fresh and within `warn_bps` | Price = mean. Borrowing open. |
| `Degraded` | Spread >= `warn_bps`, or one feed stale | Price = the lower feed. Borrowing paused. |
| `Tripped` | Spread >= `trip_bps`, or no fresh feed | Last good price if none fresh. Borrowing paused. |

- Escalation is immediate. Recovery needs both feeds within `recover_bps` for `cooldown_secs`, so it does not flap.
- `can_repay()` is always `true`. The guard never blocks repayment or deleveraging.
- A failing Reflector call counts as a missing feed, never as a revert.
- Pushed prices need strictly increasing timestamps, so older signed prices cannot be replayed.

It protects against oracle failure, staleness and divergence. It does not claim BTC will be attacked the way thin-liquidity collateral was in past incidents.

## Verified on Stellar testnet

| What | Evidence |
|---|---|
| Contract deployed | [deploy tx](https://stellar.expert/explorer/testnet/tx/0791ce5a745f27a5271d2c338545e7673cb5e592f29e311dd4f0a87dd7bbd2c6) |
| Reads live Reflector BTC price, Normal to Degraded (one feed fresh) | [refresh tx](https://stellar.expert/explorer/testnet/tx/be7a14a39688bc97888c85c8efcac2c40de9e21be63017543d523fcf57fee056) |
| Two feeds diverge, Degraded to Tripped, event emitted | [refresh tx](https://stellar.expert/explorer/testnet/tx/cb7bf3ed24606abebd7d1c65b91a94239dbe086fe27f849176fbe06250329ba0) |

The dashboard's **Live testnet** tab reads `get_price` and `config` from this contract through a read-only simulation.

## Try it

```bash
./demo.sh 0   # push Reflector's price: feeds agree
./demo.sh 2   # 2% apart: Degraded
./demo.sh 5   # 5% apart: Tripped
```

`demo.sh` reads the live Reflector BTC price, pushes a second price offset by the given percent, calls `refresh`, then prints `get_price`. It needs the Stellar CLI and a funded testnet key named `alice` that is the contract admin.

## Interface

| Function | Who | Purpose |
|---|---|---|
| `refresh()` | anyone | Recompute status with hysteresis, emit `StatusChanged` |
| `get_price()` | view | Guarded price, spread, status, fresh feed count |
| `status()`, `can_borrow()`, `can_repay()` | view | Consumer gates |
| `submit_pyth_update(bytes)` | anyone | Relay a signed Pyth Pro update, verified through the Pyth verifier |
| `admin_push_price(price, exponent, ts)` | admin | Demo input, disabled unless `allow_admin_push` |
| `set_config`, `set_sources`, `admin_reset` | admin | Configuration |

`get_price()` never reports a better status than the stored one, so a consumer sees a trip even before anyone calls `refresh()`.

## Build, test, deploy

```bash
cargo test                                   # 16 unit tests, mock Reflector
stellar contract build                       # wasm32v1-none, ~20 KB
```

The testnet instance was deployed with:

```bash
stellar contract deploy --wasm target/wasm32v1-none/release/bitguard.wasm \
  --source alice --network testnet --alias bitguard -- \
  --admin "$(stellar keys address alice)" \
  --cfg '{"warn_bps":100,"trip_bps":300,"recover_bps":50,"max_staleness_secs":3600,"cooldown_secs":600,"min_fresh_feeds":1,"allow_admin_push":true}' \
  --sources '{"reflector":"CCYOZJCOPG34LLQQ7N24YXBM7LL62R7ONMZ3G6WZAAYPB5OYKOMJRN63","reflector_asset":"BTC","pyth_verifier":"CAYFT5JE3UQTKT4Q6ZOZK4FXVYVT6RE3MFC7STA4UB6WAEGBT65MRU52","pyth_feed_id":1}'
```

The constructor takes `admin`, `cfg` and `sources`. `max_staleness_secs` is set high (3600) for testnet so a slow feed does not trip the guard; tighten it for production.

## Honest status

- **Second feed on testnet is a demo input.** Reflector is live. The second price is pushed with `admin_push_price`, which exists only for demos and must be disabled in any real deployment.
- **Pyth path is implemented but not tested.** `submit_pyth_update` compiles against `pyth-lazer-stellar-sdk` 0.4 but has not been run against a real or mock verifier, and no Pyth Pro access was available.
- **Testnet prices are testnet data.** The Reflector testnet BTC feed can differ from the market price.
- **Not built yet:** the borrower-side deleverage keeper, a Writz integration, and a RedStone feed. Stellar documents a RedStone BTC/USD testnet feed that could replace the pushed price; its contract interface has not been checked against this contract yet.
- **Placeholder thresholds** (1% warn, 3% trip, 0.5% recover) and no security audit.

## Related work

[`safe-oracle`](https://github.com/Sahveli01/soroban-oracle-safety) is a Soroban crate that wraps Reflector calls with guardrails for thin liquidity and thin sampling, plus a per-asset circuit breaker. It guards a single provider. Bitguard compares two providers and keeps a status with recovery rules. The two are complementary.

## Roadmap

1. Second live provider (RedStone or Pyth Pro) in place of the pushed price.
2. Borrower-side deleverage keeper that repays before liquidation.
3. Proposal to Writz to price BTC collateral through Bitguard.
4. Extend the guard to other Bitcoin-backed lending markets on Stellar.

## License

MIT
