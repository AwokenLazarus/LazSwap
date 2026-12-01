// The two races of timing.qnt at finer resolutions than an hour: every reachable state, for
// R ticks per hour. For each resolution it finds, by search, the longest confirmation delay
// that is still safe, and prints it beside the bound the inequalities in README.md give:
//   claim:  D <= MARGIN - SKEW
//   payout: D <= (TA - TB) - SKEW, less the one tick the model's seller takes to notice its refund is due.
//   node timing-fine.mjs [R ...]        default: 1 2 4 6  (60, 30, 15 and 10 minutes)
const HOURS = { TB: 12, TA: 30, END: 34, MARGIN: 3 };
const ALL = process.argv.includes("--all-clocks");

function next(c, s) {
  const out = [], to = (change) => out.push({ ...s, ...change });
  const clockA = s.time + s.aheadA, clockB = s.time + s.aheadB;
  const bOpen = !s.claimed && !s.refundedB, aOpen = !s.paid && !s.refundedA;
  const urgent = (c.HONEST_S && bOpen && clockB > c.TB && s.claimAt < 0) || (c.HONEST_T && aOpen && clockA > c.TA && s.claimAt < 0)
    || (s.claimAt >= 0 && aOpen && s.payoutAt < 0) || (s.claimAt >= 0 && bOpen && s.time - s.claimAt >= c.DELAY_B) || (s.payoutAt >= 0 && aOpen && s.time - s.payoutAt >= c.DELAY_A);
  // The adversary's choices of clock: every value (--all-clocks), or only the extremes (ahead by
  // the most, by nothing, or as it was), which is all that matters since a refund becomes valid
  // sooner the further ahead a clock is and never becomes invalid again. The two are compared
  // at the coarser resolutions; the finer ones use the extremes.
  const choices = (cur) => (ALL ? Array.from({ length: c.SKEW + 1 }, (_, i) => i) : [...new Set([0, c.SKEW, cur])]);
  if (s.time < c.END && !urgent) for (const a of choices(s.aheadA)) for (const b of choices(s.aheadB)) if (s.time + 1 + a >= clockA && s.time + 1 + b >= clockB) to({ time: s.time + 1, aheadA: a, aheadB: b });
  if (bOpen && s.claimAt < 0 && ((c.HONEST_T && s.time + c.MARGIN <= c.TB) || !c.HONEST_T)) to({ claimAt: s.time });
  if (s.claimAt >= 0 && bOpen) to({ claimed: true });
  if (bOpen && clockB > c.TB && ((c.HONEST_S && s.claimAt < 0) || !c.HONEST_S)) to({ refundedB: true });
  if (s.claimAt >= 0 && aOpen && s.payoutAt < 0) to({ payoutAt: s.time });
  if (s.payoutAt >= 0 && aOpen) to({ paid: true });
  if (aOpen && clockA > c.TA && ((c.HONEST_T && s.claimAt < 0) || !c.HONEST_T)) to({ refundedA: true });
  return out;
}
const safe = (c, s) => (!c.HONEST_T || !(s.claimAt >= 0 && s.refundedB)) && (!c.HONEST_S || !(s.claimed && s.refundedA));

function explore(c) {
  const key = (s) => `${s.time},${s.aheadA},${s.aheadB},${s.claimAt},${+s.claimed},${+s.refundedB},${s.payoutAt},${+s.paid},${+s.refundedA}`;
  const start = { time: 0, aheadA: 0, aheadB: 0, claimAt: -1, claimed: false, refundedB: false, payoutAt: -1, paid: false, refundedA: false };
  const seen = new Set([key(start)]);
  let frontier = [start];
  while (frontier.length) {
    const nf = [];
    for (const s of frontier) {
      if (!safe(c, s)) return { loss: true, states: seen.size };
      for (const t of next(c, s)) { const k = key(t); if (!seen.has(k)) { seen.add(k); nf.push(t); } }
    }
    frontier = nf;
  }
  return { loss: false, states: seen.size };
}

// The largest delay (in ticks) with no loss reachable, by bisection between a safe and an unsafe value.
function boundary(base, field, hi) {
  let lo = 0, states = 0;
  while (hi - lo > 1) {
    const mid = (lo + hi) >> 1, r = explore({ ...base, [field]: mid });
    states = Math.max(states, r.states);
    if (r.loss) hi = mid; else lo = mid;
  }
  return { safe: lo, states };
}

const Rs = process.argv.slice(2).map(Number).filter(Boolean);
for (const R of Rs.length ? Rs : [1, 2, 4, 6]) {
  const K = Object.fromEntries(Object.entries(HOURS).map(([k, v]) => [k, v * R]));
  const min = (ticks) => `${(ticks * 60) / R} min`;
  for (const skewH of [0, 2]) {
    const SKEW = skewH * R;
    const t = boundary({ ...K, SKEW, HONEST_T: true, HONEST_S: false, DELAY_A: 1 }, "DELAY_B", K.MARGIN + 2);
    const s = boundary({ ...K, SKEW, HONEST_T: false, HONEST_S: true, DELAY_B: 1 }, "DELAY_A", K.TA - K.TB + 2);
    console.log(`${String(60 / R).padStart(2)}-minute ticks, clocks ${skewH} h ahead: claim safe up to ${min(t.safe)} (bound ${min(K.MARGIN - SKEW)}); payout safe up to ${min(s.safe)} (bound ${min(K.TA - K.TB - SKEW)} less one tick = ${min(K.TA - K.TB - SKEW - 1)})   [largest run ${Math.max(t.states, s.states)} states]`);
  }
}
