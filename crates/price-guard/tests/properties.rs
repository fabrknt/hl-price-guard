//! The Solidity tests (test/Properties.t.sol, test/HLPriceGuard.t.sol), ported.

use price_guard::*;
use proptest::prelude::*;

const CAP: u64 = 3_000_000_000_000; // $3M with 6 decimals

fn exceeded(used: u64, requested: u64) -> Result<(), BudgetError> {
    Err(BudgetError::Exceeded { used, requested, cap: CAP })
}

fn mv(px: u64, bps: i64) -> u64 {
    let px = px as u128;
    (if bps >= 0 { px * (10_000 + bps as u128) / 10_000 } else { px * (10_000 - (-bps) as u128) / 10_000 }) as u64
}

// ---- diff_bps ----

proptest! {
    /// A bound of N bps accepts exactly the gaps of at most N bps.
    #[test]
    fn diff_bps_rounds_up(x in 0u64.., y in 1u64..) {
        let v = diff_bps(x, y) as u128;
        let d = x.abs_diff(y) as u128 * 10_000;
        prop_assert!(v * y as u128 >= d); // never under-reports
        if v != 0 { prop_assert!((v - 1) * (y as u128) < d); } // by less than 1 bp
    }
}

#[test]
fn diff_bps_edges() {
    assert_eq!(diff_bps(101, 100), 100);
    assert_eq!(diff_bps(1001, 1000), 10);
    assert_eq!(diff_bps(10_001, 10_000), 1); // rounds up
    assert_eq!(diff_bps(5, 0), u64::MAX);
    assert_eq!(diff_bps(u64::MAX, 1), u64::MAX); // saturates
}

// ---- check_ref ----

proptest! {
    /// Ok means the reference is fresh and the gap within the bound; a refusal is over its limit.
    #[test]
    fn check_ref_is_consistent(px in 1_000_000u64..1_000_000_000_000, gap in -500i64..=500, age in 0u64..=120, lim in 0u16..300, none in any::<bool>()) {
        let now = 2_000_000_000;
        let r = if none { Ref::default() } else { Ref { price: mv(px, gap), updated_at: now - age, max_age: 60 } };
        match check_ref(px, &r, lim, now) {
            Ok(()) => if r.price != 0 {
                prop_assert!(now <= r.updated_at + r.max_age);
                if lim != 0 { prop_assert!(diff_bps(px, r.price) <= lim as u64); }
            },
            Err(e) => {
                prop_assert!(r.price != 0);
                prop_assert!(e.observed > e.limit);
            }
        }
    }
}

#[test]
fn check_ref_cases() {
    let r = Ref { price: 100, updated_at: 1_000, max_age: 60 };
    assert_eq!(check_ref(101, &r, 100, 1_060), Ok(()));
    assert_eq!(check_ref(101, &r, 100, 1_061), Err(Rejected { reason: Reason::RefStale, observed: 61, limit: 60 }));
    assert_eq!(check_ref(102, &r, 100, 1_000), Err(Rejected { reason: Reason::RefDeviation, observed: 200, limit: 100 }));
    assert_eq!(check_ref(500, &r, 0, 1_000), Ok(())); // 0 skips the gap
    assert!(check_ref(500, &r, 0, 2_000).is_err()); // but not the age
    assert_eq!(check_ref(500, &Ref::default(), 1, 0), Ok(())); // no reference
}

// ---- JumpLatch ----

proptest! {
    /// The anchor moves only on an accepted read, and only by at most max_jump_bps.
    #[test]
    fn latch_anchor_only_moves_on_accept(start in 1_000_000u64..1_000_000_000_000, steps in prop::array::uniform24(-2999i64..3000), max in 1u16..2000) {
        let mut l = JumpLatch::default();
        let mut px = start;
        for (t, s) in steps.iter().enumerate() {
            let before = l.anchor;
            px = mv(px, *s).max(1);
            match l.observe(px, max, t as u64) {
                Ok(()) => {
                    prop_assert_eq!(l.anchor, px);
                    if before != 0 { prop_assert!(diff_bps(px, before) <= max as u64); }
                }
                Err(e) => {
                    prop_assert_eq!(e.reason, Reason::Jump);
                    prop_assert_eq!(l.anchor, before);
                }
            }
        }
    }
}

