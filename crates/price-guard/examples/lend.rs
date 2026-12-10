//! A loan against a token priced by one keeper: the keeper's price is checked against an
//! independent reference (a pool's price), refused if it jumped, and the amount lent against it
//! per minute is capped by what moving the pool costs. `cargo run --example lend`.

use price_guard::{check_ref, safe_cap, JumpLatch, Ref, Rolling};

fn main() {
    let mut latch = JumpLatch::default();
    let mut budget = Rolling::default();
    // Moving the pool's price 2% costs about $20K (from its depth); keep a factor of 2.
    let cap = safe_cap(20_000_000_000, 200, 2).unwrap(); // $500K, USD with 6 decimals
    let lend = |latch: &mut JumpLatch, budget: &mut Rolling, keeper_px: u64, pool_px: u64, usd: u64, now: u64| {
        let pool = Ref { price: pool_px, updated_at: now, max_age: 60 };
        check_ref(keeper_px, &pool, 300, now).map_err(|e| format!("{e:?}"))?;
        latch.observe(keeper_px, 1_000, now).map_err(|e| format!("{e:?}"))?;
        budget.spend(usd, cap, 60, now).map_err(|e| format!("{e:?}"))
    };
    let steps = [
        ("lend $300K at $1.00", 1_000_000, 1_000_000, 300_000_000_000, 0),
        ("lend $300K more, same minute", 1_000_000, 1_000_000, 300_000_000_000, 10),
        ("keeper says $1.20, pool $1.00", 1_200_000, 1_000_000, 1_000_000_000, 70),
        ("keeper and pool both $1.20 (a jump)", 1_200_000, 1_200_000, 1_000_000_000, 80),
        ("back to $1.01", 1_010_000, 1_010_000, 100_000_000_000, 90),
    ];
    for (what, k, p, usd, t) in steps {
        println!("{what}: {:?}", lend(&mut latch, &mut budget, k, p, usd, t));
    }
}
