//! The seller's side of a swap, carried forward one step at a time: the bot's copy of the
//! seller half of `web/flow.mjs`, which has been reviewed three times. Kept in step with it
//! rule for rule:
//! - it saves what it learned before it acts, so a restart never loses a key or a signed refund;
//! - it concludes only what the chain proves: a failure to read the chain or the server is a
//!   reason to try again later, never a verdict;
//! - nothing that reveals a secret or spends a coin is sent without a fresh look at the time and
//!   at the coin it depends on.

use crate::chain::{self, Chain, Lock, SeenTx};
use crate::store::Store;
use bitcoin::{Address, Network, ScriptBuf, Transaction, Txid};
use lazswap_taker::protocol2::{self, Finisher, Listing, Locked, Seller, Take, Terms};
use lazswap_taker::sign::{self, Chain as Coin};
use lazswap_taker::wallet::{self, Utxo};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::str::FromStr;

/// A payout or a collection counts as final after this many confirmations.
pub const SETTLED: u64 = 2;
pub const MIN_FEE_RATE: u64 = 2000;
pub const MAX_FEE_RATE: u64 = 300_000;
/// The swap's own transactions are about this large; their fee may not eat more than a tenth of
/// the coin they move.
const SWAP_TX_VBYTES: u64 = 200;
const CLAIM_MARGIN: u64 = protocol2::CLAIM_MARGIN_SECS as u64;
/// How long a paid listing waits for mining fees to come back down before the buyer is declined.
const FEE_WAIT: u64 = 3 * 3600;
/// A transaction of the bot's spends at most this many coins, and none below the dust limit.
pub const MAX_INPUTS: usize = 20;
/// A void sweep unconfirmed this long, with fees risen, is replaced at a higher rate.
pub const VOID_BUMP_AFTER: u64 = 2 * 3600;

/// A void sweep may pay at most 1/this of the coins it sweeps in fee (5%).
pub const VOID_MAX_FEE_SHARE_DIV: u64 = 20;

/// See [`Record::void_action`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VoidAction {
    /// Send a (new or higher-fee) sweep at this rate (sat/kvB).
    Sweep(u64),
    /// An earlier sweep is on its way: send it again and wait.
    Wait,
    /// Stop for a person, with the reason.
    ManualCheck(String),
}

#[derive(Debug)]
pub enum Error {
    /// Try again later: the chain or the server could not be read, or did not answer.
    Retry(String),
    /// Something the bot must not carry on past without a person: a local fault.
    Stop(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            Error::Retry(s) => write!(f, "retry: {s}"),
            Error::Stop(s) => write!(f, "stop: {s}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<chain::Error> for Error {
    fn from(e: chain::Error) -> Self {
        Error::Retry(e.to_string())
    }
}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Stop(format!("the record store: {e}"))
    }
}

