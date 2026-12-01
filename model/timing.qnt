// The two races of the swap, hour by hour, with a miner who pushes a chain's clock ahead.
// lazswap.qnt counts time in 3-hour ticks and cannot see what happens inside one. This model
// starts where both locks are confirmed and asks only about time:
//
//   chain B: the taker's claim against the seller's refund, valid once B's clock passes TB;
//   chain A: the seller's payout against the taker's refund, valid once A's clock passes TA.
//
// A chain's clock (the median time of its last eleven blocks) may run up to SKEW hours ahead
// of real time: real nodes accept blocks stamped just under two hours ahead and no further
// (taker/tests/regtest_attacks.rs). It never runs backwards. The windows are the code's:
// lock B runs 12 hours, lock A at least 18 hours longer.
module timing {
  const HONEST_T: bool
  const HONEST_S: bool
  const MARGIN: int   // the honest taker does not send its claim with fewer hours than this left before TB
  const SKEW: int     // hours a chain's clock may be ahead of real time
  const DELAY_B: int  // a claim, once sent, confirms within this many hours
  const DELAY_A: int  // a payout, once sent (fee ladder included), confirms within this many hours

  pure val TB = 12
  pure val TA = 30
  pure val END = 40

  var time: int
  var aheadA: int      // chain A's clock is time + aheadA
  var aheadB: int
  var claimAt: int     // when claim B was sent; -1 if not yet
  var claimed: bool    // claim B confirmed: the taker has coin B
  var refundedB: bool  // refund B confirmed: coin B is back with the seller
  var payoutAt: int    // when payout A was sent; -1 if not yet
  var paid: bool       // payout A confirmed: the seller has coin A
  var refundedA: bool

  val clockA = time + aheadA
  val clockB = time + aheadB
  val bOpen = not(claimed) and not(refundedB)
  val aOpen = not(paid) and not(refundedA)

  // What an honest party does at once, and what must have confirmed by now: time waits.
  val urgent = or {
    HONEST_S and bOpen and clockB > TB and claimAt < 0,          // the seller's refund is due
    HONEST_T and aOpen and clockA > TA and claimAt < 0,          // the taker's refund is due
    claimAt >= 0 and aOpen and payoutAt < 0,                     // the secret is out: the finisher pays
    claimAt >= 0 and bOpen and time - claimAt >= DELAY_B,        // the claim has had its time
    payoutAt >= 0 and aOpen and time - payoutAt >= DELAY_A,      // the payout has had its time
  }

  action init = all {
    time' = 0, aheadA' = 0, aheadB' = 0, claimAt' = -1, claimed' = false, refundedB' = false, payoutAt' = -1, paid' = false, refundedA' = false,
  }

  action tick = all {
    time < END, not(urgent),
    nondet a = 0.to(SKEW).oneOf()
    nondet b = 0.to(SKEW).oneOf()
    all { time + 1 + a >= clockA, time + 1 + b >= clockB, aheadA' = a, aheadB' = b },
    time' = time + 1,
    claimAt' = claimAt, claimed' = claimed, refundedB' = refundedB, payoutAt' = payoutAt, paid' = paid, refundedA' = refundedA,
  }

