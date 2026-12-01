// Every reachable state of timing.qnt, breadth first: a transcription of its actions, for the
// same reason as explore.mjs (the simulator samples, and misses narrow schedules).
//   node timing.mjs
const TB = 12, TA = 30, END = 40;
export const CONFIGS = {
  taker_skew2_delay0:   { HONEST_T: true,  HONEST_S: false, MARGIN: 3, SKEW: 2, DELAY_B: 0,  DELAY_A: 1 },
  taker_skew2_delay1:   { HONEST_T: true,  HONEST_S: false, MARGIN: 3, SKEW: 2, DELAY_B: 1,  DELAY_A: 1 },
  taker_skew2_delay2:   { HONEST_T: true,  HONEST_S: false, MARGIN: 3, SKEW: 2, DELAY_B: 2,  DELAY_A: 1 },
  taker_skew0_delay2:   { HONEST_T: true,  HONEST_S: false, MARGIN: 3, SKEW: 0, DELAY_B: 2,  DELAY_A: 1 },
  taker_skew0_delay3:   { HONEST_T: true,  HONEST_S: false, MARGIN: 3, SKEW: 0, DELAY_B: 3,  DELAY_A: 1 },
  taker_margin2_skew2:  { HONEST_T: true,  HONEST_S: false, MARGIN: 2, SKEW: 2, DELAY_B: 0,  DELAY_A: 1 },
  seller_skew2_delay15: { HONEST_T: false, HONEST_S: true,  MARGIN: 3, SKEW: 2, DELAY_B: 1,  DELAY_A: 15 },
  seller_skew2_delay16: { HONEST_T: false, HONEST_S: true,  MARGIN: 3, SKEW: 2, DELAY_B: 1,  DELAY_A: 16 },
  seller_skew2_delay17: { HONEST_T: false, HONEST_S: true,  MARGIN: 3, SKEW: 2, DELAY_B: 1,  DELAY_A: 17 },
  seller_skew0_delay17: { HONEST_T: false, HONEST_S: true,  MARGIN: 3, SKEW: 0, DELAY_B: 1,  DELAY_A: 17 },
  seller_skew0_delay18: { HONEST_T: false, HONEST_S: true,  MARGIN: 3, SKEW: 0, DELAY_B: 1,  DELAY_A: 18 },
};
const init = () => ({ time: 0, aheadA: 0, aheadB: 0, claimAt: -1, claimed: false, refundedB: false, payoutAt: -1, paid: false, refundedA: false });

function next(c, s) {
  const out = [], to = (name, change) => out.push([name, { ...s, ...change }]);
  const clockA = s.time + s.aheadA, clockB = s.time + s.aheadB;
  const bOpen = !s.claimed && !s.refundedB, aOpen = !s.paid && !s.refundedA;
  const urgent = (c.HONEST_S && bOpen && clockB > TB && s.claimAt < 0) || (c.HONEST_T && aOpen && clockA > TA && s.claimAt < 0)
    || (s.claimAt >= 0 && aOpen && s.payoutAt < 0) || (s.claimAt >= 0 && bOpen && s.time - s.claimAt >= c.DELAY_B) || (s.payoutAt >= 0 && aOpen && s.time - s.payoutAt >= c.DELAY_A);
  if (s.time < END && !urgent) for (let a = 0; a <= c.SKEW; a++) for (let b = 0; b <= c.SKEW; b++) if (s.time + 1 + a >= clockA && s.time + 1 + b >= clockB) to("tick", { time: s.time + 1, aheadA: a, aheadB: b });
  if (bOpen && s.claimAt < 0 && ((c.HONEST_T && s.time + c.MARGIN <= TB) || !c.HONEST_T)) to("takerClaims", { claimAt: s.time });
  if (s.claimAt >= 0 && bOpen) to("claimConfirms", { claimed: true });
  if (bOpen && clockB > TB && ((c.HONEST_S && s.claimAt < 0) || !c.HONEST_S)) to("sellerRefunds", { refundedB: true });
  if (s.claimAt >= 0 && aOpen && s.payoutAt < 0) to("finisherPays", { payoutAt: s.time });
  if (s.payoutAt >= 0 && aOpen) to("payoutConfirms", { paid: true });
  if (aOpen && clockA > TA && ((c.HONEST_T && s.claimAt < 0) || !c.HONEST_T)) to("takerRefunds", { refundedA: true });
  return out;
}
const safe = (c, s) => (!c.HONEST_T || !(s.claimAt >= 0 && s.refundedB)) && (!c.HONEST_S || !(s.claimed && s.refundedA));

for (const [name, c] of Object.entries(CONFIGS)) {
  const key = (s) => Object.values(s).join(",");
  const start = init(), seen = new Map([[key(start), null]]);
  let frontier = [start], bad = null, done = false;
  while (frontier.length && !bad) {
    const nextFrontier = [];
    for (const s of frontier) {
      done ||= s.claimed && s.paid;
      if (!safe(c, s)) { bad = s; break; }
      for (const [n, t] of next(c, s)) { const k = key(t); if (!seen.has(k)) { seen.set(k, [key(s), n, t]); nextFrontier.push(t); } }
    }
    frontier = nextFrontier;
  }
  let trace = "";
  if (bad) {
    const steps = [];
    for (let k = key(bad); seen.get(k); k = seen.get(k)[0]) steps.unshift(seen.get(k));
    trace = "  " + steps.filter(([, n], i) => n !== "tick" || steps[i + 1]?.[1] !== "tick").map(([, n, t]) => `${n}@${t.time}h(clockA ${t.time + t.aheadA}, clockB ${t.time + t.aheadB})`).join(" -> ");
  }
  console.log(`${name.padEnd(21)} ${String(seen.size).padStart(7)} states  ${bad ? "LOSS" : `no loss reachable (completes: ${done})`}${trace}`);
}
