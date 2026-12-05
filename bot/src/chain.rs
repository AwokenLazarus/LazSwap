//! Reading a chain through block explorers that speak the mempool.space API, and not trusting
//! any one of them: a fact counts when `quorum` explorers agree on it. The one thing taken from
//! a single explorer is a transaction's bytes where the bytes prove the point themselves (a
//! spend of a given output, judged by its signatures). The bot's copy of `web/chain.mjs`.

use bitcoin::consensus::encode::deserialize_hex;
use bitcoin::{ScriptBuf, Transaction, Txid};
use lazswap_taker::protocol2::{classify_spend, SpendKind};
use lazswap_taker::sign::Chain as Coin;
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

pub const XBT_EXPLORERS: [&str; 3] = ["https://mempool.lazarus-xbt.xyz", "https://mempool.guide", "https://mempool.kilombino.com"];
/// How many spends of one output one explorer's address history may put forward.
pub const HISTORY_PER_EXPLORER: usize = 6;

pub const BTC_EXPLORERS: [&str; 3] = ["https://mempool.space", "https://blockstream.info", "https://mempool.emzy.de"];

#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    /// The explorers could not be made to agree: not an answer, a reason to try again.
    NoQuorum(String),
    Bad(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::NoQuorum(s) => write!(f, "explorers do not agree: {s}"),
            Error::Bad(s) => f.write_str(s),
        }
    }
}

impl std::error::Error for Error {}

/// The network, behind a trait so that tests can stand in for it.
pub trait Http: Send + Sync {
    /// `Ok(None)` for a 404, which is an answer; `Err` for anything else that is not a 2xx.
    fn get(&self, url: &str) -> Result<Option<String>, String>;
    /// The reply's body, or `Err` with it for anything that is not a 2xx.
    fn post(&self, url: &str, body: &str) -> Result<String, String>;
}

pub struct Ureq(ureq::Agent);

impl Ureq {
    pub fn new(timeout: Duration) -> Self {
        Ureq(ureq::AgentBuilder::new().timeout(timeout).user_agent("lazswap-bot/1").build())
    }
}

