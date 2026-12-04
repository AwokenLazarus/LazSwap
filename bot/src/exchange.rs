//! The exchange account the bot rebalances through (NonKYC): balances, deposit addresses, limit
//! orders and withdrawals. Behind a trait, so that the rebalancer is tested against a fake.
//!
//! Requests are signed as NonKYC asks: X-API-KEY, X-API-NONCE (milliseconds) and
//! X-API-SIGN = HMAC-SHA256(secret, key + full url + body + nonce), in hex.

use bitcoin::hashes::{hmac, sha256, Hash, HashEngine};
use lazswap_taker::sign::Chain as Coin;
use serde_json::{json, Value};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const SATS: u64 = 100_000_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    /// Sell XBT for BTC.
    Sell,
    /// Buy XBT with BTC.
    Buy,
}

/// What the account holds of one coin, in sats: free to use, and tied up in orders.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Holding {
    pub available: u64,
    pub held: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Balances {
    pub xbt: Holding,
    pub btc: Holding,
}

impl Balances {
    pub fn of(&self, c: Coin) -> Holding {
        match c {
            Coin::Xbt => self.xbt,
            Coin::Btc => self.btc,
        }
    }
}

/// Why a request failed, as far as it matters for asking again.
#[derive(Debug, Clone, PartialEq)]
pub enum ExErr {
    /// The exchange answered no: nothing happened.
    Refused(String),
    /// No usable answer: it may have happened. Look before asking again.
    Unknown(String),
}

