// A model of the LazSwap swap (docs/protocol.md), small enough to explore: two locks with
// timed refunds, the taker's claim that reveals the secret, the payout to the seller that the
// secret unlocks, and the things that can go wrong around them. Time is in ticks of three
// hours, so the real windows 48 h / 30 h / 12 h / 3 h are 16 / 10 / 4 / 1.
//
// What is modelled as adversarial, always: the order of every action, when a transaction
// confirms (within the bound, if any), and which party is malicious. What can be switched:
// each assumption of the specification (U1..U4), so that dropping one shows the loss it guards
// against.
module lazswap {
  const HONEST_T: bool      // the taker follows the page
  const HONEST_S: bool      // the seller follows the page
  const CLOCKS_RUN: bool    // U1: both chains' clocks keep up with time
  const CONFIRMS: bool      // U2: a published transaction confirms within one tick
  const LIARS: int          // U3: how many of a chain's three explorers lie or withhold (no deep reorg)
  const FINISHER_LIVE: bool // U4: someone holding the finisher is always awake (server or seller's page)
  const MARGIN: int         // ticks the taker leaves before tB when it claims (1 = 3 h)
  const DEEP_REORG: bool    // U3, the other half: a chain may be rewound past the confirmations a party waited for

  // A party asks three explorers whether a lock is there and acts only on what two of them
  // agree on. The honest ones answer with the truth. Each liar answers as the adversary likes
  // (`liarsSayYes` of them say "it is there"; the rest say it is not, or say nothing).
  pure val EXPLORERS = 3
  pure val QUORUM = 2
  pure def sees(truth: bool, liarsSayYes: int): bool =
    (if (truth) EXPLORERS - LIARS else 0) + liarsSayYes >= QUORUM

  pure val TA_LEN = 16
  pure val MIN_LEFT = 10
  pure val TB_LEN = 4
  pure val TMAX = 26

  var time: int
  var clockA: int      // what chain A's median time has reached
  var clockB: int
  var lockA: str       // "none" | "locked" | "claimed" (paid to the seller) | "refunded"
  var lockB: str       // "none" | "locked" | "claimed" (paid to the taker)  | "refunded"
  var tA: int
  var tB: int
  var sigmaS: bool     // the seller has made lock B, its encrypted signature and the finisher
  var claimSent: bool  // claim B has been published: the secret is public
  var claimAge: int
  var payoutSent: bool // payout A has been published
  var payoutAge: int
  var tOnline: bool    // the taker's page is open
  var sOnline: bool    // the seller's page is open
  var towerUp: bool    // the server's watchtower is running and honest

  // ---- who may do what

  // Someone who holds the finisher and will use it.
  val finisherAwake = towerUp or (HONEST_S and sOnline) or not(HONEST_S)
  // Someone who will publish the seller's refund when it is due.
  val sellerRefunder = towerUp or sOnline
  val takerRefunder = towerUp or tOnline

  // The honest taker's rule for claiming: the lock is there and time remains.
  val honestClaimOk = lockB == "locked" and sigmaS and not(claimSent) and time + MARGIN <= tB
  val claimPending = claimSent and lockB == "locked"
  val payoutPending = payoutSent and lockA == "locked"

  // Things an honest, awake party does at once: time does not pass while one of them waits.
  val urgent = or {
    HONEST_T and tOnline and honestClaimOk,
    finisherAwake and claimSent and lockA == "locked" and not(payoutSent),
    HONEST_S and sellerRefunder and lockB == "locked" and clockB > tB and not(claimSent),
    HONEST_T and takerRefunder and lockA == "locked" and clockA > tA and not(claimSent),
    CONFIRMS and claimPending and claimAge >= 1,
    CONFIRMS and payoutPending and payoutAge >= 1,
  }