impl Http for Ureq {
    fn get(&self, url: &str) -> Result<Option<String>, String> {
        match self.0.get(url).call() {
            Ok(r) => r.into_string().map(Some).map_err(|e| e.to_string()),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(e) => Err(format!("{url}: {e}")),
        }
    }
    fn post(&self, url: &str, body: &str) -> Result<String, String> {
        match self.0.post(url).send_string(body) {
            Ok(r) => r.into_string().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(_, r)) => Err(r.into_string().unwrap_or_default()),
            Err(e) => Err(e.to_string()),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tip {
    pub height: u64,
    pub time: u64,
    pub mediantime: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SeenTx {
    pub txid: Txid,
    pub tx: Transaction,
    /// 0 for a transaction not agreed to be in a block.
    pub confirmations: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Utxo {
    pub txid: Txid,
    pub vout: u32,
    pub value: u64,
    pub confirmed: bool,
}

#[derive(Debug, Clone)]
pub struct Spends {
    /// `Some(true)` when a quorum says unspent, `Some(false)` when a quorum says spent.
    pub unspent: Option<bool>,
    /// Every transaction any explorer offers as the spend whose bytes at least spend the output.
    /// NOT yet proven: the caller judges each by its signatures ([`Chain::lock_spends`]).
    pub candidates: Vec<(Txid, Transaction)>,
}

#[derive(Debug, Clone)]
pub struct Broadcast {
    pub accepted: usize,
    pub errors: Vec<String>,
}

/// A lock as the bot knows it: its transaction and output, its witness script and its keys.
#[derive(Debug, Clone)]
pub struct Lock {
    pub tx: Transaction,
    pub vout: u32,
    pub address: String,
    pub script: ScriptBuf,
    pub kt: [u8; 33],
    pub ks: [u8; 33],
    pub owner: [u8; 33],
}

#[derive(Debug, Clone, Default)]
pub struct LockSpends {
    pub unspent: Option<bool>,
    pub claim: Option<SeenTx>,
    pub refund: Option<SeenTx>,
}

pub struct Chain {
    pub coin: Coin,
    bases: Vec<String>,
    quorum: usize,
    http: Arc<dyn Http>,
}

fn txid_ok(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}

impl Chain {
    pub fn new<S: AsRef<str>>(coin: Coin, bases: &[S], http: Arc<dyn Http>) -> Self {
        Chain { coin, bases: bases.iter().map(|b| b.as_ref().trim_end_matches('/').to_string()).collect(), quorum: bases.len().min(2), http }
    }

    /// Every explorer at once; the answers of those that replied (a 404 is an answer: None).
    fn all(&self, path: &str) -> Vec<Option<String>> {
        std::thread::scope(|s| {
            let jobs: Vec<_> = self.bases.iter().map(|b| s.spawn(move || self.http.get(&format!("{b}/api{path}")))).collect();
            jobs.into_iter().filter_map(|j| j.join().ok().and_then(Result::ok)).map(|v| v.map(|t| t.trim().to_string())).collect()
        })
    }

    /// The answer `quorum` explorers agree on, compared through `key`; the first such answer is
    /// the one kept, so every part that matters must be in the key.
    fn agreed(&self, path: &str, key: impl Fn(&Option<String>) -> String) -> Result<Option<String>, Error> {
        let answers = self.all(path);
        let mut counts: BTreeMap<String, (usize, Option<String>)> = BTreeMap::new();
        for a in &answers {
            counts.entry(key(a)).and_modify(|c| c.0 += 1).or_insert((1, a.clone()));
        }
        match counts.into_values().max_by_key(|c| c.0) {
            Some((n, v)) if n >= self.quorum => Ok(v),
            _ => Err(Error::NoQuorum(format!("{path} ({} answered)", answers.len()))),
        }
    }

    fn json(text: &Option<String>) -> Value {
        text.as_deref().and_then(|t| serde_json::from_str(t).ok()).unwrap_or(Value::Null)
    }

    /// Height and time of the chain's latest block: the highest block a quorum has reached.
    pub fn tip(&self) -> Result<Tip, Error> {
        let mut heights: Vec<u64> = self.all("/blocks/tip/height").into_iter().flatten().filter_map(|h| h.parse().ok()).collect();
        heights.sort_unstable_by(|a, b| b.cmp(a));
        let height = *heights.get(self.quorum - 1).ok_or_else(|| Error::NoQuorum("explorers do not answer".into()))?;
        let hash = self.agreed(&format!("/block-height/{height}"), |v| v.clone().unwrap_or_default())?.ok_or_else(|| Error::NoQuorum("no block at the tip".into()))?;
        let block = Self::json(&self.agreed(&format!("/block/{hash}"), |v| {
            let b = Self::json(v);
            format!("{}/{}/{}", b["id"], b["timestamp"], b["mediantime"])
        })?);
        match (block["timestamp"].as_u64(), block["mediantime"].as_u64()) {
            (Some(time), Some(mediantime)) => Ok(Tip { height, time, mediantime }),
            _ => Err(Error::NoQuorum("explorers gave no block time".into())),
        }
    }

    /// A transaction and where it stands: `None` when a quorum says there is no such
    /// transaction; `Err(NoQuorum)` when they cannot be made to agree.
    pub fn tx(&self, txid: &Txid) -> Result<Option<SeenTx>, Error> {
        let Some(hex) = self.agreed(&format!("/tx/{txid}/hex"), |v| v.clone().unwrap_or_default())? else { return Ok(None) };
        let tx: Transaction = deserialize_hex(&hex).map_err(|e| Error::Bad(format!("{txid}: {e}")))?;
        if tx.compute_txid() != *txid {
            return Err(Error::Bad(format!("{txid}: the explorers' bytes are another transaction")));
        }
        let status = self
            .agreed(&format!("/tx/{txid}/status"), |v| {
                let s = Self::json(v);
                format!("{}/{}/{}", s["confirmed"], s["block_hash"], s["block_height"])
            })
            .map(|v| Self::json(&v))
            .unwrap_or(Value::Null);
        let mut confirmations = 0;
        if status["confirmed"] == Value::Bool(true) {
            if let Some(h) = status["block_height"].as_u64() {
                confirmations = (self.tip()?.height + 1).saturating_sub(h);
            }
        }
        Ok(Some(SeenTx { txid: *txid, tx, confirmations }))
    }

    /// Coins at an address, as a quorum reports them.
    pub fn utxos(&self, address: &str) -> Result<Vec<Utxo>, Error> {
        let key = |v: &Option<String>| {
            let mut ids: Vec<String> = Self::json(v).as_array().into_iter().flatten().map(|u| format!("{}:{}:{}:{}", u["txid"], u["vout"], u["value"], u["status"]["confirmed"])).collect();
            ids.sort();
            ids.join(",")
        };
        let list = Self::json(&self.agreed(&format!("/address/{address}/utxo"), key)?);
        let mut out = Vec::new();
        for u in list.as_array().into_iter().flatten() {
            let (Some(txid), Some(vout), Some(value)) = (u["txid"].as_str().and_then(|t| t.parse().ok()), u["vout"].as_u64(), u["value"].as_u64()) else {
                return Err(Error::Bad("an explorer listed a coin it could not describe".into()));
            };
            out.push(Utxo { txid, vout: vout as u32, value, confirmed: u["status"]["confirmed"] == Value::Bool(true) });
        }
        Ok(out)
    }

    /// What the explorers show about output `vout` of `txid` being spent. What explorers say
    /// spent the output comes first, and every one is judged (each explorer names at most one);
    /// address history comes after, at most [`HISTORY_PER_EXPLORER`] from each explorer, so that
    /// one explorer's made-up history cannot push out what the others name (audit 2026-12-02,
    /// C2). A candidate's bytes are asked first of an explorer that named it: they prove
    /// themselves, so one copy is enough.
    pub fn spends(&self, txid: &Txid, vout: u32, address: Option<&str>) -> Spends {
        let per_base = |path: String| -> Vec<(usize, Option<String>)> {
            std::thread::scope(|s| {
                let jobs: Vec<_> = self.bases.iter().enumerate().map(|(i, b)| { let path = &path; s.spawn(move || (i, self.http.get(&format!("{b}/api{path}")))) }).collect();
                jobs.into_iter().filter_map(|j| j.join().ok()).filter_map(|(i, r)| r.ok().map(|v| (i, v))).collect()
            })
        };
        let mut named: Vec<(String, Vec<usize>)> = Vec::new();
        let mut add = |id: &str, base: usize| {
            if !txid_ok(id) {
                return;
            }
            match named.iter_mut().find(|(n, _)| n == id) {
                Some((_, by)) => by.push(base),
                None => named.push((id.to_string(), vec![base])),
            }
        };
        let mut entries: Vec<Value> = Vec::new();
        for (base, answer) in per_base(format!("/tx/{txid}/outspends")) {
            let e = Self::json(&answer)[vout as usize].clone();
            if e["spent"].is_boolean() {
                if let Some(id) = e["txid"].as_str() {
                    add(id, base);
                }
                entries.push(e);
            }
        }
        let no = entries.iter().filter(|e| e["spent"] == Value::Bool(false)).count();
        let yes = entries.len() - no;
        if let Some(address) = address {
            for (base, list) in per_base(format!("/address/{address}/txs")) {
                let mut n = 0;
                for t in Self::json(&list).as_array().into_iter().flatten() {
                    if n >= HISTORY_PER_EXPLORER {
                        break;
                    }
                    let spends_it = t["vin"].as_array().is_some_and(|vin| vin.iter().any(|i| i["txid"].as_str() == Some(&txid.to_string()) && i["vout"].as_u64() == Some(vout as u64)));
                    if let (true, Some(id)) = (spends_it, t["txid"].as_str().filter(|t| txid_ok(t))) {
                        add(id, base);
                        n += 1;
                    }
                }
            }
        }
        let mut candidates: Vec<(Txid, Transaction)> = Vec::new();
        for (id, by) in &named {
            let order: Vec<usize> = by.iter().copied().chain((0..self.bases.len()).filter(|i| !by.contains(i))).collect();
            for i in order {
                let Ok(Some(hex)) = self.http.get(&format!("{}/api/tx/{id}/hex", self.bases[i])) else { continue };
                let hex = hex.trim();
                if hex.len() >= 20_000 {
                    continue;
                }
                let Ok(tx) = deserialize_hex::<Transaction>(hex) else { continue };
                if tx.input.iter().any(|inp| inp.previous_output.txid == *txid && inp.previous_output.vout == vout) {
                    let real = tx.compute_txid();
                    if !candidates.iter().any(|(t, _)| *t == real) {
                        candidates.push((real, tx));
                    }
                    break;
                }
            }
        }
        let unspent = if no >= self.quorum { Some(true) } else if yes >= self.quorum { Some(false) } else { None };
        Spends { unspent, candidates }
    }

    /// Sends a transaction to every explorer. "Already known" counts as taken.
    pub fn broadcast(&self, tx: &Transaction) -> Broadcast {
        let hex = bitcoin::consensus::encode::serialize_hex(tx);
        let results: Vec<Result<(), String>> = std::thread::scope(|s| {
            let jobs: Vec<_> = self
                .bases
                .iter()
                .map(|b| {
                    let hex = &hex;
                    s.spawn(move || match self.http.post(&format!("{b}/api/tx"), hex) {
                        Ok(_) => Ok(()),
                        Err(text) if text.to_lowercase().contains("already") => Ok(()),
                        Err(text) => Err(text.chars().take(200).collect()),
                    })
                })
                .collect();
            jobs.into_iter().map(|j| j.join().unwrap_or_else(|_| Err("panicked".into()))).collect()
        });
        Broadcast { accepted: results.iter().filter(|r| r.is_ok()).count(), errors: results.into_iter().filter_map(Result::err).collect() }
    }

    /// Sats per 1000 vbytes to be in one of the next blocks: the median of what a quorum reports,
    /// so that one explorer cannot push it either way.
    pub fn fee_rate(&self) -> Result<u64, Error> {
        let mut rates: Vec<f64> = std::thread::scope(|s| {
            let jobs: Vec<_> = self
                .bases
                .iter()
                .map(|b| {
                    s.spawn(move || -> Option<f64> {
                        let v1 = Self::json(&self.http.get(&format!("{b}/api/v1/fees/recommended")).ok().flatten());
                        if let Some(f) = v1["fastestFee"].as_f64().filter(|f| *f > 0.0) {
                            return Some(f);
                        }
                        let est = Self::json(&self.http.get(&format!("{b}/api/fee-estimates")).ok().flatten());
                        est["2"].as_f64().or(est["1"].as_f64()).filter(|f| *f > 0.0)
                    })
                })
                .collect();
            jobs.into_iter().filter_map(|j| j.join().ok().flatten()).filter(|f| f.is_finite()).collect()
        });
        if rates.len() < self.quorum {
            return Err(Error::NoQuorum("no fee estimate".into()));
        }
        rates.sort_by(f64::total_cmp);
        // With only two answers there is no middle: the higher, but never over three times the
        // lower (deep review, 2026-12-05: the lower was taken, so with one explorer down, one that
        // saw no backlog set the rate swaps were signed at).
        let rate = if rates.len() == 2 { rates[1].min(rates[0] * 3.0) } else { rates[(rates.len() - 1) / 2] };
        Ok((rate * 1000.0).ceil() as u64)
    }

    /// The fee for the bot's own wallet transactions (reshaping its coins, a batch to the exchange):
    /// the highest estimate the explorers give, but never above three times the median. One
    /// explorer that sees no backlog cannot leave these stuck for hours (2026-12-05: one said 1
    /// sat/vB while blocks cleared at 11), and one that lies high cannot push them past 3x.
    pub fn fee_rate_own(&self) -> Result<u64, Error> {
        let mut rates: Vec<f64> = std::thread::scope(|s| {
            let jobs: Vec<_> = self
                .bases
                .iter()
                .map(|b| {
                    s.spawn(move || -> Option<f64> {
                        let v1 = Self::json(&self.http.get(&format!("{b}/api/v1/fees/recommended")).ok().flatten());
                        if let Some(f) = v1["fastestFee"].as_f64().filter(|f| *f > 0.0) {
                            return Some(f);
                        }
                        let est = Self::json(&self.http.get(&format!("{b}/api/fee-estimates")).ok().flatten());
                        est["2"].as_f64().or(est["1"].as_f64()).filter(|f| *f > 0.0)
                    })
                })
                .collect();
            jobs.into_iter().filter_map(|j| j.join().ok().flatten()).filter(|f| f.is_finite()).collect()
        });
        if rates.len() < self.quorum {
            return Err(Error::NoQuorum("no fee estimate".into()));
        }
        rates.sort_by(f64::total_cmp);
        let median = rates[(rates.len() - 1) / 2];
        let high = rates[rates.len() - 1].min(median * 3.0);
        Ok((high * 1000.0).ceil() as u64)
    }

    /// How a lock has been spent, if it has, judged by signatures. A candidate that is neither a
    /// real claim nor a real refund is ignored: nothing an explorer makes up can stand in for a
    /// spend, or hide one that another explorer shows.
    pub fn lock_spends(&self, lock: &Lock) -> LockSpends {
        let txid = lock.tx.compute_txid();
        let seen = self.spends(&txid, lock.vout, Some(&lock.address));
        let mut out = LockSpends { unspent: seen.unspent, ..Default::default() };
        for (id, tx) in seen.candidates {
            let Ok(kind) = classify_spend(self.coin, &lock.tx, &lock.script, &lock.kt, &lock.ks, &lock.owner, &tx) else { continue };
            let confirmations = self.tx(&id).ok().flatten().map_or(0, |t| t.confirmations);
            let slot = if kind == SpendKind::Claim { &mut out.claim } else { &mut out.refund };
            if slot.as_ref().is_none_or(|s| s.confirmations < confirmations) {
                *slot = Some(SeenTx { txid: id, tx, confirmations });
            }
        }
        out
    }

    /// Sees to the seller's payout, given every rung of the ladder (lowest fee first). If one is
    /// confirmed, reports it and sends nothing; otherwise sends the rung that is due.
    pub fn pay_out(&self, ladder: &[Transaction], first_sent: u64, now: u64, refund_time: u64) -> Result<Paid, Error> {
        self.pay_out_at(ladder, first_sent, now, refund_time, BUMP_AFTER, BUMP_ALL_BEFORE)
    }

    /// The same with other waits: a buyer's claim has hours, not a day.
    pub fn pay_out_at(&self, ladder: &[Transaction], first_sent: u64, now: u64, refund_time: u64, after: u64, all_before: u64) -> Result<Paid, Error> {
        if ladder.is_empty() {
            return Err(Error::Bad("no payout to send".into()));
        }
        let mut best: Option<(usize, u64)> = None;
        for (n, t) in ladder.iter().enumerate() {
            let c = self.tx(&t.compute_txid()).ok().flatten().map_or(0, |s| s.confirmations);
            if c > 0 && best.is_none_or(|(_, b)| c > b) {
                best = Some((n, c));
            }
        }
        if let Some((step, confirmations)) = best {
            return Ok(Paid { txid: ladder[step].compute_txid(), confirmations, step, sent: None });
        }
        // The rung that is due by the clock. If every explorer refuses it for its fee (a full
        // mempool takes nothing under its floor), the next one up is tried at once, as the page
        // and the watchtower do (deep review, 2026-12-05). Explorers that cannot be reached at
        // all are no reason to pay more.
        let mut step = ladder_step_at(ladder.len(), now.saturating_sub(first_sent), refund_time.saturating_sub(now), after, all_before);
        let mut sent = self.broadcast(&ladder[step]);
        while sent.accepted == 0 && step + 1 < ladder.len() && sent.errors.iter().any(|e| e.to_lowercase().contains("fee")) {
            step += 1;
            sent = self.broadcast(&ladder[step]);
        }
        Ok(Paid { txid: ladder[step].compute_txid(), confirmations: 0, step, sent: Some(sent) })
    }
}

#[derive(Debug, Clone)]
pub struct Paid {
    pub txid: Txid,
    pub confirmations: u64,
    pub step: usize,
    pub sent: Option<Broadcast>,
}

/// An unconfirmed payout is replaced by the next one up after this long, and with less than
/// [`BUMP_ALL_BEFORE`] left before the buyer's refund time the highest goes out at once.
pub const BUMP_AFTER: u64 = 2 * 3600;
pub const BUMP_ALL_BEFORE: u64 = 6 * 3600;

pub fn ladder_step(steps: usize, waited: u64, left: u64) -> usize {
    ladder_step_at(steps, waited, left, BUMP_AFTER, BUMP_ALL_BEFORE)
}

/// For a buyer's claim (web/chain.mjs CLAIM_BUMP_*).
pub const CLAIM_BUMP_AFTER: u64 = 30 * 60;
pub const CLAIM_BUMP_ALL_BEFORE: u64 = 2 * 3600;

fn ladder_step_at(steps: usize, waited: u64, left: u64, after: u64, all_before: u64) -> usize {
    if left < all_before {
        return steps - 1;
    }
    ((waited / after) as usize).min(steps - 1)
}