/// The LazSwap server.
pub trait Api {
    fn call(&self, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> Result<Value, ApiError>;
}

#[derive(Debug, Clone)]
pub struct ApiError {
    /// None when the server could not be reached at all.
    pub status: Option<u16>,
    pub message: String,
}

impl From<ApiError> for Error {
    fn from(e: ApiError) -> Self {
        Error::Retry(format!("server: {} {}", e.status.map_or("-".into(), |s| s.to_string()), e.message))
    }
}

pub struct HttpApi {
    agent: ureq::Agent,
    base: String,
    operator: Option<String>,
}

impl HttpApi {
    pub fn new(base: &str, operator: Option<String>, timeout: std::time::Duration) -> Self {
        HttpApi { agent: ureq::AgentBuilder::new().timeout(timeout).user_agent("lazswap-bot/1").build(), base: base.trim_end_matches('/').into(), operator }
    }
}

impl Api for HttpApi {
    fn call(&self, method: &str, path: &str, body: Option<Value>, token: Option<&str>) -> Result<Value, ApiError> {
        let mut req = self.agent.request(method, &format!("{}{path}", self.base));
        if let Some(t) = token {
            req = req.set("x-lazswap-token", t);
        }
        if let Some(o) = &self.operator {
            req = req.set("x-lazswap-operator", o);
        }
        let res = match body {
            Some(b) => req.send_json(b),
            None => req.call(),
        };
        match res {
            Ok(r) => r.into_json().map_err(|e| ApiError { status: None, message: e.to_string() }),
            Err(ureq::Error::Status(status, r)) => {
                let v: Value = r.into_json().unwrap_or(Value::Null);
                Err(ApiError { status: Some(status), message: v["error"].as_str().unwrap_or("").to_string() })
            }
            Err(e) => Err(ApiError { status: None, message: e.to_string() }),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    Listed,
    Taken,
    Locking,
    Locked,
    Done,
    Refunded,
    Cancelled,
    Expired,
    /// The buyer collected the bot's coins and took its own payment back as well: the end, and a
    /// loss in the ledger (deep review, 2026-12-05: such a record stayed `Locked` for good).
    Lost,
}

impl Phase {
    pub fn is_final(self) -> bool {
        matches!(self, Phase::Done | Phase::Refunded | Phase::Cancelled | Phase::Expired | Phase::Lost)
    }
}

/// One listing and the swap that follows it, as the bot keeps it. Holds keys: the store is the
/// bot's alone.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub created: u64,
    pub updated: u64,
    pub token: String,
    pub terms: Terms,
    pub seller: Seller,
    pub listing: Listing,
    #[serde(with = "hex32")]
    pub deposit_key: [u8; 32],
    pub deposit_address: String,
    pub deposit_sats: u64,
    pub funded: bool,
    pub phase: Phase,
    pub note: String,
    /// The deposit's real coins, the largest confirmed ones, as last seen.
    #[serde(default)]
    pub coins: Vec<Utxo>,
    pub lock_a_txid: Option<Txid>,
    /// The buyer's refund time: the payout must be confirmed before it.
    pub pay_deadline: Option<u32>,
    pub lock_b_tx: Option<Transaction>,
    pub lock_b_vout: Option<u32>,
    pub refund_tx: Option<Transaction>,
    pub refund_time: Option<u32>,
    pub finisher: Option<Finisher>,
    pub locked: Option<Locked>,
    #[serde(default)]
    pub reported: bool,
    pub report_error: Option<String>,
    pub payout_first_sent: Option<u64>,
    pub payout_txid: Option<Txid>,
    pub withdraw_txid: Option<Txid>,
    /// When the bot first saw that a buyer had paid: the daily volume counts from here.
    #[serde(default)]
    pub paid_at: Option<u64>,
    /// The lock was never seen on chain in time: the deposit is being swept back to the refund
    /// address, which voids the signed lock (it spends the same coins).
    #[serde(default)]
    pub void_txid: Option<Txid>,
    /// Every void sweep ever sent (they spend the same coins, so at most one confirms), and the
    /// newest, to send again while none is seen.
    #[serde(default)]
    pub void_txids: Vec<Txid>,
    #[serde(default)]
    pub void_tx: Option<Transaction>,
    /// The rate the refund was last signed again at, if it was (deep review, 2026-12-05).
    #[serde(default)]
    pub refund_bumped_rate: Option<u64>,
    /// The fee rate of the newest void sweep, and when it was last sent: a sweep left
    /// unconfirmed too long is replaced at a higher rate (review 3, R1).
    #[serde(default)]
    pub void_rate: u64,
    #[serde(default)]
    pub void_sent: u64,
    /// The void sweep that confirmed, once one has.
    #[serde(default)]
    pub void_confirmed: Option<Txid>,
    /// Every buyer payment this listing has seen (lock A txid, when first seen): the day's
    /// volume counts each one at its own time (review 3, R2).
    #[serde(default)]
    pub payments: Vec<(Txid, u64)>,
    /// When the bot signed its lock: the moment its side of the trade was committed.
    #[serde(default)]
    pub locked_at: Option<u64>,
    /// Buyer payments whose txid the bot never read (the take was unreadable, rejected before
    /// reading, or gone): their first-seen time, so they still count (conditions check, R2).
    #[serde(default)]
    pub unknown_paid: Vec<u64>,
    /// The wallet coins set aside for this listing when it was made: what its lock spends, and
    /// what nothing else may (review 7, R7-2).
    #[serde(default)]
    pub alloc: Vec<(Txid, u32)>,
}

/// How a listing is made, beyond its terms.
#[derive(Debug, Clone, Default)]
pub struct ListOpts {
    /// Its life on the board, in seconds (the server's `ttl`).
    pub ttl: Option<u64>,
    /// Fee rates of (chain A, chain B), as quoted and checked; today's if not given.
    pub fees: Option<(u64, u64)>,
    /// The wallet coins set aside for it.
    pub alloc: Vec<(Txid, u32)>,
}

mod hex32 {
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(v: &[u8; 32], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(v))
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 32], D::Error> {
        let s = String::deserialize(d)?;
        hex::decode(&s).ok().and_then(|v| v.try_into().ok()).ok_or_else(|| serde::de::Error::custom("32 bytes of hex"))
    }
}

pub fn random32() -> [u8; 32] {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the system's random source");
    b
}

pub(crate) fn sha256hex(text: &str) -> String {
    use bitcoin::hashes::{sha256, Hash};
    hex::encode(sha256::Hash::hash(text.as_bytes()).to_byte_array())
}

/// The largest coins first, until they add up to `need` or there are `max` of them; none below
/// the dust limit.
pub fn pick(coins: &[chain::Utxo], need: u64, max: usize) -> Vec<Utxo> {
    let mut sorted: Vec<&chain::Utxo> = coins.iter().filter(|u| u.value >= wallet::DUST).collect();
    sorted.sort_by(|x, y| y.value.cmp(&x.value).then(x.txid.cmp(&y.txid)).then(x.vout.cmp(&y.vout)));
    let (mut out, mut sum) = (Vec::new(), 0u64);
    for u in sorted {
        if out.len() >= max || sum >= need {
            break;
        }
        out.push(Utxo { txid: u.txid, vout: u.vout, value: u.value });
        sum += u.value;
    }
    out
}

/// A lock from a shared wallet spends at most this many coins: the quote budgets the lock's
/// mining fee for no more (price.rs: 350 vbytes = one input and two outputs, 153, plus three
/// further inputs of 68).
pub const MAX_LOCK_INPUTS: usize = 4;

/// The mining fee of a lock with `n` wallet inputs at `rate` (sat/kvB), as `wallet::pay` charges it.
pub fn lock_fee(n: usize, rate: u64) -> u64 {
    (rate * (153 + 68 * n.saturating_sub(1) as u64)).div_ceil(1000)
}

/// The coins a lock of `amount` would spend from `free` (confirmed coins nothing else has
/// claim to): the smallest single coin that covers the amount and its real fee, or failing that
/// the fewest of the largest, at most `MAX_LOCK_INPUTS`. None if they do not cover it, or if the
/// fee would be over a tenth of the amount. Used both before listing (so that nothing is listed
/// that could not be locked) and for the lock itself, so the two always agree (check 6, C8).
pub fn lock_selection(free: &[chain::Utxo], amount: u64, rate: u64) -> Option<Vec<Utxo>> {
    let usable: Vec<&chain::Utxo> = free.iter().filter(|u| u.confirmed && u.value >= wallet::DUST).collect();
    let as_utxo = |u: &chain::Utxo| Utxo { txid: u.txid, vout: u.vout, value: u.value };
    if lock_fee(1, rate) > amount / 10 {
        return None;
    }
    if let Some(one) = usable.iter().filter(|u| u.value >= amount + lock_fee(1, rate)).min_by_key(|u| (u.value, u.txid, u.vout)) {
        return Some(vec![as_utxo(one)]);
    }
    let mut largest = usable.clone();
    largest.sort_by(|x, y| y.value.cmp(&x.value).then(x.txid.cmp(&y.txid)).then(x.vout.cmp(&y.vout)));
    for n in 2..=MAX_LOCK_INPUTS.min(largest.len()) {
        let fee = lock_fee(n, rate);
        if fee > amount / 10 {
            return None;
        }
        if largest[..n].iter().map(|u| u.value).sum::<u64>() >= amount + fee {
            return Some(largest[..n].iter().map(|u| as_utxo(u)).collect());
        }
    }
    None
}

/// The coins set aside for a new listing: the lock's own selection, but never one that holds more
/// than twice what the listing needs. A larger coin would be tied up for the whole listing and leave
/// the other sizes with nothing; the wallet is split instead, so that each listing has a coin of
/// its own size (launch, 2026-12-03).
pub fn listing_selection(free: &[chain::Utxo], amount: u64, rate: u64) -> Option<Vec<Utxo>> {
    let chosen = lock_selection(free, amount, rate)?;
    let total: u64 = chosen.iter().map(|u| u.value).sum();
    (total <= 2 * (amount + lock_fee(chosen.len(), rate))).then_some(chosen)
}

/// Which of the sizes `wanted` (in ladder order) one payment of the wallet to itself can make a
/// coin for, from `free` sats, keeping `keep` for the fee and change: the longest such prefix.
pub fn shapeable(wanted: &[u64], free: u64, keep: u64) -> &[u64] {
    let mut sum = keep;
    let n = wanted.iter().take_while(|w| { sum += **w; sum <= free }).count();
    &wanted[..n]
}

/// What the other party sent fails a check that waiting will not change.
pub(crate) fn permanent(e: &protocol2::Error) -> bool {
    matches!(e, protocol2::Error::Refused(_) | protocol2::Error::TooLate(_) | protocol2::Error::Terms(_) | protocol2::Error::AlreadyLocked)
}

pub struct Bot<'a> {
    pub api: &'a dyn Api,
    pub btc: &'a Chain,
    pub xbt: &'a Chain,
    pub store: &'a Store,
    pub clock: &'a dyn Fn() -> u64,
    pub network: Network,
    /// Confirmations a lock needs before the other side acts on it.
    pub conf_btc: u64,
    pub conf_xbt: u64,
    /// The deposit is the bot's one wallet of that coin, shared by several listings (Mike,
    /// 2026-12-02: only the two backed-up wallets). A lock then spends only the coins its swap
    /// needs, never a coin another live lock of the bot's spends, and never falls back to
    /// remembered coins. False keeps the page's rule (the whole deposit goes into the lock).
    pub spare_wallet: bool,
}

