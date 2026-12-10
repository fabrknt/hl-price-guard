# price-guard

hl-price-guard's checks that read no chain, in Rust, for a Solana program or an off-chain keeper:
`no_std`, no dependencies, time passed in.

| I want to… | Use |
|---|---|
| compare two prices in bps, rounded up so a bound of N rejects anything above N | `diff_bps` |
| check a price against an independent one, refusing a stale reference | `check_ref` + `Ref` |
| refuse a price that jumps, and every small step after it | `JumpLatch::observe` (`rearm` after a real move) |
| cap how much settles against one price per window | `Rolling::spend` (`reconfigure` to change it) |
| size that cap from what moving the price costs | `safe_cap` |

Same semantics as `HLPriceGuard` and `ExposureBudget.Rolling` in this repo's `src/`, except:
prices and amounts are `u64` (token base units, or USD with fixed decimals) with `u128` inside
where a product could overflow; time is an argument (`Clock::get()?.unix_timestamp as u64` in a
program); failures are returned as `Rejected` / `BudgetError`, not panicked. `JumpLatch` (16 bytes)
and `Rolling` (144 bytes) have `to_bytes` / `from_bytes` with a fixed little-endian layout, to keep
in an account without a serialization crate.

Not here: anything that reads HyperCore, `PythRef`, `HLTest`, and the fixed `ExposureBudget.Window`.
The 0.27 factor and the depth tables in `docs/safe-limits.md` were measured on Hyperliquid: the
`safe_cap` formula carries over, the numbers do not.

## Install

Pin a tag, as for the Solidity library:

```toml
[dependencies]
price-guard = { git = "https://github.com/fabrknt/hl-price-guard", tag = "v0.5.0" }
```

## Example

`cargo run --example lend` ([`examples/lend.rs`](examples/lend.rs)): a keeper's price checked
against a pool's price, a jump latch, and a per-minute cap sized with `safe_cap`.

```
lend $300K at $1.00: Ok(())
lend $300K more, same minute: Err("Exceeded { used: 300000000000, requested: 300000000000, cap: 500000000000 }")
keeper says $1.20, pool $1.00: Err("Rejected { reason: RefDeviation, observed: 2000, limit: 300 }")
keeper and pool both $1.20 (a jump): Err("Rejected { reason: Jump, observed: 2000, limit: 1000 }")
back to $1.01: Ok(())
```

## Tests

`cargo test`: the Solidity unit tests for `Rolling` and the fuzz properties of
`test/Properties.t.sol` and `test/HLPriceGuard.t.sol`, ported (proptest): `diff_bps` rounds up and
never under-reports; `check_ref` passes only a fresh reference within the bound and reports a
refusal over its limit; the latch moves its anchor only on an accepted read; no window settles more
than the cap, with or without `reconfigure`. Each of nine checks was removed or weakened in turn
(rounding down, no staleness, no deviation, the latch moving on a refusal, no budget check, no
config check, no drain wait, one slice short, forgetting the last spend) and at least one test
failed each time. CI also builds it for `thumbv6m-none-eabi` to keep it `no_std`.
