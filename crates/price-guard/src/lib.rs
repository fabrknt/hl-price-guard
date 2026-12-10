//! The checks of hl-price-guard that read no chain, in Rust: for a Solana program or an off-chain
//! keeper that needs the same guards as the Solidity library.
//!
//! - [`diff_bps`]: `|x - y| / y` in bps, rounded up.
//! - [`check_ref`]: a price against an independent reference, refusing a stale reference.
//! - [`JumpLatch`]: refuses a price that jumps, and every small step after it.
//! - [`Rolling`]: no stretch of `window_secs` settles more than `cap` against one price.
//! - [`safe_cap`]: the largest exposure for which moving the price costs more than it pays.
//!
//! Same semantics as `src/HLPriceGuard.sol` and `src/ExposureBudget.sol`, with three differences
//! for Solana: prices and amounts are `u64` (token base units, or USD with fixed decimals), the
//! arithmetic that could overflow is done in `u128`, and time is an argument (`Clock::unix_timestamp`
//! as `u64`), never read here. Failures are returned, not panicked, so a program maps them to its
//! own error codes.
//!
//! `JumpLatch` and `Rolling` have a fixed byte layout ([`JumpLatch::LEN`], [`Rolling::LEN`],
//! little-endian) so a program can keep them in an account without a serialization crate.
//!
//! Not here: anything that reads HyperCore (`quote`, the BBO and mark checks, `lenientPrice`),
//! `PythRef`, `HLTest`, and the fixed `ExposureBudget.Window`. The 0.27 factor and the depth tables
//! in docs/safe-limits.md were measured on Hyperliquid; the `safe_cap` formula carries over, the
//! numbers do not.

#![no_std]

/// `|x - y| / y` in bps, rounded up, so a bound of N rejects anything above N.
/// A `y` of 0 has no meaningful ratio and returns `u64::MAX` (any bound rejects it).
pub fn diff_bps(x: u64, y: u64) -> u64 {
    if y == 0 {
        return u64::MAX;
    }
    let d = x.abs_diff(y) as u128;
    let v = (d * 10_000).div_ceil(y as u128);
    if v > u64::MAX as u128 {
        u64::MAX
    } else {
        v as u64
    }
}

/// Why a price was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reason {
    /// The reference is older than its `max_age`. `observed` is its age in seconds.
    RefStale,
    /// The price is further from the reference than allowed. `observed` is the gap in bps.
    RefDeviation,
    /// The price is further from the latch's anchor than allowed. `observed` is the gap in bps.
    Jump,
}

/// A refusal: the check that failed, what it saw and its limit. `observed > limit` always.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rejected {
    pub reason: Reason,
    pub observed: u64,
    pub limit: u64,
}

/// An independent price: who wrote it does not control the price being checked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Ref {
    /// 0 means no reference: `check_ref` then passes. Require one in the caller if it must exist.
    pub price: u64,
    pub updated_at: u64,
    pub max_age: u64,
}

/// `price` against the reference, as `HLPriceGuard.check` does for `Ref`: the reference must be at
/// most `max_age` seconds old at `now`, then `price` within `max_dev_bps` of it (0 skips the gap
/// check but not the age check).
pub fn check_ref(price: u64, r: &Ref, max_dev_bps: u16, now: u64) -> Result<(), Rejected> {
    if r.price == 0 {
        return Ok(());
    }
    if now > r.updated_at.saturating_add(r.max_age) {
        return Err(Rejected { reason: Reason::RefStale, observed: now - r.updated_at, limit: r.max_age });
    }
    if max_dev_bps != 0 {
        let v = diff_bps(price, r.price);
        if v > max_dev_bps as u64 {
            return Err(Rejected { reason: Reason::RefDeviation, observed: v, limit: max_dev_bps as u64 });
        }
    }
    Ok(())
}

/// Jump check with a latch, for programs that read a price repeatedly.
///
/// `anchor` is the last accepted price. A read more than `max_jump_bps` from it is refused and
/// leaves the anchor where it was, so a bad price that then walks on in small steps keeps being
/// refused. Reads resume once the price is back within `max_jump_bps` of the anchor. A real move
/// leaves the latch shut until [`JumpLatch::rearm`]. Replayed on xyz:SKHX 2026-07-27
/// (cases/skhx-20260727): comparing only with the previous read let 39 updates through; the latch
/// let none through.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JumpLatch {
    pub anchor: u64,
    pub anchor_at: u64,
}

impl JumpLatch {
    pub const LEN: usize = 16;

    pub fn observe(&mut self, price: u64, max_jump_bps: u16, now: u64) -> Result<(), Rejected> {
        if self.anchor != 0 {
            let v = diff_bps(price, self.anchor);
            if v > max_jump_bps as u64 {
                return Err(Rejected { reason: Reason::Jump, observed: v, limit: max_jump_bps as u64 });
            }
        }
        self.anchor = price;
        self.anchor_at = now;
        Ok(())
    }

    /// Move the anchor without the check. Call it only after an independent reference agrees with
    /// `price`, or from governance.
    pub fn rearm(&mut self, price: u64, now: u64) {
        self.anchor = price;
        self.anchor_at = now;
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        b[0..8].copy_from_slice(&self.anchor.to_le_bytes());
        b[8..16].copy_from_slice(&self.anchor_at.to_le_bytes());
        b
    }

    pub fn from_bytes(b: &[u8; Self::LEN]) -> Self {
        Self { anchor: le(b, 0), anchor_at: le(b, 8) }
    }
}