impl<'a> Bot<'a> {
    pub fn chain(&self, c: Coin) -> &'a Chain {
        match c {
            Coin::Btc => self.btc,
            Coin::Xbt => self.xbt,
        }
    }

    pub(crate) fn confirmations(&self, c: Coin) -> u64 {
        match c {
            Coin::Btc => self.conf_btc,
            Coin::Xbt => self.conf_xbt,
        }
    }

    /// The present time, checked against both chains: a wrong clock, or chains that have
    /// stopped, are reasons not to sign anything that depends on time.
    pub fn now(&self) -> Result<u64, Error> {
        let clock = (self.clock)();
        let tips = [self.btc.tip()?, self.xbt.tip()?];
        if clock < tips.iter().map(|t| t.mediantime).min().unwrap_or(0) {
            return Err(Error::Stop("this machine's clock is behind the chains".into()));
        }
        let newest = tips.iter().map(|t| t.time).max().unwrap_or(0);
        if clock > newest + 2 * 3600 {
            return Err(Error::Stop("this machine's clock is more than two hours ahead of both chains".into()));
        }
        Ok(clock.max(newest))
    }

    /// Twice the going rate: the swap's transactions are signed now and may be sent hours later.
    pub fn fee_rate(&self, c: Coin) -> Result<u64, Error> {
        Ok((self.chain(c).fee_rate()? * 2).clamp(MIN_FEE_RATE, MAX_FEE_RATE))
    }

    /// Terms whose mining fees are in a sane relation to today's rates and to the amounts.
    pub fn check_fees(&self, terms: &Terms) -> Result<(), String> {
        for (c, rate, amount) in [(terms.chain_a, terms.fee_rate_a, terms.amount_a), (terms.chain_b, terms.fee_rate_b, terms.amount_b)] {
            let going = self.chain(c).fee_rate().map_err(|e| e.to_string())?;
            if rate < going.max(MIN_FEE_RATE) {
                return Err(format!("the mining fee for {c:?} is below today's rate"));
            }
            if rate > (going * 10).max(20_000) {
                return Err(format!("the mining fee for {c:?} is far above today's rate"));
            }
            if rate * SWAP_TX_VBYTES / 1000 > amount / 10 {
                return Err(format!("the amount of {c:?} is too small for its mining fees"));
            }
        }
        Ok(())
    }

    pub fn script(&self, address: &str) -> Result<ScriptBuf, String> {
        let a = Address::from_str(address).map_err(|e| format!("{address}: {e}"))?;
        Ok(a.require_network(self.network).map_err(|e| format!("{address}: {e}"))?.script_pubkey())
    }

    pub fn address(&self, script: &ScriptBuf) -> Result<String, Error> {
        Address::from_script(script, self.network).map(|a| a.to_string()).map_err(|e| Error::Stop(e.to_string()))
    }

    fn save(&self, rec: &mut Record) -> Result<(), Error> {
        rec.updated = (self.clock)();
        Ok(self.store.put(&format!("swap-{}", rec.id), rec)?)
    }

    fn note(&self, rec: &mut Record, phase: Option<Phase>, text: impl Into<String>) -> Result<(), Error> {
        if let Some(p) = phase {
            // Back on the board: the next buyer's payment is a new event with its own time.
            if p == Phase::Listed {
                rec.back_on_board();
            }
            rec.phase = p;
        }
        rec.note = text.into();
        self.save(rec)
    }

    pub fn records(&self) -> Result<Vec<Record>, Error> {
        let mut out = Vec::new();
        for k in self.store.keys("swap-")? {
            if let Some(r) = self.store.get::<Record>(&k)? {
                out.push(r);
            }
        }
        Ok(out)
    }

    /// Lists `amount_b` of `chain_b` for `amount_a` of the other coin, backed by the coins at
    /// `deposit_key`'s address. `receive` is the bot's address for the coin it is paid,
    /// `refund` one on the chain it gives.
    pub fn list(&self, chain_b: Coin, amount_b: u64, amount_a: u64, deposit_key: [u8; 32], receive: &str, refund: &str) -> Result<Record, Error> {
        self.list_for(chain_b, amount_b, amount_a, deposit_key, receive, refund, ListOpts::default())
    }

    /// As [`Bot::list`], with options.
    ///
    /// The new record (its seller state and token) is saved as "pending" BEFORE the server is
    /// asked, so that a crash in between cannot leave a listing nobody can operate. For the shared
    /// wallet the record already holds the listing's id, which the server then uses: after a lost
    /// answer `adopt_pending` simply looks it up, whatever became of it. Otherwise, if such a
    /// listing exists, the server refuses the next listing of the same deposit and names it; the
    /// pending record is then adopted as that listing (bot audit 2026-12-02, M2).
    #[allow(clippy::too_many_arguments)]
    pub fn list_for(&self, chain_b: Coin, amount_b: u64, amount_a: u64, deposit_key: [u8; 32], receive: &str, refund: &str, opts: ListOpts) -> Result<Record, Error> {
        let chain_a = if chain_b == Coin::Xbt { Coin::Btc } else { Coin::Xbt };
        let (fee_a, fee_b) = match opts.fees {
            Some(f) => f,
            None => (self.fee_rate(chain_a)?, self.fee_rate(chain_b)?),
        };
        let ttl = opts.ttl;
        let terms = Terms { chain_a, chain_b, amount_a, amount_b, fee_rate_a: fee_a, fee_rate_b: fee_b, service_fee: None };
        terms.validate().map_err(|e| Error::Stop(format!("terms: {e:?}")))?;
        self.check_fees(&terms).map_err(Error::Retry)?;
        let seller = Seller::new(terms.clone(), random32(), self.script(receive).map_err(Error::Stop)?, self.script(refund).map_err(Error::Stop)?).map_err(|e| Error::Stop(format!("{e:?}")))?;
        let listing = seller.listing().map_err(|e| Error::Stop(format!("{e:?}")))?;
        let (deposit_pubkey, deposit_proof) = protocol2::prove_listing_terms(&listing, &deposit_key, &terms).map_err(|e| Error::Stop(format!("{e:?}")))?;
        let deposit_script = sign::p2wpkh_script(&deposit_pubkey);
        let deposit_sats = wallet::deposit_for(amount_b, terms.fee_rate_b);
        let token = hex::encode(random32());
        // One pending record per attempt, never overwritten (re-audit N6): an orphan from any
        // earlier attempt can still be matched.
        let pending_prefix = format!("pending-{}-", &hex::encode(deposit_pubkey)[..16]);
        let pending_key = format!("{pending_prefix}{}", hex::encode(&random32()[..6]));
        let now = (self.clock)();
        let mut rec = Record {
            id: if self.spare_wallet { hex::encode(&random32()[..9]) } else { String::new() },
            created: now,
            updated: now,
            token,
            terms,
            seller,
            listing,
            deposit_key,
            deposit_address: self.address(&deposit_script)?,
            deposit_sats,
            funded: false,
            phase: Phase::Listed,
            note: String::new(),
            coins: Vec::new(),
            lock_a_txid: None,
            pay_deadline: None,
            lock_b_tx: None,
            lock_b_vout: None,
            refund_tx: None,
            refund_time: None,
            finisher: None,
            locked: None,
            reported: false,
            report_error: None,
            payout_first_sent: None,
            payout_txid: None,
            withdraw_txid: None,
            paid_at: None,
            void_txid: None,
            void_txids: Vec::new(),
            void_tx: None, refund_bumped_rate: None,
            void_rate: 0,
            void_sent: 0,
            void_confirmed: None,
            payments: Vec::new(),
            locked_at: None,
            unknown_paid: Vec::new(),
            alloc: opts.alloc,
        };
        let mut earlier: Vec<(String, Record)> = Vec::new();
        for k in self.store.keys(&pending_prefix)? {
            if let Some(r) = self.store.get::<Record>(&k)? {
                earlier.push((k, r));
            }
        }
        self.store.put(&pending_key, &rec)?;
        let forget_all = |store: &Store| -> Result<(), Error> {
            for k in store.keys(&pending_prefix)? {
                store.delete(&k)?;
            }
            Ok(())
        };
        let mut body = json!({"terms": rec.terms, "listing": rec.listing, "deposit_pubkey": hex::encode(deposit_pubkey), "deposit_proof": hex::encode(deposit_proof), "proof_v": 2, "deposit_sats": deposit_sats, "auth_hash": sha256hex(&rec.token)});
        if let Some(t) = ttl {
            body["ttl"] = json!(t);
        }
        if self.spare_wallet {
            body["id"] = json!(rec.id);
        }
        let made = match self.api.call("POST", "/api/listings", Some(body), None) {
            Ok(v) => v,
            // No clear no: the listing may exist. Its pending record stays, to be looked up.
            Err(e) if self.spare_wallet && e.status.is_none_or(|s| s >= 500) => return Err(e.into()),
            Err(e) => {
                // A listing of this deposit that a crash left without its record?
                let named = e.message.strip_prefix("this deposit already backs listing ").map(|s| s.trim().to_string());
                if let Some(id) = named.filter(|i| i.len() == 18 && i.bytes().all(|b| b.is_ascii_hexdigit())) {
                    let l = self.api.call("GET", &format!("/api/listings/{id}"), None, None)?;
                    for (_, old) in earlier {
                        // The seller key `ks` is random to each attempt, so it identifies the
                        // attempt; the payout address and amounts are checked as well.
                        let (mine, theirs) = (serde_json::to_value(&old.listing).unwrap_or_default(), &l["listing"]);
                        let terms = serde_json::to_value(&old.terms).unwrap_or_default();
                        let same = mine["ks"] == theirs["ks"]
                            && mine["recv_a"] == theirs["recv_a"]
                            && ["amount_a", "amount_b", "chain_a", "chain_b"].iter().all(|k| terms[*k] == l["terms"][*k]);
                        if same {
                            let mut old = old;
                            old.id = id;
                            self.note(&mut old, None, "Recovered after a restart: the listing was made but its record not yet saved.")?;
                            forget_all(self.store)?;
                            return Ok(old);
                        }
                    }
                }
                // This attempt made nothing on the server: its own pending record goes.
                self.store.delete(&pending_key)?;
                return Err(e.into());
            }
        };
        rec.id = made["id"].as_str().filter(|i| i.len() == 18 && i.bytes().all(|b| b.is_ascii_hexdigit())).ok_or_else(|| Error::Retry("the server gave no listing id".into()))?.to_string();
        self.note(&mut rec, None, "Listed; waiting for the deposit to be confirmed.")?;
        if self.spare_wallet {
            // Other listings share this deposit: only this attempt's own pending record goes.
            self.store.delete(&pending_key)?;
        } else {
            // Only one listing per deposit can be live, and this one is: every earlier attempt is dead.
            forget_all(self.store)?;
        }
        Ok(rec)
    }

    /// Declines the buyer who has paid for this listing: signs its payment straight back to it.
    /// The seller state (which then refuses ever to lock for that payment) is saved before the
    /// signature leaves. For when the bot cannot or must not trade: paused, or a loss limit.
    pub fn decline(&self, rec: &mut Record, why: &str) -> Result<(), Error> {
        if rec.phase != Phase::Taken {
            return Err(Error::Stop(format!("listing {} is {:?}: only a paid, unlocked listing can be declined", rec.id, rec.phase)));
        }
        let sw = match self.api.call("GET", &format!("/api/listings/{}/swap", rec.id), None, Some(&rec.token)) {
            Ok(v) => v,
            // The server has no swap on this listing any more: most likely an earlier decline
            // went through and the bot stopped before noting it (re-audit N5). The listing's own
            // state is then read as usual.
            Err(e) if e.status == Some(404) => return self.note(rec, Some(Phase::Listed), "That buyer's request is gone (declined earlier?)."),
            Err(e) => return Err(e.into()),
        };
        if sw["status"].as_str() != Some("taken") {
            return self.note(rec, None, format!("Not declined: the listing is {}.", sw["status"].as_str().unwrap_or("?")));
        }
        let take: Take = serde_json::from_value(sw["take"].clone()).map_err(|e| Error::Retry(format!("take: {e}")))?;
        let sig = rec.seller.decline(&take).map_err(|e| Error::Stop(format!("decline: {e:?}")))?;
        rec.record_payment(take.lock_a_tx.compute_txid(), (self.clock)());
        self.save(rec)?;
        match self.api.call("POST", &format!("/api/listings/{}/decline", rec.id), Some(json!({"cancel_sig": hex::encode(&sig)})), Some(&rec.token)) {
            Ok(_) => {}
            Err(e) if e.status == Some(409) => {}
            Err(e) => return Err(e.into()),
        }
        self.note(rec, Some(Phase::Listed), format!("Declined a buyer ({why}); their payment was signed straight back to them."))
    }

    /// The coins at the deposit address. A stranger can bury an address under tiny coins until
    /// explorers refuse to list it, so the real coins are remembered each time a list does come
    /// back, and used when one does not.
    fn deposit(&self, rec: &mut Record) -> Result<Vec<chain::Utxo>, Error> {
        match self.chain(rec.terms.chain_b).utxos(&rec.deposit_address) {
            Ok(coins) => {
                let confirmed: Vec<chain::Utxo> = coins.iter().filter(|u| u.confirmed).cloned().collect();
                let kept = pick(&confirmed, u64::MAX, MAX_INPUTS);
                if !kept.is_empty() {
                    rec.coins = kept;
                }
                Ok(coins)
            }
            // A shared wallet's coins change with every swap: remembered ones are not trusted.
            Err(e) if rec.coins.is_empty() || self.spare_wallet => Err(e.into()),
            Err(_) => Ok(rec.coins.iter().map(|u| chain::Utxo { txid: u.txid, vout: u.vout, value: u.value, confirmed: true }).collect()),
        }
    }

    /// Wallet coins other than `except`'s that are spoken for: those signed locks spend, and those
    /// set aside for buyers who have paid; with `listed`, also those set aside for listings on the
    /// board or just being made.
    pub fn reserved_coins(&self, except: &str, listed: bool) -> Result<std::collections::HashSet<(Txid, u32)>, Error> {
        let mut out = std::collections::HashSet::new();
        for r in self.records()? {
            if r.id == except || r.phase.is_final() {
                continue;
            }
            match &r.lock_b_tx {
                Some(tx) => out.extend(tx.input.iter().map(|i| (i.previous_output.txid, i.previous_output.vout))),
                None if listed || r.phase != Phase::Listed => out.extend(r.alloc.iter().copied()),
                None => {}
            }
        }
        for p in self.purchases()? {
            if !p.phase.is_final() {
                out.extend(p.pay_tx.input.iter().map(|i| (i.previous_output.txid, i.previous_output.vout)));
            }
        }
        if listed {
            out.extend(self.pending()?.into_iter().flat_map(|(_, r)| r.alloc));
        }
        Ok(out)
    }

    /// Listings asked for whose answer has not been seen.
    pub fn pending(&self) -> Result<Vec<(String, Record)>, Error> {
        let mut out = Vec::new();
        for k in self.store.keys("pending-")? {
            if let Some(r) = self.store.get::<Record>(&k)? {
                out.push((k, r));
            }
        }
        Ok(out)
    }

    /// Looks up each listing asked for whose answer was lost (a crash, a timeout), by the id the
    /// bot gave it: taken up in whatever state the server has it, or dropped once the server has
    /// had ten minutes and says there is none.
    pub fn adopt_pending(&self) -> Result<(), Error> {
        for (k, mut p) in self.pending()? {
            // Already taken up: the crash came between the two writes.
            if p.id.is_empty() || self.store.get::<Record>(&format!("swap-{}", p.id))?.is_some() {
                self.store.delete(&k)?;
                continue;
            }
            match self.api.call("GET", &format!("/api/listings/{}", p.id), None, None) {
                Ok(_) => {
                    self.note(&mut p, None, "Recovered: the listing was made but its answer was lost.")?;
                    self.store.delete(&k)?;
                }
                Err(e) if e.status == Some(404) => {
                    if (self.clock)().saturating_sub(p.created) > 600 {
                        self.store.delete(&k)?;
                    }
                }
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    fn reject(&self, rec: &mut Record, why: &str) -> Result<(), Error> {
        match self.api.call("POST", &format!("/api/listings/{}/reject", rec.id), Some(json!({})), Some(&rec.token)) {
            Ok(_) => {}
            Err(e) if e.status == Some(409) => {}
            Err(e) => return Err(e.into()),
        }
        self.note(rec, Some(Phase::Listed), format!("A buyer's request could not be used ({why}); the listing is open again."))
    }

    fn seller_lock(&self, rec: &Record) -> Result<Lock, Error> {
        let (f, tx) = (rec.finisher.as_ref(), rec.lock_b_tx.as_ref());
        let (Some(f), Some(tx), Some(vout)) = (f, tx, rec.lock_b_vout) else { return Err(Error::Stop("a locked record without its lock".into())) };
        Ok(Lock { tx: tx.clone(), vout, address: self.address(&f.lock_b_script.to_p2wsh())?, script: f.lock_b_script.clone(), kt: f.kt, ks: f.ks, owner: f.ks })
    }

    /// Carries one record forward by as much as can be done now.
    pub fn step(&self, rec: &mut Record) -> Result<(), Error> {
        let (a, b) = (self.chain(rec.terms.chain_a), self.chain(rec.terms.chain_b));
        if rec.phase == Phase::Listed {
            let coins = self.deposit(rec)?;
            rec.funded = coins.iter().filter(|u| u.confirmed).map(|u| u.value).sum::<u64>() >= rec.deposit_sats;
            let l = self.api.call("GET", &format!("/api/listings/{}", rec.id), None, None)?;
            return match l["status"].as_str().unwrap_or("") {
                "taken" => {
                    rec.paid_at.get_or_insert((self.clock)());
                    self.note(rec, Some(Phase::Taken), "A buyer has paid. Checking their payment.")
                }
                s @ ("cancelled" | "expired") => self.note(rec, Some(if s == "cancelled" { Phase::Cancelled } else { Phase::Expired }), format!("The listing is {s}.")),
                "locked" | "done" | "abandoned" => Err(Error::Stop(format!("listing {}: the server shows it swapped but this record never locked", rec.id))),
                _ => {
                    let text = if rec.funded { "Funded and on the board.".to_string() } else { format!("Waiting for {} sats at the deposit address (confirmed).", rec.deposit_sats) };
                    self.note(rec, None, text)
                }
            };
        }
        if rec.phase == Phase::Taken {
            let sw = match self.api.call("GET", &format!("/api/listings/{}/swap", rec.id), None, Some(&rec.token)) {
                Ok(v) => v,
                Err(e) if e.status == Some(404) => return self.note(rec, Some(Phase::Listed), "That buyer's request is gone."),
                Err(e) => return Err(e.into()),
            };
            match sw["status"].as_str().unwrap_or("") {
                "taken" => {}
                "expired" => return self.note(rec, Some(Phase::Expired), "The buyer's payment ran out of time before the bot answered."),
                s => return self.note(rec, None, format!("The listing is {s}.")),
            }
            let now = self.now()?;
            // What the buyer sent is checked in full, with public data, before any key is used.
            let take: Take = match serde_json::from_value(sw["take"].clone()) {
                Ok(t) => t,
                Err(e) => return self.reject(rec, &format!("take: {e}")),
            };
            // The payment counts towards the day's volume as soon as it is read, whatever the
            // checks below make of it (conditions check, R2).
            let lock_a_txid = take.lock_a_tx.compute_txid();
            if rec.record_payment(lock_a_txid, (self.clock)()) {
                self.save(rec)?;
            }
            if let Err(e) = protocol2::check_take(&rec.terms, &rec.listing, &take, now as u32) {
                return self.reject(rec, &format!("{e:?}"));
            }
            let seen = a.tx(&lock_a_txid)?;
            let need = self.confirmations(rec.terms.chain_a);
            let have = seen.as_ref().map_or(0, |s| s.confirmations);
            if have < need {
                return self.note(rec, None, format!("The buyer's payment has {have} of {need} confirmations."));
            }
            // The payout is signed at the listing's fee rate; if fees have run far above it,
            // wait for them to come back down. The buyer's lock has many hours left.
            // Not for ever (deep review, 2026-12-05): three hours after the payment was first seen
            // the buyer gets it signed straight back, rather than wait a day or two for its refund.
            let waited = now.saturating_sub(rec.payments.iter().find(|(t, _)| *t == lock_a_txid).map_or(now, |(_, at)| *at));
            if rec.terms.fee_rate_a * 2 < a.fee_rate()? {
                if waited > FEE_WAIT {
                    return self.decline(rec, "mining fees stayed far above what this listing was priced for");
                }
                return self.note(rec, None, "Mining fees are far above what this listing was priced for; waiting before locking.");
            }
            // The same on the bot's own side (deep review, 2026-12-05): the lock and its refund
            // are signed at the listing's rate too. A lock or a refund that will not confirm
            // leaves the buyer able to collect after taking its own payment back.
            if rec.terms.fee_rate_b * 2 < b.fee_rate()? {
                if waited > FEE_WAIT {
                    return self.decline(rec, "mining fees on the bot's side stayed far above what this listing was priced for");
                }
                return self.note(rec, None, "Mining fees on the bot's side are far above what this listing was priced for; waiting before locking.");
            }
            // Every confirmed coin worth spending goes into the lock, the change to the refund
            // address: nothing is left for a second lock to spend.
            let confirmed: Vec<chain::Utxo> = self.deposit(rec)?.into_iter().filter(|u| u.confirmed).collect();
            // Replay (review 19, R19-1): a Bitcoin lock funded by a coin also unspent on XBT could
            // be replayed there, and the buyer's Bitcoin claim with it, taking the copy. Such coins
            // are left out here, at the lock itself, whatever was saved or set aside earlier; the
            // wallet's address is the same on both chains. Unreadable: no lock yet.
            let confirmed = if self.spare_wallet && rec.terms.chain_b == Coin::Btc {
                let twins: std::collections::HashSet<(Txid, u32)> = match self.xbt.utxos(&rec.deposit_address) {
                    Ok(us) => us.into_iter().map(|u| (u.txid, u.vout)).collect(),
                    Err(e) => return self.note(rec, None, format!("Waiting to check the XBT chain for copies of the wallet's coins ({e}).")),
                };
                confirmed.into_iter().filter(|u| !twins.contains(&(u.txid, u.vout))).collect()
            } else {
                confirmed
            };
            let coins = if self.spare_wallet {
                // Only what this swap needs, from coins no other live lock of the bot's spends.
                let others = self.reserved_coins(&rec.id, true)?;
                let mine = |u: &chain::Utxo| rec.alloc.contains(&(u.txid, u.vout));
                let own: Vec<chain::Utxo> = confirmed.iter().filter(|u| mine(u)).cloned().collect();
                let free: Vec<chain::Utxo> = confirmed.iter().filter(|u| mine(u) || !others.contains(&(u.txid, u.vout))).cloned().collect();
                // The same selection the listing was checked with: nothing more than the swap needs.
                // The coins set aside for it; if they are gone, free ones; and since this buyer has
                // paid, in the last resort coins only set aside for listings nobody has taken.
                let pick = |from: &[chain::Utxo]| lock_selection(from, rec.terms.amount_b, rec.terms.fee_rate_b);
                match pick(&own).or_else(|| pick(&free)) {
                    Some(c) => c,
                    None => {
                        let paid_for = self.reserved_coins(&rec.id, false)?;
                        let any: Vec<chain::Utxo> = confirmed.into_iter().filter(|u| !paid_for.contains(&(u.txid, u.vout))).collect();
                        pick(&any).unwrap_or_default()
                    }
                }
            } else {
                pick(&confirmed, u64::MAX, MAX_INPUTS)
            };
            let visit = match rec.seller.lock(&take, &rec.deposit_key, &coins, now as u32) {
                Ok(v) => v,
                // A shared wallet may be waiting for change from another swap to confirm.
                Err(protocol2::Error::Wallet(_)) if self.spare_wallet => {
                    // Not for long: the buyer gets its payment straight back rather than wait a day.
                    let since = rec.payments.iter().find(|(t, _)| *t == lock_a_txid).map_or(now, |(_, at)| *at);
                    if now.saturating_sub(since) > 2 * 3600 {
                        return self.decline(rec, "its coins were not free in time");
                    }
                    return self.note(rec, None, "The wallet's free confirmed coins do not cover this lock yet (change from another swap is confirming); waiting.");
                }
                // A deposit that was there and is gone was most likely spent by this listing's
                // own lock, made before a restore. Topping it up could lock twice for one buyer.
                Err(protocol2::Error::Wallet(_)) => {
                    return Err(Error::Stop(format!("listing {}: the deposit no longer covers the lock (already spent?); not locking", rec.id)));
                }
                Err(e) if permanent(&e) => return self.reject(rec, &format!("{e:?}")),
                Err(e) => return Err(Error::Stop(format!("lock: {e:?}"))),
            };
            // Saved before anything is published: the refund and the finisher are the way out.
            let out = visit.finisher.lock_b_script.to_p2wsh();
            rec.lock_b_vout = Some(visit.lock_b_tx.output.iter().position(|o| o.script_pubkey == out).ok_or_else(|| Error::Stop("the lock pays no lock".into()))? as u32);
            rec.lock_b_tx = Some(visit.lock_b_tx);
            rec.refund_tx = Some(visit.refund_b_tx);
            rec.refund_time = Some(visit.locked.refund_b_time);
            rec.finisher = Some(visit.finisher);
            rec.locked = Some(visit.locked);
            rec.lock_a_txid = Some(lock_a_txid);
            rec.pay_deadline = Some(take.refund_a_time);
            // Exactly the coins the lock spends: what voiding it must spend too.
            rec.coins = coins.clone();
            rec.reported = false;
            rec.locked_at = Some((self.clock)());
            self.note(rec, Some(Phase::Locking), "Locking the bot's coins for the buyer.")?;
        }
        if rec.phase == Phase::Locking {
            let lock = rec.lock_b_tx.clone().ok_or_else(|| Error::Stop("locking without a lock".into()))?;
            if b.tx(&lock.compute_txid())?.is_none() {
                // Not seen. A lock that would be nearly expired is not sent again. It is signed,
                // though, and one explorer may hold it: the deposit is not "untouched" until a
                // sweep of the same coins back to the refund address has confirmed, which voids
                // the lock for good (bot audit 2026-12-02, M3).
                if self.now()? + CLAIM_MARGIN > rec.refund_time.unwrap_or(0) as u64 {
                    return self.void_lock(rec);
                }
                let sent = b.broadcast(&lock);
                let text = if sent.accepted > 0 { "The lock has been sent; waiting for the explorers to show it.".to_string() } else { format!("Could not publish the lock yet: {}", sent.errors.first().map_or("no explorer answered", |s| s)) };
                return self.note(rec, None, text);
            }
            self.note(rec, Some(Phase::Locked), "The bot's coins are locked for the buyer.")?;
        }
        if rec.phase == Phase::Locked && !rec.void_candidates().is_empty() {
            // The lock was seen, but a void sweep of the same coins was sent before it: whichever
            // confirms wins. If a void has, the lock never will (review 3, R1).
            for txid in rec.void_candidates() {
                if b.tx(&txid)?.is_some_and(|s| s.confirmations >= SETTLED) {
                    rec.void_confirmed = Some(txid);
                    return self.note(rec, Some(Phase::Expired), "A void sweep confirmed before the lock: the deposit is back at the refund address.");
                }
            }
        }
        if rec.phase == Phase::Locked {
            // The server is told (again, until it has it): its watchtower then works for the bot too.
            if !rec.reported {
                let body = json!({"locked": rec.locked, "finisher": rec.finisher, "refund_b_tx": rec.refund_tx.as_ref().map(bitcoin::consensus::encode::serialize_hex)});
                match self.api.call("POST", &format!("/api/listings/{}/locked", rec.id), Some(body), Some(&rec.token)) {
                    Ok(_) => {
                        rec.reported = true;
                        rec.report_error = None;
                    }
                    Err(e) => {
                        // Refused as "already": true only if what the server holds is this very lock.
                        let lock_b = rec.lock_b_tx.as_ref().map(|t| t.compute_txid().to_string());
                        let held = if e.status == Some(409) { self.api.call("GET", &format!("/api/listings/{}/swap", rec.id), None, Some(&rec.token)).ok() } else { None };
                        rec.reported = held.is_some_and(|sw| sw["lock_b_txid"].as_str().map(String::from) == lock_b);
                        rec.report_error = if rec.reported { None } else { Some(e.message) };
                    }
                }
            }
            let lock = self.seller_lock(rec)?;
            // Sent again while unconfirmed, and also when it is nowhere to be seen (dropped from
            // every mempool), as long as the buyer would still have time to collect (flow.mjs).
            let seen = b.tx(&lock.tx.compute_txid());
            let unconfirmed = matches!(seen, Ok(Some(SeenTx { confirmations: 0, .. })) | Ok(None));
            if unconfirmed && self.now()? + CLAIM_MARGIN <= rec.refund_time.unwrap_or(0) as u64 {
                b.broadcast(&lock.tx);
            }
            let spent = b.lock_spends(&lock);
            if let Some(claim) = spent.claim {
                let f = rec.finisher.as_ref().ok_or_else(|| Error::Stop("no finisher".into()))?;
                let ladder = f.finish_all(&claim.tx).map_err(|e| Error::Stop(format!("finish: {e:?}")))?;
                // The payout does not wait for both chains' tips to be readable (deep review): by the clock then.
                let now = self.now().unwrap_or_else(|_| (self.clock)());
                let first = *rec.payout_first_sent.get_or_insert(now);
                let paid = a.pay_out(&ladder, first, now, rec.pay_deadline.unwrap_or(0) as u64)?;
                rec.payout_txid = Some(paid.txid);
                if paid.confirmations >= SETTLED {
                    return self.note(rec, Some(Phase::Done), "Done: the bot has been paid.");
                }
                // No payout in a block. If the buyer's own refund of its payment is buried, the
                // payout never can be: the buyer has both coins. The end, booked as a loss, and a
                // person is told.
                if paid.confirmations == 0 {
                    if let Some(seen) = rec.lock_a_txid.and_then(|id| a.tx(&id).ok().flatten()) {
                        let spk = f.lock_a_script.to_p2wsh();
                        if let Some(vout) = seen.tx.output.iter().position(|o| o.script_pubkey == spk) {
                            let lock_a = Lock { tx: seen.tx.clone(), vout: vout as u32, address: self.address(&spk)?, script: f.lock_a_script.clone(), kt: f.kt, ks: f.ks, owner: f.kt };
                            if a.lock_spends(&lock_a).refund.is_some_and(|r| r.confirmations >= SETTLED) {
                                self.note(rec, Some(Phase::Lost), "Lost: the buyer collected the bot's coins and took its own payment back.")?;
                                return Err(Error::Stop(format!("listing {}: the buyer collected {} sats of {:?} and refunded its own payment; nothing was paid. Booked as a loss", rec.id, rec.terms.amount_b, rec.terms.chain_b)));
                            }
                        }
                    }
                }
                return self.note(rec, None, format!("The buyer has collected; the bot's payment is on its way ({} of {SETTLED} confirmations).", paid.confirmations));
            }
            if spent.refund.as_ref().is_some_and(|r| r.confirmations >= SETTLED) {
                return self.note(rec, Some(Phase::Refunded), "The buyer did not collect; the coins are back at the refund address.");
            }
            // A lock still unconfirmed when the buyer could no longer collect in time is voided:
            // its coins are swept back, as for a lock never seen (deep review, 2026-12-05). Left
            // alone it could confirm after the buyer's own refund time, and be collected then.
            if unconfirmed && spent.refund.is_none() && self.now()? + CLAIM_MARGIN > rec.refund_time.unwrap_or(0) as u64 {
                return self.void_lock(rec);
            }
            if b.tip()?.mediantime > rec.refund_time.unwrap_or(u32::MAX) as u64 {
                if let Some(refund) = &rec.refund_tx {
                    b.broadcast(refund);
                }
                // Still not in a block an hour after its time, with today's rate above the one it
                // pays: signed again at today's rate and a half, to replace it (deep review,
                // 2026-12-05). Never above `MAX_FEE_RATE`, nor a fee over a twentieth of the coin.
                // Saved before it is sent; either version confirming ends the swap the same way.
                let late = (self.clock)() > rec.refund_time.unwrap_or(u32::MAX) as u64 + 3600;
                if late && spent.refund.as_ref().is_none_or(|r| r.confirmations == 0) {
                    let going = self.chain(rec.terms.chain_b).fee_rate().unwrap_or(0);
                    let paying = rec.refund_bumped_rate.unwrap_or(rec.terms.fee_rate_b);
                    let rate = (going + going / 2).min(MAX_FEE_RATE);
                    if going > paying && rate > paying + paying / 4 {
                        if let (Some(f), Some(tx), Some(at)) = (rec.finisher.as_ref(), rec.lock_b_tx.as_ref(), rec.refund_time) {
                            if let Ok(bumped) = rec.seller.refund_at(tx, &f.lock_b_script, at, rate) {
                                let out: u64 = bumped.output.iter().map(|o| o.value.to_sat()).sum();
                                if rec.terms.amount_b.saturating_sub(out) <= rec.terms.amount_b / 20 {
                                    rec.refund_tx = Some(bumped.clone());
                                    rec.refund_bumped_rate = Some(rate);
                                    self.save(rec)?;
                                    b.broadcast(&bumped);
                                }
                            }
                        }
                    }
                }
                self.note(rec, None, "The buyer did not collect in time; the refund has been sent.")?;
                // Two hours on and still not in a block: a person looks (its fee is the listing's,
                // and until it confirms the buyer can still collect).
                if spent.refund.is_none() && (self.clock)() > rec.refund_time.unwrap_or(u32::MAX) as u64 + 2 * 3600 {
                    return Err(Error::Stop(format!("listing {}: the bot's refund has not confirmed two hours after its time; until it does the buyer can still collect. Check its fee", rec.id)));
                }
                return Ok(());
            }
            let text = format!("Locked for the buyer{}.", if rec.reported { "" } else { " (the server has not confirmed it knows yet)" });
            return self.note(rec, None, text);
        }
        Ok(())
    }

    /// Sweeps the coins a never-seen lock would spend back to the refund address. Once that
    /// sweep is confirmed the lock can never confirm, and the record ends. If the lock shows up
    /// meanwhile, the record goes on as locked.
    fn void_lock(&self, rec: &mut Record) -> Result<(), Error> {
        let b = self.chain(rec.terms.chain_b);
        // Any sweep sent so far may be the one that confirms (re-audit N4): all are watched.
        let mut known: Vec<Txid> = rec.void_candidates();
        let mut seen_any = false;
        for txid in &known {
            if let Some(s) = b.tx(txid)? {
                if s.confirmations >= SETTLED {
                    rec.void_confirmed = Some(*txid);
                    return self.note(rec, Some(Phase::Expired), "The lock was never seen; the deposit was swept back to the refund address, which voids it.");
                }
                seen_any = true;
            }
        }
        // One is on its way: send the newest again and wait. It is replaced at a higher rate only
        // when it has waited long and today's rate is well above it (review 3, R1); every sweep
        // stays on the list above, so whichever confirms is recognised.
        let going = self.fee_rate(rec.terms.chain_b)?;
        let now = (self.clock)();
        if rec.migrate_void_meta(now) {
            self.save(rec)?;
        }
        let inputs: Vec<Utxo> = rec.lock_b_tx.as_ref().map(|t| t.input.iter().filter_map(|i| rec.coins.iter().find(|u| u.txid == i.previous_output.txid && u.vout == i.previous_output.vout).cloned()).collect()).unwrap_or_default();
        let n_inputs = rec.lock_b_tx.as_ref().map_or(0, |t| t.input.len());
        let complete = !inputs.is_empty() && inputs.len() == n_inputs;
        let value: u64 = inputs.iter().map(|u| u.value).sum();
        let rate = match rec.void_action(seen_any, now, going, if complete { Some((value, n_inputs)) } else { None }) {
            VoidAction::ManualCheck(why) => {
                return Err(Error::Stop(format!("listing {}: not voiding by itself: {why}. Check these sweeps by hand: {:?}", rec.id, known)));
            }
            VoidAction::Wait => {
                if let Some(tx) = &rec.void_tx {
                    b.broadcast(tx);
                }
                return self.note(rec, None, "Voiding the never-seen lock: a sweep of its coins is on its way; waiting.");
            }
            VoidAction::Sweep(rate) => rate,
        };
        let refund = rec.seller_refund_script()?;
        let tx = wallet::sweep(rec.terms.chain_b, &rec.deposit_key, &inputs, refund, rate).map_err(|e| Error::Stop(format!("void sweep: {e:?}")))?;
        let txid = tx.compute_txid();
        rec.void_rate = rate;
        rec.void_sent = now;
        if !known.contains(&txid) {
            known.push(txid);
        }
        rec.void_txids = known;
        rec.void_txid = Some(txid);
        rec.void_tx = Some(tx.clone());
        self.save(rec)?;
        let sent = b.broadcast(&tx);
        self.note(rec, None, format!("The lock was never seen in time; sweeping its coins back to void it ({}).", if sent.accepted > 0 { "sent" } else { "not accepted yet" }))
    }

    /// Takes a listing off the board and leaves its deposit where it is, so that the same deposit
    /// can back a new listing at a fresh price. Refused while a buyer is paying for it.
    pub fn cancel_listing(&self, rec: &mut Record) -> Result<(), Error> {
        if rec.phase != Phase::Listed {
            return Err(Error::Stop(format!("listing {} is {:?}, not listed", rec.id, rec.phase)));
        }
        match self.api.call("POST", &format!("/api/listings/{}/cancel", rec.id), Some(json!({})), Some(&rec.token)) {
            Ok(_) => {}
            Err(e) if e.status == Some(409) => {}
            Err(e) => return Err(e.into()),
        }
        let l = self.api.call("GET", &format!("/api/listings/{}", rec.id), None, None)?;
        match l["status"].as_str().unwrap_or("") {
            "cancelled" => self.note(rec, Some(Phase::Cancelled), "Taken off the board to be listed again at a fresh price."),
            "expired" => self.note(rec, Some(Phase::Expired), "The listing has expired."),
            "taken" => {
                rec.paid_at.get_or_insert((self.clock)());
                self.note(rec, Some(Phase::Taken), "A buyer has paid. Checking their payment.")
            }
            s => Err(Error::Retry(format!("the listing is {s} right now (someone may be paying for it)"))),
        }
    }

    /// Takes the coins at a listing's deposit address back to its refund address. Works
    /// whatever became of the listing, except while the coins are promised to a buyer.
    pub fn withdraw(&self, rec: &mut Record) -> Result<(), Error> {
        if self.spare_wallet {
            return Err(Error::Stop("a wallet-backed listing has no deposit of its own to take back: cancel the listing instead".into()));
        }
        if matches!(rec.phase, Phase::Taken | Phase::Locking | Phase::Locked) {
            return Err(Error::Stop("a buyer has paid for this listing: it cannot be withdrawn now".into()));
        }
        if rec.phase == Phase::Listed {
            // The server takes the listing off first, so that nobody pays for it meanwhile.
            match self.api.call("POST", &format!("/api/listings/{}/cancel", rec.id), Some(json!({})), Some(&rec.token)) {
                Ok(_) => {}
                Err(e) if e.status == Some(409) => {}
                Err(e) => return Err(e.into()),
            }
            let l = self.api.call("GET", &format!("/api/listings/{}", rec.id), None, None)?;
            let status = l["status"].as_str().unwrap_or("");
            if status != "cancelled" && status != "expired" {
                return Err(Error::Retry(format!("the listing is {status} right now (someone may be paying for it)")));
            }
            rec.phase = Phase::Cancelled;
            self.save(rec)?;
        }
        let coins = pick(&self.deposit(rec)?, u64::MAX, MAX_INPUTS);
        if coins.is_empty() {
            return self.note(rec, None, "Nothing is left at the deposit address.");
        }
        let refund = rec.seller_refund_script()?;
        let tx = wallet::sweep(rec.terms.chain_b, &rec.deposit_key, &coins, refund, rec.terms.fee_rate_b).map_err(|e| Error::Stop(format!("sweep: {e:?}")))?;
        let sent = self.chain(rec.terms.chain_b).broadcast(&tx);
        if sent.accepted == 0 {
            return Err(Error::Retry(format!("could not send the deposit back yet: {}", sent.errors.first().map_or("no explorer answered", |s| s))));
        }
        rec.withdraw_txid = Some(tx.compute_txid());
        self.note(rec, None, "The deposit is on its way back to the refund address.")
    }
}

impl Record {
    /// Every void sweep sent for this record, including one kept in the older single field.
    pub fn void_candidates(&self) -> Vec<Txid> {
        let mut out = self.void_txids.clone();
        if let Some(t) = self.void_txid {
            if !out.contains(&t) {
                out.push(t);
            }
        }
        out
    }

    /// Notes a buyer payment by its txid, once. The payment seen but not yet read (`paid_at`) is
    /// this one: its time goes with the txid and it is no longer pending. Nothing here compares
    /// times, so a clock that steps back cannot hide a payment (conditions check 2, C3).
    /// True if the record changed (a new txid, or a pending `paid_at` consumed): the caller must
    /// then save it before anything that can fail (conditions check 3, C6).
    pub fn record_payment(&mut self, txid: Txid, now: u64) -> bool {
        let seen = self.paid_at.take();
        if self.payments.iter().any(|(t, _)| *t == txid) {
            return seen.is_some();
        }
        self.payments.push((txid, seen.unwrap_or(now)));
        true
    }

    /// The listing goes back on the board. A payment seen (`paid_at`) but never read by txid is
    /// kept by its time, so that it still counts in the day's volume.
    pub fn back_on_board(&mut self) {
        if let Some(p) = self.paid_at.take() {
            self.unknown_paid.push(p);
        }
    }

    /// When each buyer payment on this listing was first seen: those read by txid, those never
    /// read, and the one seen but not yet read. Each payment once.
    pub fn payment_times(&self) -> Vec<u64> {
        self.payments.iter().map(|(_, at)| *at).chain(self.unknown_paid.iter().copied()).chain(self.paid_at).collect()
    }

    /// What to do about voiding a never-seen lock. `seen_any`: an earlier sweep is seen;
    /// `going`: today's rate (sat/kvB, doubled as `Bot::fee_rate` gives it); `coins`: the value and
    /// number of the lock's inputs, None if not all known.
    /// - An earlier sweep of unknown rate is never replaced, seen or not (C5): if seen, wait; if
    ///   not, a person checks.
    /// - An earlier sweep of known rate, seen or not, is sent again and waited for
    ///   `VOID_BUMP_AFTER`. Seen, it is replaced only if fees have also risen over 25%; unseen
    ///   (dropped), it is replaced once that wait is over (conditions check 4, C7).
    /// - A sweep's rate: at least the listing's and today's, and at least 1.5x the last (rounded
    ///   up) so that it can replace it. Never above `MAX_FEE_RATE`, and never a fee above
    ///   `VOID_MAX_FEE_SHARE` of the coins swept: past either, a person decides (C7).
    pub fn void_action(&self, seen_any: bool, now: u64, going: u64, coins: Option<(u64, usize)>) -> VoidAction {
        let earlier = !self.void_candidates().is_empty();
        if earlier && self.void_rate == 0 {
            return if seen_any { VoidAction::Wait } else { VoidAction::ManualCheck("an earlier sweep of unknown fee rate is not seen".into()) };
        }
        if earlier {
            let waited = now.saturating_sub(self.void_sent) > VOID_BUMP_AFTER;
            let risen = going > self.void_rate.saturating_mul(5) / 4;
            if !waited || (seen_any && !risen) {
                return VoidAction::Wait;
            }
        }
        let Some((value, n)) = coins else {
            return VoidAction::ManualCheck("the lock's coins are not all known".into());
        };
        let rate = self.terms.fee_rate_b.max(going).max(self.void_rate.saturating_mul(3).div_ceil(2));
        if rate > MAX_FEE_RATE {
            return VoidAction::ManualCheck(format!("a sweep would need {rate} sat/kvB, above the {MAX_FEE_RATE} ceiling"));
        }
        // One P2WPKH output, `n` P2WPKH inputs: about 11 + 31 + 68 n vbytes.
        let fee = (rate * (42 + 68 * n as u64)).div_ceil(1000);
        if fee.saturating_mul(VOID_MAX_FEE_SHARE_DIV) > value {
            return VoidAction::ManualCheck(format!("a sweep would pay {fee} sats in fee, over 1/{VOID_MAX_FEE_SHARE_DIV} of the {value} swept"));
        }
        VoidAction::Sweep(rate)
    }

    /// For a void sweep made before its rate and send time were kept: the rate it really paid,
    /// read from the sweep itself (inputs it spends, less its outputs, over its size), and the
    /// wait before any replacement starting now. With no sweep to read, nothing is known and it is
    /// never replaced, only sent again (conditions check 2, C4). True if anything changed.
    pub fn migrate_void_meta(&mut self, now: u64) -> bool {
        if self.void_rate != 0 {
            return false;
        }
        let Some(tx) = &self.void_tx else { return false };
        let spent: Option<u64> = tx.input.iter().map(|i| self.coins.iter().find(|u| u.txid == i.previous_output.txid && u.vout == i.previous_output.vout).map(|u| u.value)).sum();
        let out: u64 = tx.output.iter().map(|o| o.value.to_sat()).sum();
        let Some(fee) = spent.and_then(|s| s.checked_sub(out)) else { return false };
        self.void_rate = (fee * 1000).div_ceil(tx.vsize().max(1) as u64);
        if self.void_sent == 0 {
            self.void_sent = now;
        }
        true
    }

    /// Where the bot's coin B goes back to. Kept in the seller's state; read through its JSON so
    /// the swap crate's fields stay private.
    /// Refuses rather than guess: a sweep to an empty script would burn the coins.
    pub fn seller_refund_script(&self) -> Result<ScriptBuf, Error> {
        let script: Option<ScriptBuf> = serde_json::to_value(&self.seller).ok().and_then(|v| serde_json::from_value(v["refund_b"].clone()).ok());
        script.filter(|s| s.is_witness_program()).ok_or_else(|| Error::Stop("the refund address cannot be read from the seller's state".into()))
    }
}
