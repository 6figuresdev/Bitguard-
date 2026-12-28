![Bitguard](brand/bitguard-lockup.png)

# Bitguard
A safety layer for Bitcoin-backed loans on Stellar: a dual-oracle price guard (Reflector + Pyth) with a circuit breaker, so lending fails safe when price feeds disagree or go stale. Contract: OracleGuard (Soroban).

Built for Stellar Hacks: Full Orbit. MIT licensed.

Site: https://bitguard-omega.vercel.app/
Live dashboard (simulator + testnet): https://bitguard-omega.vercel.app/app/
Testnet contract: CDOSKTE3KVGB2XV43LLYFCYNOKMSQWPWITRNO7RYBFO6YY5S2SYDSWIZ
What it does

Bitguard sits between a lending protocol and its price sources. It reads two feeds, normalizes both to 14 decimals, and returns one guarded price with a status:

Status	When	Effect
Normal	Feeds fresh and within warn_bps	Price = mean. Borrowing open.
Degraded	Spread >= warn_bps, or one feed stale	Price = the lower feed. Borrowing paused.
Tripped	Spread >= trip_bps, or no fresh feed	Last good price if none fresh. Borrowing paused.
Escalation is immediate. Recovery needs both feeds within recover_bps for cooldown_secs, so it does not flap.
can_repay() is always true. The guard never blocks repayment or deleveraging.
A failing Reflector call counts as a missing feed, never as a revert.
Pushed prices need strictly increasing timestamps, so older signed prices cannot be replayed.

It protects against oracle failure, staleness and divergence. It does not claim BTC will be attacked the way thin-liquidity collateral was in past incidents.

Verified on Stellar testnet
What	Evidence
Contract deployed	deploy tx
Reads live Reflector BTC price, Normal to Degraded (one feed fresh)	refresh tx
Two feeds diverge, Degraded to Tripped, event emitted	refresh tx

The dashboard's Live testnet tab reads get_price and config from this contract through a read-only simulation.

Try it
bash
./demo.sh 0   # push Reflector's price: feeds agree
./demo.sh 2   # 2% apart: Degraded
./demo.sh 5   # 5% apart: Tripped

demo.sh reads the live Reflector BTC price, pushes a second price offset by the given percent, calls refresh, then prints get_price. It needs the Stellar CLI and a funded testnet key named alice that is the contract admin.

Interface
Function	Who	Purpose
refresh()	anyone	Recompute status with hysteresis, emit StatusChanged
get_price()	view	Guarded price, spread, status, fresh feed count
status(), can_borrow(), can_repay()	view	Consumer gates
submit_pyth_update(bytes)	anyone	Relay a signed Pyth Pro update, verified through the Pyth verifier
admin_push_price(price, exponent, ts)	admin	Demo input, disabled unless allow_admin_push
set_config, set_sources, admin_reset	admin	Configuration

get_price() never reports a better status than the stored one, so a consumer sees a trip even before anyone calls refresh().

Build, test, deploy
bash
cargo test                                   # 16 unit tests, mock Reflector
stellar contract build                       # wasm32v1-none, ~20 KB

The deploy command used for the testnet instance is in the repo history and in demo.sh's header; constructor arguments are admin, cfg and sources.

Honest status
Second feed on testnet is a demo input. Reflector is live. The second price is pushed with admin_push_price, which exists only for demos and must be disabled in any real deployment.
Pyth path is implemented but not tested. submit_pyth_update compiles against pyth-lazer-stellar-sdk 0.4 but has not been run against a real or mock verifier, and no Pyth Pro access was available.
Testnet prices are testnet data. The Reflector testnet BTC feed can differ from the market price.
Not built yet: the borrower-side deleverage keeper, a Writz integration, and a RedStone feed. Stellar documents a RedStone BTC/USD testnet feed that could replace the pushed price.
Placeholder thresholds (1% warn, 3% trip, 0.5% recover) and no security audit.
Related work

safe-oracle is a Soroban crate that wraps Reflector oracle calls with guardrails against manipulation. Bitguard is a different shape: a deployed contract that compares two providers and keeps a status with recovery rules.

Roadmap
Second live provider (RedStone SEP-40 feed) in place of the pushed price.
Borrower-side deleverage keeper that repays before liquidation.
Proposal to Writz to price BTC collateral through Bitguard.
License

MIT