  // The honest taker reads the hour from its own clock, which is right, and keeps its margin.
  // A malicious one claims whenever the lock is still there.
  action takerClaims = all {
    bOpen, claimAt < 0,
    or { HONEST_T and time + MARGIN <= TB, not(HONEST_T) },
    claimAt' = time,
    time' = time, aheadA' = aheadA, aheadB' = aheadB, claimed' = claimed, refundedB' = refundedB, payoutAt' = payoutAt, paid' = paid, refundedA' = refundedA,
  }
  action claimConfirms = all {
    claimAt >= 0, bOpen, claimed' = true,
    time' = time, aheadA' = aheadA, aheadB' = aheadB, claimAt' = claimAt, refundedB' = refundedB, payoutAt' = payoutAt, paid' = paid, refundedA' = refundedA,
  }
  // The chain takes refund B once its clock has passed TB, claim waiting or not.
  action sellerRefunds = all {
    bOpen, clockB > TB,
    or { HONEST_S and claimAt < 0, not(HONEST_S) },
    refundedB' = true,
    time' = time, aheadA' = aheadA, aheadB' = aheadB, claimAt' = claimAt, claimed' = claimed, payoutAt' = payoutAt, paid' = paid, refundedA' = refundedA,
  }
  action finisherPays = all {
    claimAt >= 0, aOpen, payoutAt < 0, payoutAt' = time,
    time' = time, aheadA' = aheadA, aheadB' = aheadB, claimAt' = claimAt, claimed' = claimed, refundedB' = refundedB, paid' = paid, refundedA' = refundedA,
  }
  action payoutConfirms = all {
    payoutAt >= 0, aOpen, paid' = true,
    time' = time, aheadA' = aheadA, aheadB' = aheadB, claimAt' = claimAt, claimed' = claimed, refundedB' = refundedB, payoutAt' = payoutAt, refundedA' = refundedA,
  }
  action takerRefunds = all {
    aOpen, clockA > TA,
    or { HONEST_T and claimAt < 0, not(HONEST_T) },
    refundedA' = true,
    time' = time, aheadA' = aheadA, aheadB' = aheadB, claimAt' = claimAt, claimed' = claimed, refundedB' = refundedB, payoutAt' = payoutAt, paid' = paid,
  }

  // At the end of time nothing more happens (so that a checker does not take the end for a deadlock).
  action rest = all {
    time == END,
    time' = time, aheadA' = aheadA, aheadB' = aheadB, claimAt' = claimAt, claimed' = claimed, refundedB' = refundedB, payoutAt' = payoutAt, paid' = paid, refundedA' = refundedA,
  }

  action step = any { tick, takerClaims, claimConfirms, sellerRefunds, finisherPays, payoutConfirms, takerRefunds, rest }

  // The taker showed the secret and coin B went back to the seller. The seller's coin B was
  // collected and coin A went back to the taker.
  val takerLost = claimAt >= 0 and refundedB
  val sellerLost = claimed and refundedA
  val safe = (HONEST_T implies not(takerLost)) and (HONEST_S implies not(sellerLost))
}

// The taker's side. Margin 3 h, clocks up to 2 h ahead.
module taker_skew2_delay0 { import timing(HONEST_T = true, HONEST_S = false, MARGIN = 3, SKEW = 2, DELAY_B = 0, DELAY_A = 1).* }
module taker_skew2_delay1 { import timing(HONEST_T = true, HONEST_S = false, MARGIN = 3, SKEW = 2, DELAY_B = 1, DELAY_A = 1).* }
module taker_skew2_delay2 { import timing(HONEST_T = true, HONEST_S = false, MARGIN = 3, SKEW = 2, DELAY_B = 2, DELAY_A = 1).* }
// Honest clocks: the whole margin is the taker's.
module taker_skew0_delay2 { import timing(HONEST_T = true, HONEST_S = false, MARGIN = 3, SKEW = 0, DELAY_B = 2, DELAY_A = 1).* }
module taker_skew0_delay3 { import timing(HONEST_T = true, HONEST_S = false, MARGIN = 3, SKEW = 0, DELAY_B = 3, DELAY_A = 1).* }
// A margin no larger than the skew protects nothing.
module taker_margin2_skew2 { import timing(HONEST_T = true, HONEST_S = false, MARGIN = 2, SKEW = 2, DELAY_B = 0, DELAY_A = 1).* }

// The seller's side. A malicious taker claims at the last moment and pushes chain A's clock.
module seller_skew2_delay15 { import timing(HONEST_T = false, HONEST_S = true, MARGIN = 3, SKEW = 2, DELAY_B = 1, DELAY_A = 15).* }
module seller_skew2_delay16 { import timing(HONEST_T = false, HONEST_S = true, MARGIN = 3, SKEW = 2, DELAY_B = 1, DELAY_A = 16).* }
module seller_skew2_delay17 { import timing(HONEST_T = false, HONEST_S = true, MARGIN = 3, SKEW = 2, DELAY_B = 1, DELAY_A = 17).* }
module seller_skew0_delay17 { import timing(HONEST_T = false, HONEST_S = true, MARGIN = 3, SKEW = 0, DELAY_B = 1, DELAY_A = 17).* }
module seller_skew0_delay18 { import timing(HONEST_T = false, HONEST_S = true, MARGIN = 3, SKEW = 0, DELAY_B = 1, DELAY_A = 18).* }
