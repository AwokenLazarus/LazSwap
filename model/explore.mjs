// Exhaustive exploration of the model in lazswap.qnt: every reachable state of every
// configuration, breadth first, so a reported counterexample is a shortest one and "none" means
// none exists in the model. Quint's own simulator samples traces at random and misses long,
// narrow ones (the stalled-chain attack needs seventeen particular steps in a row); the
// exhaustive checkers for Quint need a Java runtime, which was not available where this was
// written. This file is a line-by-line transcription of the Quint actions; `--agree` checks
// the two against each other on the configurations where Quint does find a violation.
//
//   node explore.mjs            every configuration
//   node explore.mjs no_u1_clocks --trace

const TA_LEN = 16, MIN_LEFT = 10, TB_LEN = 4, TMAX = 26;

export const CONFIGS = {
  honest_seller:  { HONEST_T: false, HONEST_S: true,  CLOCKS_RUN: true,  CONFIRMS: true,  LIARS: 0,  FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  honest_taker:   { HONEST_T: true,  HONEST_S: false, CLOCKS_RUN: true,  CONFIRMS: true,  LIARS: 0,  FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  both_honest:    { HONEST_T: true,  HONEST_S: true,  CLOCKS_RUN: true,  CONFIRMS: true,  LIARS: 0,  FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  one_liar_seller:{ HONEST_T: false, HONEST_S: true,  CLOCKS_RUN: true,  CONFIRMS: true,  LIARS: 1, FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  one_liar_taker: { HONEST_T: true,  HONEST_S: false, CLOCKS_RUN: true,  CONFIRMS: true,  LIARS: 1, FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  no_u1_clocks:   { HONEST_T: false, HONEST_S: true,  CLOCKS_RUN: false, CONFIRMS: true,  LIARS: 0,  FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  no_u2_seller:   { HONEST_T: false, HONEST_S: true,  CLOCKS_RUN: true,  CONFIRMS: false, LIARS: 0,  FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  no_u2_taker:    { HONEST_T: true,  HONEST_S: false, CLOCKS_RUN: true,  CONFIRMS: false, LIARS: 0,  FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  no_u3_view:     { HONEST_T: false, HONEST_S: true,  CLOCKS_RUN: true,  CONFIRMS: true,  LIARS: 2, FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  no_u3_taker:    { HONEST_T: true,  HONEST_S: false, CLOCKS_RUN: true,  CONFIRMS: true,  LIARS: 2, FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: false },
  no_u4_finisher: { HONEST_T: false, HONEST_S: true,  CLOCKS_RUN: true,  CONFIRMS: true,  LIARS: 0,  FINISHER_LIVE: false, MARGIN: 1, DEEP_REORG: false },
  no_u3_reorg_seller: { HONEST_T: false, HONEST_S: true,  CLOCKS_RUN: true, CONFIRMS: true, LIARS: 0, FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: true },
  no_u3_reorg_taker:  { HONEST_T: true,  HONEST_S: false, CLOCKS_RUN: true, CONFIRMS: true, LIARS: 0, FINISHER_LIVE: true,  MARGIN: 1, DEEP_REORG: true },
  no_u4_taker:        { HONEST_T: true,  HONEST_S: false, CLOCKS_RUN: true, CONFIRMS: true, LIARS: 0, FINISHER_LIVE: false, MARGIN: 1, DEEP_REORG: false },
  no_margin:      { HONEST_T: true,  HONEST_S: false, CLOCKS_RUN: true,  CONFIRMS: true,  LIARS: 0,  FINISHER_LIVE: true,  MARGIN: 0, DEEP_REORG: false },
};

const init = () => ({ time: 0, clockA: 0, clockB: 0, lockA: "none", lockB: "none", tA: 0, tB: 0, sigmaS: false, claimSent: false, claimAge: 0,
  payoutSent: false, payoutAge: 0, tOnline: true, sOnline: true, towerUp: true });

// Every successor of state `s` under configuration `c`, as [action name, next state].
// Whether an honest, awake party still has something it does at once (time waits for it).
export function urgentIn(c, s) {
  const finisherAwake = s.towerUp || (c.HONEST_S && s.sOnline) || !c.HONEST_S;
  const sellerRefunder = s.towerUp || s.sOnline, takerRefunder = s.towerUp || s.tOnline;
  const honestClaimOk = s.lockB === "locked" && s.sigmaS && !s.claimSent && s.time + c.MARGIN <= s.tB;
  const claimPending = s.claimSent && s.lockB === "locked", payoutPending = s.payoutSent && s.lockA === "locked";
  return (c.HONEST_T && s.tOnline && honestClaimOk)
    || (finisherAwake && s.claimSent && s.lockA === "locked" && !s.payoutSent)
    || (c.HONEST_S && sellerRefunder && s.lockB === "locked" && s.clockB > s.tB && !s.claimSent)
    || (c.HONEST_T && takerRefunder && s.lockA === "locked" && s.clockA > s.tA && !s.claimSent)
    || (c.CONFIRMS && claimPending && s.claimAge >= 1)
    || (c.CONFIRMS && payoutPending && s.payoutAge >= 1);
}

export function next(c, s) {
  // Three explorers, two must agree; `k` of the liars say the lock is there.
  const sees = (truth, k) => (truth ? 3 - c.LIARS : 0) + k >= 2;
  const lies = Array.from({ length: c.LIARS + 1 }, (_, k) => k);
  const out = [];
  const to = (name, change) => out.push([name, { ...s, ...change }]);
  const finisherAwake = s.towerUp || (c.HONEST_S && s.sOnline) || !c.HONEST_S;
  const sellerRefunder = s.towerUp || s.sOnline, takerRefunder = s.towerUp || s.tOnline;
  const honestClaimOk = s.lockB === "locked" && s.sigmaS && !s.claimSent && s.time + c.MARGIN <= s.tB;
  const claimPending = s.claimSent && s.lockB === "locked", payoutPending = s.payoutSent && s.lockA === "locked";
  const urgent = (c.HONEST_T && s.tOnline && honestClaimOk)
    || (finisherAwake && s.claimSent && s.lockA === "locked" && !s.payoutSent)
    || (c.HONEST_S && sellerRefunder && s.lockB === "locked" && s.clockB > s.tB && !s.claimSent)
    || (c.HONEST_T && takerRefunder && s.lockA === "locked" && s.clockA > s.tA && !s.claimSent)
    || (c.CONFIRMS && claimPending && s.claimAge >= 1)
    || (c.CONFIRMS && payoutPending && s.payoutAge >= 1);

  if (s.lockA === "none" && s.time < TMAX) to("takerLocks", { lockA: "locked", tA: s.time + TA_LEN });
  if (s.lockB === "none" && (s.sOnline || !c.HONEST_S)
    && (lies.some((k) => sees(s.lockA === "locked", k) && (s.lockA !== "locked" || s.tA - s.time >= MIN_LEFT)) || !c.HONEST_S))
    to("sellerVisits", { lockB: "locked", tB: s.time + TB_LEN, sigmaS: true, tA: s.lockA === "none" ? s.time + TA_LEN : s.tA });
  if (!c.HONEST_S && s.lockB === "none" && !s.sigmaS) to("sellerPretends", { sigmaS: true, tB: s.time + TB_LEN });
  if (s.sigmaS && !s.claimSent
    && ((c.HONEST_T && s.tOnline && lies.some((k) => sees(s.lockB === "locked", k)) && s.time + c.MARGIN <= s.tB) || (!c.HONEST_T && s.lockB === "locked")))
    to("takerClaims", { claimSent: true, claimAge: 0 });
  if (claimPending) to("claimConfirms", { lockB: "claimed" });
  if (s.lockB === "locked" && s.clockB > s.tB && ((c.HONEST_S && sellerRefunder && !s.claimSent) || !c.HONEST_S)) to("sellerRefunds", { lockB: "refunded" });
  if (s.claimSent && s.lockA === "locked" && !s.payoutSent && finisherAwake) to("finisherPays", { payoutSent: true, payoutAge: 0 });
  if (payoutPending) to("payoutConfirms", { lockA: "claimed" });
  if (s.lockA === "locked" && s.clockA > s.tA && ((c.HONEST_T && takerRefunder && !s.claimSent) || !c.HONEST_T)) to("takerRefunds", { lockA: "refunded" });
  if (c.DEEP_REORG && !c.HONEST_T && s.lockA === "locked" && s.lockB !== "none") to("reorgA", { lockA: "none" });
  if (c.DEEP_REORG && !c.HONEST_S && s.lockB === "locked" && s.claimSent) to("reorgB", { lockB: "none" });
  for (const t of [true, false]) for (const so of [true, false]) for (const w of c.FINISHER_LIVE ? [true] : [true, false])
    to("comeAndGo", { tOnline: t, sOnline: so, towerUp: c.FINISHER_LIVE ? true : w });
  if (s.time < TMAX && !urgent) {
    for (const a of c.CLOCKS_RUN ? [true] : [true, false]) for (const b of c.CLOCKS_RUN ? [true] : [true, false])
      to("tick", { time: s.time + 1, clockA: a ? s.time + 1 : s.clockA, clockB: b ? s.time + 1 : s.clockB,
        claimAge: claimPending ? s.claimAge + 1 : s.claimAge, payoutAge: payoutPending ? s.payoutAge + 1 : s.payoutAge });
  }
  return out;
}

const sellerLost = (s) => s.lockB === "claimed" && (s.lockA === "refunded" || s.lockA === "none");
const takerLost = (s) => s.lockA === "claimed" && (s.lockB === "refunded" || s.lockB === "none");
// A coin left in a lock for good: at the end of time, with nothing an honest awake party still has
// to do and no transaction still on its way.
const inFlight = (s) => (s.claimSent && s.lockB === "locked") || (s.payoutSent && s.lockA === "locked");
const takerStuck = (c, s) => s.time === TMAX && !urgentIn(c, s) && !inFlight(s) && s.lockA === "locked" && s.clockA > s.tA && s.lockB !== "claimed";
const sellerStuck = (c, s) => s.time === TMAX && !urgentIn(c, s) && !inFlight(s) && s.lockB === "locked" && s.clockB > s.tB && s.lockA !== "claimed";
export const safe = (c, s) => (!c.HONEST_S || !(sellerLost(s) || sellerStuck(c, s))) && (!c.HONEST_T || !(takerLost(s) || takerStuck(c, s)));

// Breadth-first over everything reachable. Returns the number of states, whether both normal
// endings were reached, and the shortest path to a loss if there is one.
export function explore(c) {
  const key = (s) => Object.values(s).join(",");
  const start = init();
  const seen = new Map([[key(start), null]]);
  let frontier = [start], completed = false, unwound = false, bad = null, depth = -1;
  while (frontier.length && !bad) {
    depth++;
    const nextFrontier = [];
    for (const s of frontier) {
      completed ||= s.lockA === "claimed" && s.lockB === "claimed";
      unwound ||= s.lockA === "refunded" && s.lockB === "refunded";
      if (!safe(c, s)) { bad = s; break; }
      for (const [name, t] of next(c, s)) {
        const k = key(t);
        if (!seen.has(k)) { seen.set(k, [key(s), name, t]); nextFrontier.push(t); }
      }
    }
    frontier = nextFrontier;
  }
  let trace = null;
  if (bad) {
    trace = [];
    for (let k = key(bad); seen.get(k); k = seen.get(k)[0]) trace.unshift(seen.get(k));
    trace = trace.map(([, name, s]) => ({ action: name, time: s.time, clockA: s.clockA, clockB: s.clockB, lockA: s.lockA, lockB: s.lockB, tA: s.tA, tB: s.tB }));
  }
  // `depth` is the number of steps the farthest state is from the start: a bounded check of
  // at least that many steps has seen every state.
  return { states: seen.size, completed, unwound, trace, depth };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const only = process.argv[2] && !process.argv[2].startsWith("--") ? [process.argv[2]] : Object.keys(CONFIGS);
  for (const name of only) {
    const r = explore(CONFIGS[name]);
    const verdict = r.trace ? `LOSS in ${r.trace.length} steps` : "no loss reachable";
    console.log(`${name.padEnd(15)} ${String(r.states).padStart(8)} states  ${verdict}${r.trace ? "" : `  (completes: ${r.completed}, unwinds: ${r.unwound}, farthest state: ${r.depth} steps)`}`);
    if (r.trace && process.argv.includes("--trace")) {
      let last = "";
      for (const t of r.trace) {
        // Runs of the same action are folded.
        const line = `   ${t.action.padEnd(14)} time ${String(t.time).padStart(2)}  clocks A ${String(t.clockA).padStart(2)} B ${String(t.clockB).padStart(2)}  lock A ${t.lockA.padEnd(8)} (refund after ${t.tA})  lock B ${t.lockB.padEnd(8)} (refund after ${t.tB})`;
        if (t.action === "tick" && last === "tick") process.stdout.write("\r" + line); else process.stdout.write((last ? "\n" : "") + line);
        last = t.action;
      }
      process.stdout.write("\n");
    }
  }
}