/// Largest exposure E for which moving the price by `move_bps` pays less than it costs:
/// `E * move_bps / 1e4 * safety_factor <= cost_to_move`. `None` when `move_bps` or
/// `safety_factor` is 0. Saturates at `u64::MAX`.
pub fn safe_cap(cost_to_move: u64, move_bps: u64, safety_factor: u64) -> Option<u64> {
    let den = (move_bps as u128).checked_mul(safety_factor as u128)?;
    if den == 0 {
        return None;
    }
    let v = cost_to_move as u128 * 10_000 / den;
    Some(if v > u64::MAX as u128 { u64::MAX } else { v as u64 })
}

/// Why a spend or a reconfigure was refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BudgetError {
    /// `used + requested` would pass `cap`.
    Exceeded { used: u64, requested: u64, cap: u64 },
    /// The window must be a positive multiple of [`SLICES`] seconds.
    BadWindow { window_secs: u64 },
    /// `spend` was called with another cap or window than the budget holds: use `reconfigure`.
    ConfigChanged { cap: u64, window_secs: u64 },
    /// A raise or a new window must wait until the last spend is outside both windows.
    NotDrained { ready_at: u64 },
}

/// Sub-buckets per window. The check counts the current bucket and the `SLICES` before it, so it
/// sees between `window_secs` and `window_secs + window_secs / SLICES` of history: strict, and
/// conservative by under one slice.
pub const SLICES: u64 = 6;
const NSLOTS: usize = SLICES as usize + 1;

/// No stretch of `window_secs` ever settles more than `cap` (more than the largest cap in force
/// during it, if `reconfigure` lowered it). `cap` and `window_secs` are bound on first use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rolling {
    pub window_secs: u64,
    pub cap: u64,
    /// The slots forget after one window; reconfigure needs the last spend.
    pub last_spend_at: u64,
    /// `last_spend_at` is meaningful (a spend at t = 0 is still a spend).
    pub spent: bool,
    /// (epoch, amount) per slot.
    pub slots: [(u64, u64); NSLOTS],
}

impl Rolling {
    pub const LEN: usize = 32 + 16 * NSLOTS;

    pub fn spend(&mut self, notional: u64, cap: u64, window_secs: u64, now: u64) -> Result<(), BudgetError> {
        if self.window_secs == 0 {
            check_window(window_secs)?;
            self.cap = cap;
            self.window_secs = window_secs;
        } else if self.cap != cap || self.window_secs != window_secs {
            return Err(BudgetError::ConfigChanged { cap: self.cap, window_secs: self.window_secs });
        }
        let e = now / (window_secs / SLICES);
        let sum = self.sum(e);
        if sum > cap || notional > cap - sum {
            return Err(BudgetError::Exceeded { used: sum, requested: notional, cap });
        }
        let i = (e % NSLOTS as u64) as usize;
        let amount = if self.slots[i].0 == e { self.slots[i].1 } else { 0 };
        // amount + notional <= cap.
        self.slots[i] = (e, amount + notional);
        if notional != 0 {
            self.last_spend_at = now;
            self.spent = true;
        }
        Ok(())
    }

    /// Notional counted against the cap at `now`.
    pub fn used(&self, now: u64) -> u64 {
        if self.window_secs == 0 {
            return 0;
        }
        self.sum(now / (self.window_secs / SLICES))
    }

    /// Change cap or window. Lowering the cap alone takes effect at once (it does not undo what
    /// already settled); anything else waits until nothing settled under the old settings is inside
    /// either window.
    pub fn reconfigure(&mut self, cap: u64, window_secs: u64, now: u64) -> Result<(), BudgetError> {
        check_window(window_secs)?;
        if self.window_secs == window_secs && cap <= self.cap {
            self.cap = cap;
            return Ok(());
        }
        if self.window_secs != 0 {
            let longer = window_secs.max(self.window_secs);
            let ready_at = self.last_spend_at.saturating_add(longer).saturating_add(1);
            if self.spent && now < ready_at {
                return Err(BudgetError::NotDrained { ready_at });
            }
            self.slots = [(0, 0); NSLOTS];
        }
        self.cap = cap;
        self.window_secs = window_secs;
        Ok(())
    }

    fn sum(&self, e: u64) -> u64 {
        let first = e.saturating_sub(SLICES);
        let mut s: u64 = 0;
        for &(se, amount) in self.slots.iter() {
            if se >= first && se <= e {
                s = s.saturating_add(amount);
            }
        }
        s
    }

    pub fn to_bytes(&self) -> [u8; Self::LEN] {
        let mut b = [0u8; Self::LEN];
        b[0..8].copy_from_slice(&self.window_secs.to_le_bytes());
        b[8..16].copy_from_slice(&self.cap.to_le_bytes());
        b[16..24].copy_from_slice(&self.last_spend_at.to_le_bytes());
        b[24] = self.spent as u8;
        for (i, (e, a)) in self.slots.iter().enumerate() {
            let o = 32 + 16 * i;
            b[o..o + 8].copy_from_slice(&e.to_le_bytes());
            b[o + 8..o + 16].copy_from_slice(&a.to_le_bytes());
        }
        b
    }

    pub fn from_bytes(b: &[u8; Self::LEN]) -> Self {
        let mut slots = [(0, 0); NSLOTS];
        for (i, s) in slots.iter_mut().enumerate() {
            let o = 32 + 16 * i;
            *s = (le(b, o), le(b, o + 8));
        }
        Self { window_secs: le(b, 0), cap: le(b, 8), last_spend_at: le(b, 16), spent: b[24] != 0, slots }
    }
}

fn check_window(window_secs: u64) -> Result<(), BudgetError> {
    if window_secs < SLICES || window_secs % SLICES != 0 {
        return Err(BudgetError::BadWindow { window_secs });
    }
    Ok(())
}

fn le(b: &[u8], o: usize) -> u64 {
    let mut a = [0u8; 8];
    a.copy_from_slice(&b[o..o + 8]);
    u64::from_le_bytes(a)
}