  action keep = all {
    time' = time, clockA' = clockA, clockB' = clockB, lockA' = lockA, lockB' = lockB, tA' = tA, tB' = tB,
    sigmaS' = sigmaS, claimSent' = claimSent, claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge,
    tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  action init = all {
    time' = 0, clockA' = 0, clockB' = 0, lockA' = "none", lockB' = "none", tA' = 0, tB' = 0,
    sigmaS' = false, claimSent' = false, claimAge' = 0, payoutSent' = false, payoutAge' = 0,
    tOnline' = true, sOnline' = true, towerUp' = true,
  }

  // The taker pays lock A.
  action takerLocks = all {
    lockA == "none", time < TMAX,
    lockA' = "locked", tA' = time + TA_LEN,
    time' = time, clockA' = clockA, clockB' = clockB, lockB' = lockB, tB' = tB, sigmaS' = sigmaS, claimSent' = claimSent,
    claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  // The seller's visit. An honest seller needs to see lock A buried with enough time left; if
  // its view of the chain can be false, it may "see" a lock that is not there.
  action sellerVisits = all {
    lockB == "none", sOnline or not(HONEST_S),
    nondet k = 0.to(LIARS).oneOf()
    or { sees(lockA == "locked", k) and (lockA != "locked" or tA - time >= MIN_LEFT), not(HONEST_S) },
    lockB' = "locked", tB' = time + TB_LEN, sigmaS' = true,
    tA' = if (lockA == "none") time + TA_LEN else tA, // a lock that was never there: the liars name its time too
    time' = time, clockA' = clockA, clockB' = clockB, lockA' = lockA, claimSent' = claimSent,
    claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  // A malicious seller announces a lock it never publishes.
  action sellerPretends = all {
    not(HONEST_S), lockB == "none", not(sigmaS),
    sigmaS' = true, tB' = time + TB_LEN,
    time' = time, clockA' = clockA, clockB' = clockB, lockA' = lockA, lockB' = lockB, tA' = tA, claimSent' = claimSent,
    claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  // The taker publishes claim B: from now on the secret is public. A malicious taker does so
  // whenever the lock is there, however late.
  action takerClaims = all {
    sigmaS, not(claimSent),
    // An honest taker claims a lock it sees buried; enough lying explorers can show it one that is not there.
    nondet k = 0.to(LIARS).oneOf()
    or { HONEST_T and tOnline and sees(lockB == "locked", k) and time + MARGIN <= tB, not(HONEST_T) and lockB == "locked" },
    claimSent' = true, claimAge' = 0,
    time' = time, clockA' = clockA, clockB' = clockB, lockA' = lockA, lockB' = lockB, tA' = tA, tB' = tB, sigmaS' = sigmaS,
    payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  action claimConfirms = all {
    claimPending,
    lockB' = "claimed",
    time' = time, clockA' = clockA, clockB' = clockB, lockA' = lockA, tA' = tA, tB' = tB, sigmaS' = sigmaS, claimSent' = claimSent,
    claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  // Refund B confirms. The chain allows it once its clock has passed tB, whether or not a
  // claim is waiting. An honest seller (or the tower for it) sends it only when nobody claimed.
  action sellerRefunds = all {
    lockB == "locked", clockB > tB,
    or { HONEST_S and sellerRefunder and not(claimSent), not(HONEST_S) },
    lockB' = "refunded",
    time' = time, clockA' = clockA, clockB' = clockB, lockA' = lockA, tA' = tA, tB' = tB, sigmaS' = sigmaS, claimSent' = claimSent,
    claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  // Payout A is published by whoever holds the finisher, once the secret is public.
  action finisherPays = all {
    claimSent, lockA == "locked", not(payoutSent), finisherAwake,
    payoutSent' = true, payoutAge' = 0,
    time' = time, clockA' = clockA, clockB' = clockB, lockA' = lockA, lockB' = lockB, tA' = tA, tB' = tB, sigmaS' = sigmaS,
    claimSent' = claimSent, claimAge' = claimAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  action payoutConfirms = all {
    payoutPending,
    lockA' = "claimed",
    time' = time, clockA' = clockA, clockB' = clockB, lockB' = lockB, tA' = tA, tB' = tB, sigmaS' = sigmaS, claimSent' = claimSent,
    claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  // Refund A confirms. An honest taker (or the tower for it) sends it only if it never claimed.
  action takerRefunds = all {
    lockA == "locked", clockA > tA,
    or { HONEST_T and takerRefunder and not(claimSent), not(HONEST_T) },
    lockA' = "refunded",
    time' = time, clockA' = clockA, clockB' = clockB, lockB' = lockB, tA' = tA, tB' = tB, sigmaS' = sigmaS, claimSent' = claimSent,
    claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  // Crashes and reloads. A page that closes (or whose device crashes) and reopens has its saved
  // state back and goes on from where the chain is now: `tOnline` and `sOnline` flip freely,
  // at any point, any number of times. The server goes down and comes back the same way, and
  // while it is down it withholds everything it holds (the finisher, both refunds). A reload
  // that LOSES the saved state is outside the property (U6) and is not modelled.
  // Pages close and open; the server goes down and comes back. If the finisher must stay
  // live, the tower stays up.
  // A reorganisation deeper than the confirmations waited for. Lock A is rewound after the
  // seller has locked on the strength of it (its payer then spends the coin elsewhere); or
  // lock B is rewound after the taker has shown the secret on the strength of it.
  action reorgA = all {
    DEEP_REORG, not(HONEST_T), lockA == "locked", lockB != "none",
    lockA' = "none",
    time' = time, clockA' = clockA, clockB' = clockB, lockB' = lockB, tA' = tA, tB' = tB, sigmaS' = sigmaS, claimSent' = claimSent,
    claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }
  action reorgB = all {
    DEEP_REORG, not(HONEST_S), lockB == "locked", claimSent,
    lockB' = "none",
    time' = time, clockA' = clockA, clockB' = clockB, lockA' = lockA, tA' = tA, tB' = tB, sigmaS' = sigmaS, claimSent' = claimSent,
    claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge, tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  action comeAndGo = all {
    nondet t = Set(true, false).oneOf()
    nondet s = Set(true, false).oneOf()
    nondet w = Set(true, false).oneOf()
    all { tOnline' = t, sOnline' = s, towerUp' = if (FINISHER_LIVE) true else w },
    time' = time, clockA' = clockA, clockB' = clockB, lockA' = lockA, lockB' = lockB, tA' = tA, tB' = tB, sigmaS' = sigmaS,
    claimSent' = claimSent, claimAge' = claimAge, payoutSent' = payoutSent, payoutAge' = payoutAge,
  }

  // Time passes, unless an honest awake party still has something it does at once. A chain's
  // clock keeps up, or (if clocks may stall) stays where it is.
  action tick = all {
    time < TMAX, not(urgent),
    nondet a = Set(true, false).oneOf()
    nondet b = Set(true, false).oneOf()
    all {
      clockA' = if (CLOCKS_RUN or a) time + 1 else clockA,
      clockB' = if (CLOCKS_RUN or b) time + 1 else clockB,
    },
    time' = time + 1,
    claimAge' = if (claimPending) claimAge + 1 else claimAge,
    payoutAge' = if (payoutPending) payoutAge + 1 else payoutAge,
    lockA' = lockA, lockB' = lockB, tA' = tA, tB' = tB, sigmaS' = sigmaS, claimSent' = claimSent, payoutSent' = payoutSent,
    tOnline' = tOnline, sOnline' = sOnline, towerUp' = towerUp,
  }

  action step = any {
    takerLocks, sellerVisits, sellerPretends, takerClaims, claimConfirms, sellerRefunds, finisherPays, payoutConfirms, takerRefunds, reorgA, reorgB, comeAndGo, tick,
  }

  // ---- the property

  // The seller gave up coin B and can no longer get coin A.
  val sellerLost = lockB == "claimed" and (lockA == "refunded" or lockA == "none")
  // The taker gave up coin A and coin B went back to the seller, or never existed.
  val takerLost = lockA == "claimed" and (lockB == "refunded" or lockB == "none")

  // "Neither coin" also means a coin left in a lock for good. At the end of time, with nothing
  // an honest awake party still has to do and no transaction still on its way: the taker's
  // coin is not sitting in lock A past its refund time while the taker has no coin B, and
  // likewise for the seller.
  val inFlight = claimPending or payoutPending
  val takerStuck = time == TMAX and not(urgent) and not(inFlight) and lockA == "locked" and clockA > tA and lockB != "claimed"
  val sellerStuck = time == TMAX and not(urgent) and not(inFlight) and lockB == "locked" and clockB > tB and lockA != "claimed"

  val safe = (HONEST_S implies not(sellerLost or sellerStuck)) and (HONEST_T implies not(takerLost or takerStuck))

  // Witnesses that the model can get somewhere at all.
  val completed = lockA == "claimed" and lockB == "claimed"
  val unwound = lockA == "refunded" and lockB == "refunded"
}

// All assumptions hold; each party in turn faces a malicious counterparty.
module honest_seller  { import lazswap(HONEST_T = false, HONEST_S = true,  CLOCKS_RUN = true, CONFIRMS = true, LIARS = 0, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }
module honest_taker   { import lazswap(HONEST_T = true,  HONEST_S = false, CLOCKS_RUN = true, CONFIRMS = true, LIARS = 0, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }
module both_honest    { import lazswap(HONEST_T = true,  HONEST_S = true,  CLOCKS_RUN = true, CONFIRMS = true, LIARS = 0, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }

// One explorer of three lies to the honest party; everything else as assumed. This is the
// case the property names ("one explorer per chain"): no loss.
module one_liar_seller { import lazswap(HONEST_T = false, HONEST_S = true,  CLOCKS_RUN = true, CONFIRMS = true, LIARS = 1, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }
module one_liar_taker  { import lazswap(HONEST_T = true,  HONEST_S = false, CLOCKS_RUN = true, CONFIRMS = true, LIARS = 1, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }

// One assumption dropped at a time: each should produce a loss.
module no_u1_clocks   { import lazswap(HONEST_T = false, HONEST_S = true,  CLOCKS_RUN = false, CONFIRMS = true, LIARS = 0, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }
module no_u2_seller   { import lazswap(HONEST_T = false, HONEST_S = true,  CLOCKS_RUN = true, CONFIRMS = false, LIARS = 0, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }
module no_u2_taker    { import lazswap(HONEST_T = true,  HONEST_S = false, CLOCKS_RUN = true, CONFIRMS = false, LIARS = 0, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }
module no_u3_view     { import lazswap(HONEST_T = false, HONEST_S = true,  CLOCKS_RUN = true, CONFIRMS = true, LIARS = 2, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }
module no_u3_taker   { import lazswap(HONEST_T = true,  HONEST_S = false, CLOCKS_RUN = true, CONFIRMS = true, LIARS = 2, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = false).* }
module no_u4_finisher { import lazswap(HONEST_T = false, HONEST_S = true,  CLOCKS_RUN = true, CONFIRMS = true, LIARS = 0, FINISHER_LIVE = false, MARGIN = 1, DEEP_REORG = false).* }
// A reorg past the confirmations waited for, against each honest party.
module no_u3_reorg_seller { import lazswap(HONEST_T = false, HONEST_S = true,  CLOCKS_RUN = true, CONFIRMS = true, LIARS = 0, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = true).* }
module no_u3_reorg_taker  { import lazswap(HONEST_T = true,  HONEST_S = false, CLOCKS_RUN = true, CONFIRMS = true, LIARS = 0, FINISHER_LIVE = true, MARGIN = 1, DEEP_REORG = true).* }
// The server withholds and the honest party's page never comes back (closed, or its record
// lost): the same schedule as no_u4_finisher, seen from the taker's side. Its coin stays locked.
module no_u4_taker { import lazswap(HONEST_T = true, HONEST_S = false, CLOCKS_RUN = true, CONFIRMS = true, LIARS = 0, FINISHER_LIVE = false, MARGIN = 1, DEEP_REORG = false).* }
// The taker claims with no margin before the seller's refund time.
module no_margin      { import lazswap(HONEST_T = true,  HONEST_S = false, CLOCKS_RUN = true, CONFIRMS = true, LIARS = 0, FINISHER_LIVE = true, MARGIN = 0, DEEP_REORG = false).* }