#[test]
fn latch_keeps_refusing_the_walk() {
    // A 10% jump, then small steps from there: all refused until rearm.
    let mut l = JumpLatch::default();
    l.observe(1_000, 500, 0).unwrap();
    assert!(l.observe(1_100, 500, 1).is_err());
    assert!(l.observe(1_110, 500, 2).is_err());
    assert!(l.observe(1_120, 500, 3).is_err());
    assert_eq!(l.anchor, 1_000);
    l.rearm(1_120, 4);
    assert!(l.observe(1_130, 500, 5).is_ok());
    assert_eq!(JumpLatch::from_bytes(&l.to_bytes()), l);
}

// ---- safe_cap ----

#[test]
fn safe_cap_cases() {
    // Moving the price 2% costs $10K: with a factor of 2, at most $250K may settle on it.
    assert_eq!(safe_cap(10_000, 200, 2), Some(250_000));
    assert_eq!(safe_cap(10_000, 0, 2), None);
    assert_eq!(safe_cap(10_000, 200, 0), None);
    assert_eq!(safe_cap(u64::MAX, 1, 1), Some(u64::MAX));
}

// ---- Rolling ----

#[test]
fn rolling_closes_the_fixed_window_gap() {
    let mut r = Rolling::default();
    r.spend(CAP, CAP, 60, 659).unwrap();
    assert_eq!(r.spend(CAP, CAP, 60, 660), exceeded(CAP, CAP));
}

#[test]
fn rolling_at_early_timestamps() {
    let mut r = Rolling::default();
    r.spend(CAP, CAP, 60, 5).unwrap();
    assert_eq!(r.spend(1, CAP, 60, 59), exceeded(CAP, 1));
}

#[test]
fn rolling_exact_boundary() {
    let mut r = Rolling::default();
    r.spend(CAP, CAP, 60, 600).unwrap();
    assert_eq!(r.spend(CAP, CAP, 60, 660), exceeded(CAP, CAP));
    r.spend(CAP, CAP, 60, 670).unwrap();
    assert_eq!(r.used(670), CAP);
}

#[test]
fn rolling_spreads_across_slices() {
    let mut r = Rolling::default();
    for t in (600..660).step_by(10) {
        r.spend(CAP / 6, CAP, 60, t).unwrap();
    }
    assert_eq!(r.spend(1, CAP, 60, 665), exceeded(CAP, 1));
    r.spend(CAP / 6, CAP, 60, 670).unwrap();
}

#[test]
fn rolling_sparse_gaps_and_same_time() {
    let mut r = Rolling::default();
    r.spend(CAP / 2, CAP, 60, 1_000).unwrap();
    r.spend(CAP / 2, CAP, 60, 1_000).unwrap();
    assert_eq!(r.spend(1, CAP, 60, 1_000), exceeded(CAP, 1));
    assert_eq!(r.used(1_000 + 7 * 3600), 0);
    r.spend(CAP, CAP, 60, 1_000 + 7 * 3600).unwrap();
}

#[test]
fn rolling_rejects_config_change() {
    let mut r = Rolling::default();
    r.spend(CAP, CAP, 60, 100).unwrap();
    let changed = Err(BudgetError::ConfigChanged { cap: CAP, window_secs: 60 });
    assert_eq!(r.spend(CAP, CAP, 120, 110), changed);
    assert_eq!(r.spend(CAP, 2 * CAP, 60, 110), changed);
}

#[test]
fn rolling_reconfigure() {
    let mut r = Rolling::default();
    r.spend(CAP, CAP, 60, 100).unwrap();
    r.reconfigure(CAP / 2, 60, 100).unwrap(); // lowering the cap alone is immediate
    assert_eq!(r.reconfigure(CAP, 120, 100), Err(BudgetError::NotDrained { ready_at: 221 }));
    r.reconfigure(CAP, 120, 221).unwrap();
    r.spend(CAP, CAP, 120, 221).unwrap();
}

#[test]
fn rolling_bounds() {
    let mut r = Rolling::default();
    assert_eq!(r.spend(1, CAP, 5, 0), Err(BudgetError::BadWindow { window_secs: 5 }));
    assert_eq!(r.spend(1, CAP, 61, 0), Err(BudgetError::BadWindow { window_secs: 61 }));
    r.spend(1, CAP, 60, 100).unwrap();
    assert_eq!(r.spend(u64::MAX, CAP, 60, 100), exceeded(1, u64::MAX)); // no overflow
    assert_eq!(r.reconfigure(CAP, 61, 100), Err(BudgetError::BadWindow { window_secs: 61 }));
}