impl std::fmt::Display for ExErr {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        match self {
            ExErr::Refused(e) => write!(f, "refused: {e}"),
            ExErr::Unknown(e) => write!(f, "no clear answer: {e}"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Order {
    pub id: String,
    /// Sats of XBT filled, and still open.
    pub executed: u64,
    pub remaining: u64,
    /// No longer on the book (filled or cancelled).
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Withdrawal {
    pub id: String,
    pub coin: Coin,
    pub sats: u64,
    pub address: String,
    /// The chain transaction, once the exchange has sent it.
    pub txid: Option<String>,
}

pub trait Exchange {
    fn balances(&self) -> Result<Balances, ExErr>;
    fn deposit_address(&self, c: Coin) -> Result<String, ExErr>;
    /// A limit order for `xbt` sats of XBT at `price` BTC per XBT, under the bot's own name `cid`.
    fn place(&self, cid: &str, side: Side, xbt: u64, price: f64) -> Result<(), ExErr>;
    /// The order placed under `cid`, wherever it stands; None if there is none.
    fn find(&self, cid: &str) -> Result<Option<Order>, ExErr>;
    fn cancel(&self, id: &str) -> Result<(), ExErr>;
    /// Asks for `sats` of `c` to be paid out to `address`. Returns the withdrawal's id.
    fn withdraw(&self, c: Coin, sats: u64, address: &str) -> Result<String, ExErr>;
    /// The latest withdrawals.
    fn withdrawals(&self) -> Result<Vec<Withdrawal>, ExErr>;
    /// The exchange's fee for one withdrawal of `c`, in sats.
    fn withdraw_fee(&self, c: Coin) -> Result<u64, ExErr>;
}

fn ticker(c: Coin) -> &'static str {
    match c {
        Coin::Xbt => "XBT",
        Coin::Btc => "BTC-MAIN",
    }
}

/// Whole coins as text ("0.00123400") to sats, exactly: no floating point.
pub fn parse_sats(text: &str) -> Option<u64> {
    let t = text.trim();
    let (whole, frac) = t.split_once('.').unwrap_or((t, ""));
    if whole.is_empty() || !whole.bytes().all(|b| b.is_ascii_digit()) || !frac.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    // Finer than a satoshi: not an amount of these coins.
    if frac.bytes().skip(8).any(|b| b != b'0') {
        return None;
    }
    let frac8: String = frac.chars().chain(std::iter::repeat('0')).take(8).collect();
    whole.parse::<u64>().ok()?.checked_mul(SATS)?.checked_add(frac8.parse::<u64>().ok()?)
}

/// Sats as whole coins with `decimals` places, rounded down.
pub fn coins_text(sats: u64, decimals: u32) -> String {
    let unit = 10u64.pow(8 - decimals.min(8));
    let s = sats / unit * unit;
    let text = format!("{}.{:08}", s / SATS, s % SATS);
    text[..text.len() - (8 - decimals.min(8)) as usize].trim_end_matches('.').to_string()
}

fn num(v: &Value) -> Option<u64> {
    match v {
        Value::String(s) => parse_sats(s),
        Value::Number(n) => parse_sats(&format!("{:.8}", n.as_f64()?)),
        _ => None,
    }
}

pub struct NonKyc {
    agent: ureq::Agent,
    key: String,
    secret: String,
    last_nonce: AtomicU64,
}

pub const API: &str = "https://api.nonkyc.io/api/v2";
const SYMBOL: &str = "XBT/BTC";

impl NonKyc {
    /// `credentials` is "key:secret", as kept in SWAPBOT_DIR/nonkyc.
    pub fn new(credentials: &str) -> Result<Self, String> {
        let (key, secret) = credentials.trim().split_once(':').ok_or("the exchange credentials are not key:secret")?;
        if key.is_empty() || secret.is_empty() {
            return Err("the exchange credentials are empty".into());
        }
        Ok(NonKyc { agent: ureq::AgentBuilder::new().timeout(Duration::from_secs(30)).user_agent("lazswap-bot/1").build(), key: key.into(), secret: secret.into(), last_nonce: AtomicU64::new(0) })
    }

    /// Milliseconds, and always above the last one used: two calls in one millisecond, or a clock
    /// stepping back, must not repeat a nonce.
    fn nonce(&self) -> u64 {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        let mut last = self.last_nonce.load(Ordering::SeqCst);
        loop {
            let next = now.max(last + 1);
            match self.last_nonce.compare_exchange(last, next, Ordering::SeqCst, Ordering::SeqCst) {
                Ok(_) => return next,
                Err(seen) => last = seen,
            }
        }
    }

    fn call(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value, ExErr> {
        let url = format!("{API}{path}");
        let data = body.as_ref().map(|b| b.to_string()).unwrap_or_default();
        let nonce = self.nonce().to_string();
        let mut mac = hmac::HmacEngine::<sha256::Hash>::new(self.secret.as_bytes());
        mac.input(format!("{}{url}{data}{nonce}", self.key).as_bytes());
        let sig = hex::encode(hmac::Hmac::<sha256::Hash>::from_engine(mac).to_byte_array());
        let req = self.agent.request(method, &url).set("X-API-KEY", &self.key).set("X-API-NONCE", &nonce).set("X-API-SIGN", &sig).set("Content-Type", "application/json");
        let res = match body {
            Some(_) => req.send_string(&data),
            None => req.call(),
        };
        match res {
            Ok(r) => r.into_json().map_err(|e| ExErr::Unknown(format!("{path}: {e}"))),
            // The reply's text may help; it never holds the key (only this side sends it).
            Err(ureq::Error::Status(code, r)) => {
                let text = format!("{path}: HTTP {code} {}", r.into_string().unwrap_or_default().chars().take(200).collect::<String>());
                Err(if (400..500).contains(&code) && code != 408 { ExErr::Refused(text) } else { ExErr::Unknown(text) })
            }
            Err(e) => Err(ExErr::Unknown(format!("{path}: {e}"))),
        }
    }
}

/// A field the bot cannot do without: missing or malformed is an error, never zero.
fn amount(row: &Value, field: &str, what: &str) -> Result<u64, ExErr> {
    num(&row[field]).ok_or_else(|| ExErr::Unknown(format!("{what}: {field} is missing or not an amount")))
}

fn rows<'a>(v: &'a Value, what: &str) -> Result<&'a Vec<Value>, ExErr> {
    v.as_array().ok_or_else(|| ExErr::Unknown(format!("{what}: not a list")))
}

impl Exchange for NonKyc {
    fn balances(&self) -> Result<Balances, ExErr> {
        let v = self.call("GET", "/balances", None)?;
        let mut out = Balances::default();
        for r in rows(&v, "/balances")? {
            let slot = match r["asset"].as_str() {
                Some("XBT") => &mut out.xbt,
                Some("BTC") | Some("BTC-MAIN") => &mut out.btc,
                _ => continue,
            };
            slot.available += amount(r, "available", "/balances")?;
            slot.held += amount(r, "held", "/balances")?;
        }
        Ok(out)
    }

    fn deposit_address(&self, c: Coin) -> Result<String, ExErr> {
        let v = self.call("GET", &format!("/getdepositaddress/{}", ticker(c)), None)?;
        v["address"].as_str().map(String::from).ok_or_else(|| ExErr::Unknown("no deposit address in the reply".into()))
    }

    fn place(&self, cid: &str, side: Side, xbt: u64, price: f64) -> Result<(), ExErr> {
        let body = json!({"userProvidedId": cid, "symbol": SYMBOL, "side": if side == Side::Sell { "sell" } else { "buy" }, "type": "limit",
            "quantity": coins_text(xbt, 4), "price": format!("{price:.8}"), "strictValidate": false});
        self.call("POST", "/createorder", Some(body)).map(|_| ())
    }

    fn find(&self, cid: &str) -> Result<Option<Order>, ExErr> {
        for status in ["active", "filled", "cancelled"] {
            let v = self.call("GET", &format!("/getorders?status={status}"), None)?;
            if let Some(r) = rows(&v, "/getorders")?.iter().find(|r| r["userProvidedId"].as_str() == Some(cid)) {
                let remaining = amount(r, "remainQuantity", "/getorders")?;
                let id = r["id"].as_str().ok_or_else(|| ExErr::Unknown("/getorders: an order without an id".into()))?;
                return Ok(Some(Order { id: id.into(), executed: amount(r, "executedQuantity", "/getorders")?, remaining, closed: remaining == 0 || status != "active" }));
            }
        }
        Ok(None)
    }

    fn cancel(&self, id: &str) -> Result<(), ExErr> {
        self.call("POST", "/cancelorder", Some(json!({"id": id}))).map(|_| ())
    }

    fn withdraw(&self, c: Coin, sats: u64, address: &str) -> Result<String, ExErr> {
        let v = self.call("POST", "/createwithdrawal", Some(json!({"ticker": ticker(c), "quantity": coins_text(sats, 8), "address": address})))?;
        v["id"].as_str().map(String::from).ok_or_else(|| ExErr::Unknown(format!("no withdrawal id in the reply: {}", v.to_string().chars().take(200).collect::<String>())))
    }

    fn withdrawals(&self) -> Result<Vec<Withdrawal>, ExErr> {
        let v = self.call("GET", "/getwithdrawals?limit=100", None)?;
        let mut out = Vec::new();
        for r in rows(&v, "/getwithdrawals")? {
            let coin = match r["ticker"].as_str() {
                Some("XBT") => Coin::Xbt,
                Some("BTC") | Some("BTC-MAIN") => Coin::Btc,
                _ => continue,
            };
            let (Some(id), Some(address)) = (r["id"].as_str(), r["address"].as_str()) else { return Err(ExErr::Unknown("/getwithdrawals: a row without id or address".into())) };
            let txid = r["transactionid"].as_str().map(str::trim).filter(|t| t.len() == 64 && t.bytes().all(|b| b.is_ascii_hexdigit())).map(String::from);
            out.push(Withdrawal { id: id.into(), coin, sats: amount(r, "quantity", "/getwithdrawals")?, address: address.into(), txid });
        }
        Ok(out)
    }

    fn withdraw_fee(&self, c: Coin) -> Result<u64, ExErr> {
        // Public data: no signature needed, but the same agent.
        let un = |e: String| ExErr::Unknown(e);
        let v: Value = self.agent.get(&format!("{API}/asset/getbyticker/{}", ticker(c))).call().map_err(|e| un(e.to_string()))?.into_json().map_err(|e| un(e.to_string()))?;
        amount(&v, "withdrawFee", "asset")
    }
}