#[test]
fn rolling_lower_cap_is_not_retroactive() {
    let mut r = Rolling::default();
    r.spend(CAP, CAP, 60, 100).unwrap();
    r.reconfigure(CAP / 2, 60, 100).unwrap();
    assert_eq!(r.used(100), CAP);
    assert_eq!(r.spend(1, CAP / 2, 60, 100), Err(BudgetError::Exceeded { used: CAP, requested: 1, cap: CAP / 2 }));
    assert_eq!(r.reconfigure(CAP, 60, 100), Err(BudgetError::NotDrained { ready_at: 161 }));
}

#[test]
fn rolling_widen_waits_on_forgotten_spend() {
    let mut r = Rolling::default();
    r.spend(2_200_000_000_000, CAP, 60, 1_035).unwrap();
    r.spend(0, CAP, 60, 1_108).unwrap();
    assert_eq!(r.reconfigure(CAP / 2, 120, 1_121), Err(BudgetError::NotDrained { ready_at: 1_035 + 120 + 1 }));
}

#[test]
fn rolling_spend_at_time_zero() {
    let mut r = Rolling::default();
    r.spend(CAP, CAP, 60, 0).unwrap();
    assert_eq!(r.reconfigure(CAP / 2, 120, 1), Err(BudgetError::NotDrained { ready_at: 121 }));
}

#[test]
fn rolling_bytes_round_trip() {
    let mut r = Rolling::default();
    r.spend(CAP / 3, CAP, 60, 0).unwrap();
    r.spend(CAP / 3, CAP, 60, 25).unwrap();
    let b = r.to_bytes();
    assert_eq!(b.len(), Rolling::LEN);
    assert_eq!(Rolling::from_bytes(&b), r);
}

proptest! {
    /// Any order of spends: no 60 s stretch ever settles more than the cap.
    #[test]
    fn rolling_never_exceeds_cap(gaps in prop::array::uniform24(0u64..25), amounts in prop::array::uniform24(0u64..CAP)) {
        let mut r = Rolling::default();
        let mut t = 1_000;
        let mut ts = [0u64; 24];
        let mut ok = [0u64; 24];
        for i in 0..24 {
            t += gaps[i];
            if r.spend(amounts[i], CAP, 60, t).is_ok() { ok[i] = amounts[i]; }
            ts[i] = t;
        }
        for i in 0..24 {
            let sum: u64 = (i..24).take_while(|&j| ts[j] <= ts[i] + 60).map(|j| ok[j]).sum();
            prop_assert!(sum <= CAP);
        }
    }

    /// Spends mixed with reconfigure calls (caps CAP or CAP/2, windows 60 or 120 s): at every
    /// admitted spend, what settled in the window ending there is within the cap it was admitted under.
    #[test]
    fn rolling_with_reconfigure(gaps in prop::array::uniform24(0u64..40), amounts in prop::array::uniform24(0u64..CAP), ops in prop::array::uniform24(any::<u8>())) {
        let mut r = Rolling::default();
        let mut t = if ops[0] & 64 == 0 { 1_000 } else { 0 };
        let (mut cap, mut w) = (CAP, 60u64);
        let mut ts = [0u64; 24];
        let mut ok = [0u64; 24];
        let mut caps = [0u64; 24];
        let mut ws = [0u64; 24];
        for i in 0..24 {
            t += gaps[i];
            ts[i] = t;
            if ops[i] % 4 == 0 {
                let nc = if ops[i] & 16 == 0 { CAP } else { CAP / 2 };
                let nw = if ops[i] & 32 == 0 { 60 } else { 120 };
                if r.reconfigure(nc, nw, t).is_ok() { cap = nc; w = nw; }
                continue;
            }
            if r.spend(amounts[i], cap, w, t).is_ok() { ok[i] = amounts[i]; caps[i] = cap; ws[i] = w; }
        }
        for j in 0..24 {
            if ok[j] == 0 { continue; }
            let sum: u64 = (0..=j).filter(|&i| ts[i] + ws[j] >= ts[j]).map(|i| ok[i]).sum();
            prop_assert!(sum <= caps[j]);
        }
    }
}
