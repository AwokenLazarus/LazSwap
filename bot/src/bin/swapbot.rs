//! swapbot: the Lazarus bot as a service. It keeps a ladder of standing listings on the LazSwap
//! board in both directions, priced off the NonKYC book, re-lists them when the market moves,
//! carries every swap through with the seller code in `seller.rs`, and keeps its coins in a hot
//! wallet of one key per coin (all payouts and refunds come back there).
//!
//!   swapbot address              the wallet's two addresses (where to fund the bot)
//!   swapbot status               balances, slots and open swaps
//!   swapbot fingerprints         fingerprints of its keys (not the keys), for the backup check
//!   swapbot run [--dry]          the service; --dry prices and plans, and changes nothing
//!   swapbot resume               rebalancing goes on after a person has looked at why it stopped
//!   swapbot split <xbt|btc> <sats> <n>
//!                                one payment from the wallet to itself, making n coins of that size
//!   swapbot send <xbt|btc> <address> <sats|all>
//!                                pay out of the wallet (the operator, by hand)
//!
//! Environment: SWAPBOT_DIR (the store, default ~/.local/state/swapbot; it holds keys),
//! LAZSWAP_API (default https://swap.lazarus-xbt.xyz). The operator code, which lets the bot
//! re-list often, is read from SWAPBOT_DIR/operator.
//! A file SWAPBOT_DIR/PAUSE stops new listings, takes the bot's open ones off the board, and
//! declines any buyer who has paid but not yet been locked for; swaps already locked are carried
//! through. The bot writes that file itself when the loss limit is reached.

use bitcoin::Network;
use lazswap_bot::chain::{Chain, Ureq, BTC_EXPLORERS, XBT_EXPLORERS};
use lazswap_bot::buyer::{self, Purchase};
use lazswap_bot::exchange::NonKyc;
use lazswap_bot::ledger::{self, End};
use lazswap_bot::rebalance;
use lazswap_bot::limits;
use lazswap_bot::nonkyc;
use lazswap_bot::price::{self, Config, Fees, Quote, Side, Stock, SATS};
use lazswap_bot::seller::{lock_fee, lock_selection, pick, Bot, Error, HttpApi, ListOpts, Phase, Record, MAX_INPUTS};
use lazswap_bot::store::Store;
use lazswap_taker::sign::{self, Chain as Coin};
use lazswap_taker::wallet;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// One standing offer: which way, and its size in XBT.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct SlotSpec {
    side: String,
    xbt: f64,
}

fn default_ladder() -> Vec<SlotSpec> {
    let s = |side: &str, xbt: f64| SlotSpec { side: side.into(), xbt };
    // Several listings of different sizes, all backed by the coin's one wallet (Mike: only the
    // two wallets in Proton Pass). Sized for a ~6 XBT pilot: a listing may use at most 30% of its
    // coin's stock (limits.rs), so 1.5 XBT needs 5 XBT; the buys wait for BTC from sales.
    vec![s("sell_xbt", 0.5), s("sell_xbt", 1.0), s("sell_xbt", 1.5), s("buy_xbt", 0.5), s("buy_xbt", 1.0)]
}

/// The bot's own keys.
#[derive(Serialize, Deserialize)]
struct WalletKeys {
    xbt: String,
    btc: String,
    /// Transactions the wallet sent: their unconfirmed change may be spent again.
    #[serde(default)]
    own: Vec<String>,
}


/// XBT value the bot may sell or buy in a day, counted ahead (limits.rs stage 1).
const PER_DAY_XBT: u64 = 12 * SATS;
/// A listing is re-listed when its price is this far from a fresh quote, ...
const REPRICE: f64 = 0.005;
/// ... but not more often than this, unless the market has moved by FAST_REPRICE.
const REPRICE_MIN_AGE: u64 = 10 * 60;
const FAST_REPRICE: f64 = 0.02;
/// Listings come off the board when there has been no trustworthy price for this long.
const PRICE_GRACE: u64 = 5 * 60;
const LOOP_SECS: u64 = 90;

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_secs()
}

fn log(msg: impl AsRef<str>) {
    println!("{} {}", now(), msg.as_ref());
}

fn parse_key(s: &str) -> [u8; 32] {
    hex::decode(s).ok().and_then(|v| v.try_into().ok()).expect("a stored key is 32 bytes of hex")
}

fn coin_of(side: Side) -> (Coin, Coin) {
    // (chain_b: what the bot gives, chain_a: what it is paid)
    match side {
        Side::SellXbt => (Coin::Xbt, Coin::Btc),
        Side::BuyXbt => (Coin::Btc, Coin::Xbt),
    }
}

fn name(c: Coin) -> &'static str {
    match c {
        Coin::Xbt => "XBT",
        Coin::Btc => "BTC",
    }
}

fn coins(sats: u64) -> String {
    format!("{:.8}", sats as f64 / SATS as f64)
}

/// Held by the service during each round and by every command that spends: never both at once.
fn only_one() -> std::fs::File {
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(store_dir().join("lock")).expect("the lock file");
    f.lock().expect("the lock");
    f
}

type Coins = Vec<lazswap_bot::chain::Utxo>;

struct Ctx<'a> {
    bot: Bot<'a>,
    store: &'a Store,
    keys: WalletKeys,
    dry: bool,
}

impl Ctx<'_> {
    fn key(&self, c: Coin) -> [u8; 32] {
        parse_key(match c {
            Coin::Xbt => &self.keys.xbt,
            Coin::Btc => &self.keys.btc,
        })
    }

    fn address_of_key(&self, k: &[u8; 32]) -> String {
        let pk = sign::pubkey(k).expect("a valid key");
        self.bot.address(&sign::p2wpkh_script(&pk)).expect("an address")
    }

    fn wallet_address(&self, c: Coin) -> String {
        self.address_of_key(&self.key(c))
    }

    /// The wallet's spendable coins: confirmed ones, and unconfirmed change of its own payments.
    fn wallet_coins(&self, c: Coin) -> Result<Vec<lazswap_bot::chain::Utxo>, Error> {
        let all = self.bot.chain(c).utxos(&self.wallet_address(c))?;
        // Never a coin that a signed lock of the bot's spends, seen on chain yet or not (check 6, C10).
        let taken = self.reserved(true)?;
        Ok(all.into_iter().filter(|u| (u.confirmed || self.keys.own.contains(&u.txid.to_string())) && !taken.contains(&(u.txid, u.vout))).collect())
    }

    /// Coins spoken for: by swaps and listings, and by a payment on its way to the exchange.
    fn reserved(&self, listed: bool) -> Result<std::collections::HashSet<(bitcoin::Txid, u32)>, Error> {
        let mut out = self.bot.reserved_coins("", listed)?;
        out.extend(self.store.get::<rebalance::State>("rebalance")?.unwrap_or_default().coins());
        Ok(out)
    }

    fn balance(&self, c: Coin) -> Result<u64, Error> {
        Ok(self.bot.chain(c).utxos(&self.wallet_address(c))?.iter().map(|u| u.value).sum())
    }

    /// One transaction from the wallet to itself: `n` outputs of `sats` and the rest as change,
    /// all to the wallet's own address.
    fn split(&mut self, c: Coin, amounts: &[u64], from: Option<&[lazswap_bot::chain::Utxo]>) -> Result<(String, u64), Error> {
        use bitcoin::{absolute::LockTime, transaction::Version, Amount, OutPoint, Sequence, Transaction, TxIn, TxOut, Witness};
        let n = amounts.len();
        if n == 0 || n > 20 || amounts.iter().any(|a| *a < 100_000) {
            return Err(Error::Stop("split: 1 to 20 coins of at least 100,000 sats".into()));
        }
        let key = self.key(c);
        let pubkey = sign::pubkey(&key).map_err(|e| Error::Stop(format!("{e:?}")))?;
        let own = sign::p2wpkh_script(&pubkey);
        // From the coins given (those no listing is to be locked from), or any confirmed ones.
        let have: Vec<_> = match from {
            Some(coins) => coins.to_vec(),
            None => self.wallet_coins(c)?.into_iter().filter(|u| u.confirmed).collect(),
        };
        let rate = (self.bot.chain(c).fee_rate_own()? * 5 / 4).max(1000);
        let want: u64 = amounts.iter().sum();
        let fee_for = |inputs: usize| (rate * (11 + 68 * inputs as u64 + 31 * (n as u64 + 1))).div_ceil(1000);
        // As many coins as it takes, each counted with its own fee.
        let mut ins = pick(&have, want, MAX_INPUTS);
        while ins.iter().map(|u| u.value).sum::<u64>() < want + fee_for(ins.len()) {
            let more = pick(&have, want + fee_for(ins.len()), MAX_INPUTS);
            if more.len() <= ins.len() {
                break;
            }
            ins = more;
        }
        let total: u64 = ins.iter().map(|u| u.value).sum();
        let fee = fee_for(ins.len());
        if total < want + fee {
            return Err(Error::Retry(format!("the {} wallet's confirmed coins ({}) do not cover {} and the fee", name(c), coins(total), coins(want))));
        }
        let mut output: Vec<TxOut> = amounts.iter().map(|a| TxOut { value: Amount::from_sat(*a), script_pubkey: own.clone() }).collect();
        if total - want - fee >= wallet::DUST {
            output.push(TxOut { value: Amount::from_sat(total - want - fee), script_pubkey: own.clone() });
        }
        let mut tx = Transaction {
            version: Version::TWO,
            lock_time: LockTime::ZERO,
            input: ins.iter().map(|u| TxIn { previous_output: OutPoint { txid: u.txid, vout: u.vout }, script_sig: bitcoin::ScriptBuf::new(), sequence: Sequence::ENABLE_RBF_NO_LOCKTIME, witness: Witness::new() }).collect(),
            output,
        };
        let spent: Vec<TxOut> = ins.iter().map(|u| TxOut { value: Amount::from_sat(u.value), script_pubkey: own.clone() }).collect();
        for i in 0..tx.input.len() {
            let hash = c.sighash_p2wpkh_input(&tx, i, &pubkey, &spent).map_err(|e| Error::Stop(format!("{e:?}")))?;
            tx.input[i].witness = sign::p2wpkh_witness(&c.sign(&key, &hash).map_err(|e| Error::Stop(format!("{e:?}")))?, &pubkey);
        }
        // Every output pays the wallet itself: checked before anything is sent.
        if tx.output.iter().any(|o| o.script_pubkey != own) {
            return Err(Error::Stop("split: an output does not pay the wallet".into()));
        }
        let txid = tx.compute_txid().to_string();
        if self.dry {
            return Ok((format!("(dry) {txid}"), fee));
        }
        self.keys.own.push(txid.clone());
        self.store.put("wallet", &self.keys).map_err(|e| Error::Stop(e.to_string()))?;
        let sent = self.bot.chain(c).broadcast(&tx);
        if sent.accepted == 0 {
            return Err(Error::Retry(format!("could not send: {}", sent.errors.first().map_or("no explorer answered", |s| s))));
        }
        Ok((txid, fee))
    }

    /// Pays `amount` sats from the wallet to `address`, the change back to the wallet. `None`
    /// pays everything less the fee.
    fn pay(&mut self, c: Coin, address: &str, amount: Option<u64>) -> Result<String, Error> {
        let have = self.wallet_coins(c)?;
        let (tx, _) = self.build(c, address, amount, &have)?;
        let txid = tx.compute_txid().to_string();
        if self.dry {
            return Ok(format!("(dry) {txid}"));
        }
        // Remembered before it is sent: its change is the wallet's own.
        self.keys.own.push(txid.clone());
        let keep = self.keys.own.len().saturating_sub(200);
        self.keys.own.drain(..keep);
        self.store.put("wallet", &self.keys).map_err(|e| Error::Stop(e.to_string()))?;
        let sent = self.bot.chain(c).broadcast(&tx);
        if sent.accepted == 0 {
            return Err(Error::Retry(format!("could not send: {}", sent.errors.first().map_or("no explorer answered", |s| s))));
        }
        Ok(txid)
    }

    /// A signed payment from the given coins, not sent, and its fee.
    fn build(&self, c: Coin, address: &str, amount: Option<u64>, have: &Coins) -> Result<(bitcoin::Transaction, u64), Error> {
        self.build_at_most(c, address, amount, have, MAX_INPUTS)
    }

    /// As `build`, from at most `most` coins.
    fn build_at_most(&self, c: Coin, address: &str, amount: Option<u64>, have: &Coins, most: usize) -> Result<(bitcoin::Transaction, u64), Error> {
        let dest = self.bot.script(address).map_err(Error::Stop)?;
        // A little over the going rate: these payments are not urgent, but must not get stuck.
        let rate = (self.bot.chain(c).fee_rate_own()? * 5 / 4).max(1000);
        let key = self.key(c);
        let change = sign::p2wpkh_script(&sign::pubkey(&key).map_err(|e| Error::Stop(format!("{e:?}")))?);
        let tx = match amount {
            // The largest coins until the amount and a few inputs' fee are covered, not twenty
            // coins for a small top-up (bot audit 2026-12-02, M4); all of them only if that falls short.
            Some(a) => {
                let few = pick(have, a + rate * 400 / 1000 + wallet::DUST, most);
                match wallet::pay(c, &key, &few, dest.clone(), a, rate, change.clone()) {
                    Err(wallet::Error::Short(_)) => wallet::pay(c, &key, &pick(have, u64::MAX, most), dest, a, rate, change),
                    other => other,
                }
            }
            None => wallet::sweep(c, &key, &pick(have, u64::MAX, most), dest, rate),
        }
        .map_err(|e| Error::Retry(format!("the {} wallet cannot pay that: {e:?}", name(c))))?;
        let spent: u64 = tx.input.iter().filter_map(|i| have.iter().find(|u| u.txid == i.previous_output.txid && u.vout == i.previous_output.vout).map(|u| u.value)).sum();
        let fee = ledger::tx_fee(spent, &tx).unwrap_or(0);
        Ok((tx, fee))
    }
}

fn open_store() -> Store {
    let dir = std::env::var("SWAPBOT_DIR").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").expect("HOME")).join(".local/state/swapbot"));
    Store::open(&dir).expect("the store")
}

/// Mike's rule (2026-12-02): only wallets whose keys are backed up in his Proton Pass are used.
/// SWAPBOT_DIR/backed-up lists the fingerprints of the keys backed up (one per line,
/// `fingerprint()`); written after the backup has been read back and checked. A key not on it is
/// never funded, and the wallet's keys not being on it keeps the bot paused.
fn fingerprint(key_hex: &str) -> String {
    use bitcoin::hashes::{sha256, Hash};
    hex::encode(&sha256::Hash::hash(key_hex.as_bytes()).to_byte_array()[..8])
}

fn backed_up() -> std::collections::HashSet<String> {
    std::fs::read_to_string(store_dir().join("backed-up")).unwrap_or_default().lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
}

fn store_dir() -> PathBuf {
    std::env::var("SWAPBOT_DIR").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from(std::env::var("HOME").expect("HOME")).join(".local/state/swapbot"))
}

/// The wallet: one key per asset, the keys in Mike's Proton Pass ("LazSwap wallet keys"),
/// installed by hand. The bot never makes a wallet key (Mike 2026-12-02: one wallet per asset,
/// never one without its keys backed up in Proton Pass): with no wallet it stops.
fn load_keys(store: &Store) -> WalletKeys {
    match store.get::<WalletKeys>("wallet").expect("the wallet record") {
        Some(k) if k.xbt.len() == 64 && k.btc.len() == 64 => k,
        _ => {
            eprintln!("no wallet in SWAPBOT_DIR/wallet.json: install the keys from Proton Pass (\"LazSwap wallet keys\"); the bot never makes its own");
            std::process::exit(2);
        }
    }
}

fn ladder() -> Vec<(String, Side, u64)> {
    let path = store_dir().join("ladder.json");
    let specs: Vec<SlotSpec> = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(default_ladder);
    let mut out = Vec::new();
    for s in specs {
        let side = match s.side.as_str() {
            "sell_xbt" => Side::SellXbt,
            "buy_xbt" => Side::BuyXbt,
            other => panic!("ladder.json: side {other}"),
        };
        let size = (s.xbt * SATS as f64).round() as u64;
        // Listings are told apart by side and size: one of each.
        if out.iter().any(|(_, sd, sz): &(String, Side, u64)| *sd == side && *sz == size) {
            log(format!("ladder.json: a second {} listing of {} XBT is ignored", s.side, s.xbt));
            continue;
        }
        let mut n = format!("{}-{}", s.side.replace('_', "-"), size);
        while out.iter().any(|(x, _, _): &(String, Side, u64)| *x == n) {
            n.push('b');
        }
        out.push((n, side, size));
    }
    out
}

/// XBT value of a swap (what crosses the XBT side).
fn xbt_value(rec: &Record) -> u64 {
    if rec.terms.chain_b == Coin::Xbt {
        rec.terms.amount_b
    } else {
        rec.terms.amount_a
    }
}

/// The bot's price for a listing, as BTC per XBT.
fn listed_price(rec: &Record) -> f64 {
    if rec.terms.chain_b == Coin::Xbt {
        rec.terms.amount_a as f64 / rec.terms.amount_b as f64
    } else {
        rec.terms.amount_b as f64 / rec.terms.amount_a as f64
    }
}


fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let http = Arc::new(Ureq::new(Duration::from_secs(30)));
    let btc = Chain::new(Coin::Btc, &BTC_EXPLORERS, http.clone());
    let xbt = Chain::new(Coin::Xbt, &XBT_EXPLORERS, http.clone());
    let operator = std::fs::read_to_string(store_dir().join("operator")).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    let api_base = std::env::var("LAZSWAP_API").unwrap_or_else(|_| "https://swap.lazarus-xbt.xyz".into());
    let api = HttpApi::new(&api_base, operator.clone(), Duration::from_secs(60));
    let store = open_store();
    let clock = now;
    let bot = Bot { api: &api, btc: &btc, xbt: &xbt, store: &store, clock: &clock, network: Network::Bitcoin, conf_btc: 2, conf_xbt: 6, spare_wallet: true };
    let keys = load_keys(&store);
    let dry = args.iter().any(|a| a == "--dry");
    let mut ctx = Ctx { bot, store: &store, keys, dry };

    match args.first().map(String::as_str) {
        Some("address") => {
            println!("XBT {}", ctx.wallet_address(Coin::Xbt));
            println!("BTC {}", ctx.wallet_address(Coin::Btc));
        }
        Some("status") => status(&ctx),
        // The scoreboard: what the bot holds in XBT against what was put in (report.rs).
        Some("report") => match report_inputs(&ctx, now()) {
            Ok(i) => println!("{}", lazswap_bot::report::text(&i)),
            Err(e) => println!("the report could not be made: {e}"),
        },
        // Fingerprints (not keys) of every key in the store, to check against the Proton Pass
        // backup before writing SWAPBOT_DIR/backed-up.
        Some("fingerprints") => {
            println!("{} wallet XBT", fingerprint(&ctx.keys.xbt));
            println!("{} wallet BTC", fingerprint(&ctx.keys.btc));
        }
        // Splits the wallet's coins into `n` coins of `sats` each (and the rest), all at the
        // wallet's own address: several listings can then each be locked from a coin of their
        // own. No other key or address is involved.
        Some("split") => {
            let c = match args.get(1).map(String::as_str) {
                Some("xbt") => Coin::Xbt,
                Some("btc") => Coin::Btc,
                _ => return eprintln!("swapbot split <xbt|btc> <sats> <n>"),
            };
            let (Some(sats), Some(n)) = (args.get(2).and_then(|v| v.parse::<u64>().ok()), args.get(3).and_then(|v| v.parse::<usize>().ok())) else { return eprintln!("swapbot split <xbt|btc> <sats> <n>") };
            let _one = only_one();
            if let Err(why) = manual_ok(&ctx, c) {
                return eprintln!("refused: {why}");
            }
            match ctx.split(c, &vec![sats; n], None) {
                Ok((txid, _)) => println!("split {txid}"),
                Err(e) => eprintln!("{e}"),
            }
        }
        // After a person has looked at what the rebalancing stopped for.
        Some("resume") => {
            let _one = only_one();
            let s = store.get::<rebalance::State>("rebalance").expect("the rebalance record").unwrap_or_default();
            if !matches!(s, rebalance::State::Hold { .. }) {
                return eprintln!("rebalancing is not on hold");
            }
            store.put("rebalance", &s.resume(now())).expect("saving");
            println!("rebalancing goes on from where it stood");
        }
        Some("send") => {
            let c = match args.get(1).map(String::as_str) {
                Some("xbt") => Coin::Xbt,
                Some("btc") => Coin::Btc,
                _ => return eprintln!("swapbot send <xbt|btc> <address> <sats|all>"),
            };
            let (Some(addr), Some(amount)) = (args.get(2), args.get(3)) else { return eprintln!("swapbot send <xbt|btc> <address> <sats|all>") };
            let amount = if amount == "all" { None } else { Some(amount.parse::<u64>().expect("sats")) };
            let _one = only_one();
            if let Err(why) = manual_ok(&ctx, c) {
                return eprintln!("refused: {why}");
            }
            match ctx.pay(c, addr, amount) {
                Ok(txid) => println!("sent {txid}"),
                Err(e) => eprintln!("{e}"),
            }
        }
        // Coins at the BTC wallet's address that are also unspent on the XBT chain (they come from
        // before the split, or from a payment someone copied there). The bot never spends such a
        // coin on Bitcoin by itself: what it signs there could be copied onto XBT. This moves the
        // XBT copies to the XBT wallet, signed the XBT way, which Bitcoin does not accept; after
        // it the Bitcoin coins have no twin and are used again (deep review, 2026-12-05: a
        // counterparty could freeze the bot's small BTC float this way, with only a log line).
        Some("sweep-twins") => {
            let _one = only_one();
            let xbt = ctx.bot.chain(Coin::Xbt);
            let twins: Coins = match xbt.utxos(&ctx.wallet_address(Coin::Btc)) {
                Ok(us) => us.into_iter().filter(|u| u.confirmed && u.value >= wallet::DUST).collect(),
                Err(e) => return eprintln!("the XBT chain cannot be read: {e}"),
            };
            if twins.is_empty() {
                return println!("no coin at the BTC wallet's address is unspent on the XBT chain");
            }
            let total: u64 = twins.iter().map(|u| u.value).sum();
            let dest = match ctx.bot.script(&ctx.wallet_address(Coin::Xbt)) {
                Ok(d) => d,
                Err(e) => return eprintln!("{e}"),
            };
            let rate = match xbt.fee_rate_own() {
                Ok(r) => (r * 5 / 4).max(1000),
                Err(e) => return eprintln!("no XBT fee rate: {e}"),
            };
            // The BTC wallet's key, on the XBT chain: the same address holds the copies there.
            match wallet::sweep(Coin::Xbt, &ctx.key(Coin::Btc), &pick(&twins, u64::MAX, 20), dest, rate) {
                Ok(tx) => {
                    let sent = xbt.broadcast(&tx);
                    println!("{} of {} coin(s) ({} sats of XBT at the address in all), to the XBT wallet: {} ({} explorers took it{})", twins.len().min(20), twins.len(), total, tx.compute_txid(), sent.accepted, sent.errors.first().map(|e| format!("; {e}")).unwrap_or_default());
                }
                Err(e) => eprintln!("cannot sweep: {e:?}"),
            }
        }
        Some("run") => {
            if operator.is_none() {
                log("warning: no operator code in SWAPBOT_DIR/operator; re-listing is limited to 10 an hour");
            }
            let mut state = LoopState::default();
            loop {
                if let Err(e) = round(&mut ctx, &mut state) {
                    log(format!("round failed: {e}"));
                }
                if dry {
                    break;
                }
                std::thread::sleep(Duration::from_secs(LOOP_SECS));
            }
        }
        _ => eprintln!("swapbot address | status | run [--dry] | send <xbt|btc> <address> <sats|all> | sweep-twins"),
    }
}

/// A command typed by a person may spend a wallet only if its keys are backed up (check 6, C9)
/// and nothing of that coin is on the board or in a swap: those coins are promised (C10).
/// (`send all` moves at most 20 coins at a time; run it again for more.)
fn manual_ok(ctx: &Ctx, c: Coin) -> Result<(), String> {
    let saved = backed_up();
    if !saved.contains(&fingerprint(&ctx.keys.xbt)) || !saved.contains(&fingerprint(&ctx.keys.btc)) {
        return Err("the wallet's keys are not marked as backed up in Proton Pass (SWAPBOT_DIR/backed-up)".into());
    }
    if !store_dir().join("PAUSE").exists() {
        return Err("pause the bot first (create SWAPBOT_DIR/PAUSE)".into());
    }
    let live = ctx.bot.records().map_err(|e| e.to_string())?.into_iter().filter(|r| r.terms.chain_b == c && !r.phase.is_final()).count()
        + ctx.bot.purchases().map_err(|e| e.to_string())?.into_iter().filter(|p| p.terms.chain_a == c && !p.phase.is_final()).count();
    if live > 0 {
        return Err(format!("{live} listing(s) or swap(s) are backed by the {} wallet right now: pause the bot (PAUSE file) and let them end first", name(c)));
    }
    Ok(())
}

fn status(ctx: &Ctx) {
    let saved = backed_up();
    println!("wallet keys backed up: {}", saved.contains(&fingerprint(&ctx.keys.xbt)) && saved.contains(&fingerprint(&ctx.keys.btc)));
    for c in [Coin::Xbt, Coin::Btc] {
        match ctx.balance(c) {
            Ok(b) => println!("wallet {} {} at {}", name(c), coins(b), ctx.wallet_address(c)),
            Err(e) => println!("wallet {}: {e}", name(c)),
        }
    }
    if let Ok(Some(f)) = ctx.store.get::<rebalance::Float>("exchange-float") {
        if f.pair() != (0, 0) {
            println!("at the exchange (the hedging float, by the bot's books): {} XBT, {} BTC", coins(f.xbt), coins(f.btc));
        }
    }
    let recs = ctx.bot.records().unwrap_or_default();
    for (slot, side, size) in ladder() {
        let (cb, _) = coin_of(side);
        let k = ctx.key(cb);
        let live: Vec<&Record> = recs.iter().filter(|r| r.deposit_key == k && r.terms.chain_b == cb && xbt_value(r) == size && !r.phase.is_final()).collect();
        let what = live.first().map_or("no listing".to_string(), |r| format!("{} {:?} at {:.8} BTC/XBT: {}", r.id, r.phase, listed_price(r), r.note));
        println!("listing {slot} ({:?} {} XBT, backed by the {} wallet): {what}", side, coins(size), name(cb));
    }
    for r in recs.iter().filter(|r| !r.phase.is_final() && r.phase != Phase::Listed) {
        println!("swap {} {:?}: {}", r.id, r.phase, r.note);
    }
}


/// What the service keeps between rounds and across restarts.
#[derive(Serialize, Deserialize, Default)]
struct Saved {
    /// When a trustworthy price was last read (bot audit M5: kept across restarts).
    last_price: u64,
    /// When the bot first ran: the start of its record for `limits`.
    started: u64,
    /// Per slot, recent quotes: (time, the amount that moves with the price). The listing uses
    /// the one worst for the bot over `WINDOW` (bot audit H2).
    history: HashMap<String, Vec<(u64, u64)>>,
    /// The market's mid each round, for a day: what a lock is booked at (review 3, R3).
    #[serde(default)]
    mids: Vec<(u64, f64)>,
    /// When each wallet's coins were last reshaped (a payment to itself).
    #[serde(default)]
    shaped: HashMap<String, u64>,
    /// Each wallet's coins as last read (XBT sats, BTC sats), coins on their way back from the
    /// exchange counted as home: the open-loss guard runs before this round's read.
    #[serde(default)]
    held: Option<(u64, u64)>,
    /// When `held` was read: older than `HELD_FRESH`, the whole open position counts.
    #[serde(default)]
    held_at: u64,
    /// The day (days since 1970) whose report has been mailed, and when a mail was last tried.
    #[serde(default)]
    report_day: u64,
    #[serde(default)]
    report_tried: u64,
}

/// The hour (UTC) after which the day's report is mailed, and how long before a failed mail is
/// tried again.
const REPORT_HOUR: u64 = 13;
const REPORT_RETRY: u64 = 3600;

/// What the operator has recorded as put into the wallets, in sats (`baseline.json`).
#[derive(Serialize, Deserialize)]
struct Baseline {
    #[serde(default)]
    xbt: u64,
    #[serde(default)]
    btc: u64,
}

/// Everything the report is made from (report.rs), read from the bot's own records. `wallet`: the
/// two wallets as just read (XBT sats, BTC sats). The mid is the newest the service has kept.
fn report_inputs(ctx: &Ctx, t: u64) -> Result<lazswap_bot::report::Inputs, Error> {
    use lazswap_bot::report::{Inputs, Row, Trade};
    let saved: Saved = ctx.store.get("state")?.unwrap_or_default();
    let mid = saved.mids.last().map_or(0.0, |m| m.1);
    let (recs, takes) = (ctx.bot.records()?, ctx.bot.purchases()?);
    // Both wallets, every coin with those not yet in a block. A transaction is home when the
    // wallet read here shows a coin of it, or when it is in a block (its coin may be spent on).
    let coins = (ctx.bot.chain(Coin::Xbt).utxos(&ctx.wallet_address(Coin::Xbt))?, ctx.bot.chain(Coin::Btc).utxos(&ctx.wallet_address(Coin::Btc))?);
    let wallet = (coins.0.iter().map(|u| u.value).sum::<u64>(), coins.1.iter().map(|u| u.value).sum::<u64>());
    let home = |xbt: bool, txid: &str| -> bool {
        let Ok(id) = txid.parse::<bitcoin::Txid>() else { return false };
        let (c, us) = if xbt { (Coin::Xbt, &coins.0) } else { (Coin::Btc, &coins.1) };
        us.iter().any(|u| u.txid == id) || matches!(ctx.bot.chain(c).tx(&id), Ok(Some(s)) if s.confirmations > 0)
    };
    // A coin the wallet read here still shows: a payment that spends it has not left the balance.
    let unspent = |xbt: bool, txid: &str, vout: u32| -> bool {
        let us = if xbt { &coins.0 } else { &coins.1 };
        us.iter().any(|u| u.vout == vout && u.txid.to_string() == txid)
    };
    let due = lazswap_bot::report::due(&lazswap_bot::report::expected(&recs, &takes), home, unspent);
    let state: rebalance::State = ctx.store.get("rebalance")?.unwrap_or_default();
    let float: rebalance::Float = ctx.store.get("exchange-float")?.unwrap_or_default();
    // The batch away: nothing while its payment there has not left the wallet as read, and
    // less every withdrawal that is home (one the chain showed paid, or whose transaction is).
    let back: Vec<(bool, u64, bool)> = state.withdrawals().into_iter().map(|(xbt, sats, txid, got)| (xbt, sats, got || txid.is_some_and(|t| home(xbt, t)))).collect();
    let leaving = state.deposit().is_some_and(|(tx, c, _)| tx.input.iter().any(|i| unspent(c == Coin::Xbt, &i.previous_output.txid.to_string(), i.previous_output.vout)));
    let batch = if leaving { 0 } else { state.batch().map_or(0, |b| lazswap_bot::report::batch_left(b.xbt_value, b.mid, &back)) };
    let take_ids: Vec<String> = takes.iter().map(|p| p.id.clone()).collect();
    let (mut ledger, mut entries) = (Vec::new(), HashMap::new());
    for k in ctx.store.keys("ledger-")? {
        if let Some(e) = ctx.store.get::<Entry>(&k)? {
            let id = k.trim_start_matches("ledger-").trim_end_matches("-end").to_string();
            let row = if id.starts_with("rebal-") { Row::Exchange } else if id.starts_with("fee-") { Row::Fee } else if take_ids.contains(&id) { Row::Take } else { Row::Swap };
            ledger.push((e.time, row, e.pnl_xbt));
            if !k.ends_with("-end") {
                entries.insert(id, e.mid);
            }
        }
    }
    // The bot's own listings that a buyer paid for, each at its price and the mid it was booked at.
    let (mut sold, mut bought) = (Vec::new(), Vec::new());
    for r in recs.iter().filter(|r| r.lock_b_tx.is_some() && !matches!(r.phase, Phase::Refunded | Phase::Expired | Phase::Cancelled | Phase::Lost)) {
        let Some(time) = r.locked_at.or(r.paid_at) else { continue };
        let trade = Trade { time, xbt: xbt_value(r), price: listed_price(r), mid: entries.get(&r.id).copied().unwrap_or(0.0) };
        if r.terms.chain_b == Coin::Xbt { sold.push(trade) } else { bought.push(trade) }
    }
    // And other people's listings the bot took, once the seller had locked for them.
    for p in takes.iter().filter(|p| matches!(p.phase, buyer::Phase::Claiming | buyer::Phase::Done) && p.got != Some(0)) {
        let (a, b) = (p.terms.amount_a as f64, p.terms.amount_b as f64);
        let sells = p.terms.chain_a == Coin::Xbt;
        let trade = Trade { time: p.created, xbt: p.xbt(), price: if sells { b / a } else { a / b }, mid: p.mid };
        if sells { sold.push(trade) } else { bought.push(trade) }
    }
    let mut batches = Vec::new();
    for k in ctx.store.keys("rebal-")? {
        if let Some(r) = ctx.store.get::<Rebalanced>(&k)? {
            if r.bought + r.sold > 0 {
                batches.push((if r.ended > 0 { r.ended } else { r.time }, r.bought + r.sold));
            }
        }
    }
    Ok(Inputs { now: t, mid, wallet, float: float.pair(), due, batch, baseline: ctx.store.get::<Baseline>("baseline")?.map(|b| (b.xbt, b.btc)), ledger, sold, bought, batches })
}

/// How old the last read of the wallets may be for the loss pause to use it (review 48, Kimi).
const HELD_FRESH: u64 = 600;

/// A finished swap, marked to the market when it finished.
#[derive(Serialize, Deserialize)]
struct Entry {
    time: u64,
    xbt: u64,
    pnl_xbt: i64,
    mid: f64,
}

#[derive(Default)]
struct LoopState {
    notes: HashMap<String, (Phase, String)>,
    said_no_exchange: bool,
}

/// Quotes are taken as the worst for the bot over this long, so that a price someone props up
/// on the exchange has to stay there, open to be filled, for all of it.
const WINDOW: u64 = 15 * 60;
/// After a start or a gap, no listing until the whole window has been watched (re-audit N2).
const WARMUP: u64 = WINDOW;
/// Each listing's life on the board (the server's ttl): a price good for this long and no longer.
const LISTING_LIFE: u64 = 45 * 60;
/// The server takes no new hold in a listing's last 20 minutes (RESERVE_SECS), so a listing is
/// replaced by a fresh one (same deposit) once it has less than this left: holdable all along.
const REFRESH_LEFT: u64 = 25 * 60;
/// The exchange's XBT/BTC mid must be within this of XBT/USDT over BTC/USDT.
const CROSS_BAND: f64 = 0.05;

fn cross_mid(http: &Ureq) -> Result<f64, String> {
    use lazswap_bot::chain::Http;
    let mid = |sym: &str| -> Result<f64, String> {
        let body = http.get(&format!("{}/market/getbysymbol/{sym}", nonkyc::API))?.ok_or("not found")?;
        let v: serde_json::Value = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let f = |k: &str| v[k].as_str().and_then(|x| x.parse::<f64>().ok()).filter(|x| x.is_finite() && *x > 0.0);
        match (f("bestBid"), f("bestAsk")) {
            (Some(b), Some(a)) if a >= b => Ok((a + b) / 2.0),
            _ => Err(format!("{sym}: no book")),
        }
    };
    Ok(mid("XBT_USDT")? / mid("BTC_USDT")?)
}

/// Asks for a person: in the log, and by mail through the server (once a day for the same text).
fn alert(ctx: &Ctx, text: &str) {
    log(format!("ATTENTION: {text}"));
    let k = format!("alert-{}", fingerprint(text));
    if ctx.dry || ctx.store.get::<u64>(&k).ok().flatten().is_some_and(|at| at + 86_400 > now()) {
        return;
    }
    match ctx.bot.api.call("POST", "/api/operator/alert", Some(serde_json::json!({"text": text.chars().take(1000).collect::<String>()})), None) {
        Ok(_) => {
            let _ = ctx.store.put(&k, &now());
        }
        Err(e) => log(format!("the alert could not be mailed: {}", e.message)),
    }
}

fn round(ctx: &mut Ctx, st: &mut LoopState) -> Result<(), Error> {
    let _one = only_one();
    let t = now();
    let pause_file = store_dir().join("PAUSE");
    let mut saved: Saved = ctx.store.get("state")?.unwrap_or_default();
    if saved.started == 0 {
        saved.started = t;
    }
    let mut paused = pause_file.exists();
    let saved_keys = backed_up();
    if !saved_keys.contains(&fingerprint(&ctx.keys.xbt)) || !saved_keys.contains(&fingerprint(&ctx.keys.btc)) {
        log("the wallet's keys are not marked as backed up in Proton Pass (SWAPBOT_DIR/backed-up): staying paused");
        paused = true;
    }

    // 1. Every swap in flight moves on. While paused, a buyer who has just paid is declined (its
    //    payment signed straight back) rather than left waiting a day or two for its refund.
    for mut rec in ctx.bot.records()? {
        if rec.phase.is_final() {
            continue;
        }
        if !ctx.dry {
            let r = if paused && rec.phase == Phase::Taken { ctx.bot.decline(&mut rec, "the bot is paused") } else { ctx.bot.step(&mut rec) };
            match r {
                Err(Error::Stop(e)) => alert(ctx, &format!("swap {} ({:?}): {e}", rec.id, rec.phase)),
                Err(e) => log(format!("{} {:?}: {e}", rec.id, rec.phase)),
                Ok(()) => {}
            }
        }
        // A swap still open six hours past the buyer's refund time has gone wrong somewhere: a
        // person looks (deep review, 2026-12-05: a loss was never noticed, in either role).
        if !rec.phase.is_final() && rec.pay_deadline.is_some_and(|d| t > d as u64 + 6 * 3600) {
            alert(ctx, &format!("swap {} is still {:?} six hours past the buyer's refund time: check both locks by hand", rec.id, rec.phase));
        }
        let now_note = (rec.phase, rec.note.clone());
        if st.notes.get(&rec.id) != Some(&now_note) {
            log(format!("{} {:?}: {}", rec.id, rec.phase, rec.note));
            st.notes.insert(rec.id.clone(), now_note);
        }
    }
    if !ctx.dry {
        if let Err(e) = ctx.bot.adopt_pending() {
            log(format!("pending listings: {e}"));
        }
    }
    for mut p in ctx.bot.purchases()? {
        if p.phase.is_final() || ctx.dry {
            continue;
        }
        match ctx.bot.take_step(&mut p) {
            Err(Error::Stop(e)) => alert(ctx, &format!("purchase {} ({:?}): {e}", p.id, p.phase)),
            Err(e) => log(format!("purchase {} {:?}: {e}", p.id, p.phase)),
            Ok(()) => {}
        }
        if !p.phase.is_final() && t > p.taker.refund_time() as u64 + 6 * 3600 {
            alert(ctx, &format!("purchase {} is still {:?} six hours past its refund time: check both locks by hand", p.id, p.phase));
        }
        let now_note = (Phase::Listed, format!("{:?}: {}", p.phase, p.note));
        if st.notes.get(&format!("take-{}", p.id)) != Some(&now_note) {
            log(format!("purchase {} {:?}: {}", p.id, p.phase, p.note));
            st.notes.insert(format!("take-{}", p.id), now_note);
        }
    }
    let recs = ctx.bot.records()?;
    let takes = ctx.bot.purchases()?;

    // 2. Chains and price. Any of them unreadable means no new prices (fail closed, M5).
    let fees = match (ctx.bot.fee_rate(Coin::Btc), ctx.bot.fee_rate(Coin::Xbt)) {
        (Ok(btc), Ok(xbt)) => Some(Fees { btc, xbt }),
        (a, b) => {
            log(format!("chains: {:?} {:?}", a.err().map(|e| e.to_string()), b.err().map(|e| e.to_string())));
            None
        }
    };
    let cfg = Config::default();
    let http = Ureq::new(Duration::from_secs(20));
    let cross_seen = std::cell::Cell::new(None::<f64>);
    let book = nonkyc::snapshot(&http).map_err(|e| e.to_string()).and_then(|(raw, market, assets)| {
        let b = price::read_book(&raw, &market, t, &cfg).map_err(|e| e.to_string())?;
        let cross = cross_mid(&http)?;
        cross_seen.set(Some(cross));
        if (b.mid / cross - 1.0).abs() > CROSS_BAND {
            return Err(format!("XBT/BTC mid {:.8} is more than {}% from XBT/USDT over BTC/USDT ({cross:.8})", b.mid, CROSS_BAND * 100.0));
        }
        Ok((b, assets))
    });
    let book = match book {
        Ok(b) => {
            saved.last_price = t;
            saved.mids.push((t, b.0.mid));
            saved.mids.retain(|(at, _)| at + 26 * 3600 > t);
            Some(b)
        }
        Err(e) => {
            log(format!("no price: {e}"));
            None
        }
    };
    let stale = t.saturating_sub(saved.last_price) > PRICE_GRACE;

    // 3. The ledger (re-audit N1, review 3 R3): each swap booked when the bot signed its lock,
    //    at the market of that moment, with the real fees of its own transactions; see ledger.rs.
    if let Some((b, _)) = &book {
        for r in recs.iter().filter(|r| r.lock_b_tx.is_some()) {
            let (ca, cb) = (r.terms.chain_a, r.terms.chain_b);
            let lock_tx = r.lock_b_tx.as_ref().expect("filtered");
            let lock_in: u64 = r.coins.iter().filter(|u| lock_tx.input.iter().any(|i| i.previous_output.txid == u.txid && i.previous_output.vout == u.vout)).map(|u| u.value).sum();
            let Some(lock_fee) = ledger::tx_fee(lock_in, lock_tx) else {
                log(format!("ledger {}: the lock's inputs are not all known; not booked", r.id));
                continue;
            };
            let k = format!("ledger-{}", r.id);
            let commit = match ctx.store.get::<Entry>(&k)? {
                Some(e) => e,
                None => {
                    let pnl_at = |m: f64| ledger::commit_pnl(ca, r.terms.amount_a, cb, r.terms.amount_b, lock_fee, m);
                    let mid = ledger::commit_mid(r.locked_at, &saved.mids, b.mid, pnl_at);
                    let e = Entry { time: r.locked_at.unwrap_or(t), xbt: xbt_value(r), pnl_xbt: pnl_at(mid), mid };
                    log(format!("ledger {}: committed {} XBT, {:+} sats of XBT at mid {:.8}", r.id, coins(e.xbt), e.pnl_xbt, mid));
                    if !ctx.dry {
                        ctx.store.put(&k, &e)?;
                    }
                    e
                }
            };
            let endk = format!("ledger-{}-end", r.id);
            if !matches!(r.phase, Phase::Done | Phase::Refunded | Phase::Expired | Phase::Lost) || ctx.store.get::<Entry>(&endk)?.is_some() {
                continue;
            }
            // The real fee of the transaction that ended it.
            let end = match r.phase {
                Phase::Done => r.payout_txid.and_then(|id| ctx.bot.chain(ca).tx(&id).ok().flatten()).and_then(|s| ledger::tx_fee(r.terms.amount_a, &s.tx)).map(|f| End::Done { payout_fee: f }),
                Phase::Refunded => r.refund_tx.as_ref().and_then(|tx| ledger::tx_fee(r.terms.amount_b, tx)).map(|f| End::Refunded { lock_fee, refund_fee: f }),
                Phase::Lost => Some(End::Lost { amount_a: r.terms.amount_a }),
                _ => r.void_confirmed.or_else(|| r.void_candidates().into_iter().find(|id| ctx.bot.chain(cb).tx(id).ok().flatten().is_some_and(|s| s.confirmations >= 2))).and_then(|id| if r.void_tx.as_ref().is_some_and(|v| v.compute_txid() == id) { r.void_tx.clone() } else { ctx.bot.chain(cb).tx(&id).ok().flatten().map(|s| s.tx) }).and_then(|tx| ledger::tx_fee(lock_in, &tx)).map(|f| End::Voided { void_fee: f }),
            };
            let Some(end) = end else {
                log(format!("ledger {}: the {:?} transaction cannot be read yet; booking later", r.id, r.phase));
                continue;
            };
            // A lost sale (review 64): what was owed is taken back at the mid its booking counted it
            // at, so the two entries together are exactly what was given and its lock's fee; and
            // it is dated now, when it became known (a buyer's refund comes a day or two after the
            // lock), so that the day's loss pause sees it.
            let lost = r.phase == Phase::Lost;
            let (end_mid, end_time) = if lost { (commit.mid, t) } else { (b.mid, commit.time) };
            let pnl = ledger::end_pnl(commit.pnl_xbt, end, ca, cb, end_mid);
            log(format!("ledger {}: ended {:?}, {:+} sats of XBT", r.id, end, pnl));
            if !ctx.dry {
                ctx.store.put(&endk, &Entry { time: end_time, xbt: 0, pnl_xbt: pnl, mid: end_mid })?;
            }
        }
    }
    // Listings the bot took: what came back against what was paid, at the mid when taken.
    if let Some((b, _)) = &book {
        for p in takes.iter().filter(|p| p.phase.is_final()) {
            let k = format!("ledger-take-{}", p.id);
            if ctx.store.get::<Entry>(&k)?.is_some() {
                continue;
            }
            let mid = if p.mid > 0.0 { p.mid } else { b.mid };
            let v = |c: Coin, s: u64| ledger::to_xbt(c, s as f64, mid);
            let paid = v(p.terms.chain_a, p.terms.amount_a + p.pay_fee);
            // What really came back: the claim's output, or the payment less its way back's real fee
            // (review 9, R9-2).
            let got = match p.phase {
                buyer::Phase::Done => p.got.map_or(0.0, |g| v(p.terms.chain_b, g)),
                _ => p.returned.as_ref().map_or(0.0, |tx| v(p.terms.chain_a, tx.output.iter().map(|o| o.value.to_sat()).sum())),
            };
            // Booked when it ends, so that a loss counts in the day it is known, not the day it began.
            // A rebalancing take books its gain or loss but no volume (Mike, 2026-12-05).
            let e = Entry { time: t, xbt: if p.rebalance { 0 } else { p.xbt() }, pnl_xbt: (got - paid).round() as i64, mid };
            log(format!("ledger take {}: {:?}, {:+} sats of XBT", p.id, p.phase, e.pnl_xbt));
            if !ctx.dry {
                ctx.store.put(&k, &e)?;
            }
        }
    }
    // One trade per swap for the limits: its volume, and its net result so far.
    let mut by_swap: HashMap<String, limits::Trade> = HashMap::new();
    let mut last_row: HashMap<String, u64> = HashMap::new();
    for k in ctx.store.keys("ledger-")? {
        if let Some(e) = ctx.store.get::<Entry>(&k)? {
            let id = k.trim_start_matches("ledger-").trim_end_matches("-end").to_string();
            let tr = by_swap.entry(id.clone()).or_insert(limits::Trade { time: e.time, xbt: 0, pnl_xbt: 0 });
            tr.xbt += e.xbt;
            tr.pnl_xbt += e.pnl_xbt;
            tr.time = tr.time.min(e.time);
            let last = last_row.entry(id).or_insert(e.time);
            *last = (*last).max(e.time);
        }
    }
    // A swap that ended in a loss counts at the time the loss became known, its latest row, not at
    // its lock (review 65: a sale lost when the buyer's refund came, a day or two after the lock,
    // fell outside the day the pause looks back over). Its volume stays with it; a swap that
    // gained keeps its first time, as before.
    for (id, tr) in by_swap.iter_mut() {
        if tr.pnl_xbt < 0 {
            tr.time = last_row.get(id).copied().unwrap_or(tr.time).max(tr.time);
        }
    }
    let lim = limits::Limits::default();
    let trades: Vec<limits::Trade> = by_swap.into_values().collect();
    // What the open position would lose if undone now counts too: a market that has moved past the
    // bot's sales is a loss before any refill books it (review 9b, B9-1).
    let mut side_stopped: Option<Side> = None;
    if let Some((b, _)) = &book {
        let (deals, net, _) = position(ctx)?;
        let side = |sold: bool| deals.iter().filter(|d| d.1 == sold).map(|d| (d.2, d.3)).collect::<Vec<_>>();
        let sold = net > 0;
        // Only what the bot holds beyond its targets counts (price::targets: the fixed BTC float,
        // outside its band, and the rest in XBT): that is the inventory a market maker is meant to
        // hold, and a price move on it is not a trading loss. Before the first read, all of it.
        let held = saved.held.filter(|_| t.saturating_sub(saved.held_at) <= HELD_FRESH);
        let counted = limits::beyond_target(net.unsigned_abs() as u64, sold, held, b.mid);
        let gap = rebalance::open_loss(&side(sold), counted, sold, b.mid);
        if gap > 0 {
            if gap * 4 > lim.loss_per_day {
                log(format!("the open position ({} XBT {}) would lose {} XBT if undone now", coins(net.unsigned_abs() as u64), if sold { "sold" } else { "bought" }, coins(gap)));
            }
            // Not a booked loss, and under the no-loss rule never taken: it does not pause the bot
            // (Mike, 2026-12-06: "stop selling only"). Past the limit it stops new listings on
            // the side that would add to the position, so the bot gives up no more of that coin
            // into the move; its other side, the refill bid and the takes, which undo the
            // position, go on. Losses the ledger has booked still pause the whole bot, below.
            let mut marked = trades.clone();
            marked.push(limits::Trade { time: t, xbt: 0, pnl_xbt: -(gap as i64) });
            if matches!(limits::allowed(0, &marked, u64::MAX, saved.started, &[], t, &lim), limits::Verdict::Pause(_)) {
                side_stopped = Some(if sold { Side::SellXbt } else { Side::BuyXbt });
                log(format!("the open position's loss if undone now ({} XBT) is past the day's limit: no new {} listings until it eases", coins(gap), if sold { "sell" } else { "buy" }));
            }
        }
    }
    if let limits::Verdict::Pause(why) = limits::allowed(0, &trades, u64::MAX, saved.started, &[], t, &lim) {
        if !paused {
            alert(ctx, &format!("loss limit: {why}; the bot has paused itself (remove {} to go on)", pause_file.display()));
            if !ctx.dry {
                std::fs::write(&pause_file, format!("loss limit at {t}: {why}\n")).map_err(|e| Error::Stop(e.to_string()))?;
            }
        }
        paused = true;
    }

    // 4. The day's volume, counted ahead (bot audit H3): every swap a buyer paid for in the last
    //    24 hours, plus every listing on the board now, plus the one about to be made.
    // Each buyer payment counts at its own time (review 3, R2); a take seen but not yet read
    // counts too.
    let mut day_paid: u64 = 0;
    for r in &recs {
        let times = r.payment_times();
        let recent = times.iter().filter(|at| *at + 86_400 > t).count() as u64;
        // A record from before payments were kept: its one payment, by its last change.
        let legacy = (times.is_empty() && r.lock_a_txid.is_some() && r.updated + 86_400 > t) as u64;
        day_paid += (recent + legacy) * xbt_value(r);
    }
    // Takes that rebalance the wallets do not count toward the day's volume (Mike, 2026-12-05).
    day_paid += takes.iter().filter(|p| p.created + 86_400 > t && !p.rebalance).map(|p| p.xbt()).sum::<u64>();
    let mut on_board: u64 = recs.iter().filter(|r| r.phase == Phase::Listed).map(xbt_value).sum();

    let stop_why = if paused {
        Some("paused".to_string())
    } else if stale {
        Some("no trustworthy price".to_string())
    } else if fees.is_none() {
        Some("the chains cannot be read".to_string())
    } else {
        None
    };

    // Mike (2026-12-02): only the two wallets in his Proton Pass note "LazSwap wallet keys" are
    // used, and every listing is backed by its coin's wallet. Each wallet's coins are read once a
    // round: `spare` are the confirmed ones worth spending that nothing has a claim to.
    let ladder = ladder();
    let taken_coins = ctx.reserved(true)?;
    let mut wallets: HashMap<&str, (u64, u64)> = HashMap::new();
    let mut spare: HashMap<&str, Coins> = HashMap::new();
    let mut there: std::collections::HashSet<(bitcoin::Txid, u32)> = Default::default();
    // Replay (Mike, 2026-12-04; PR #885 review): a BTC coin whose very outpoint is also unspent on
    // the XBT chain (a payment from before the fork, or one replayed there) would let a lock the
    // bot signs on Bitcoin be replayed onto XBT, locking the twin there too. Such coins are never
    // spent automatically. The BTC wallet's address is the same on both chains, so one read finds
    // them. Unreadable: no BTC is spent this round.
    let twins: Option<std::collections::HashSet<(bitcoin::Txid, u32)>> = match ctx.bot.chain(Coin::Xbt).utxos(&ctx.wallet_address(Coin::Btc)) {
        Ok(us) => Some(us.into_iter().map(|u| (u.txid, u.vout)).collect()),
        Err(e) => {
            log(format!("the BTC wallet's coins cannot be checked for twins on the XBT chain ({e}); no BTC is spent this round"));
            None
        }
    };
    // Every coin of each wallet as read this round: a listing taken off the board gives its
    // coins back from here, so its replacement can be made in the same round (note 11).
    let mut read: HashMap<&str, Coins> = HashMap::new();
    for c in [Coin::Xbt, Coin::Btc] {
        match ctx.bot.chain(c).utxos(&ctx.wallet_address(c)) {
            Ok(us) => {
                let us: Coins = us.into_iter().filter(|u| u.value >= wallet::DUST).collect();
                let all = us.clone();
                let confirmed = us.iter().filter(|u| u.confirmed).map(|u| u.value).sum::<u64>();
                wallets.insert(name(c), (confirmed, us.iter().map(|u| u.value).sum::<u64>()));
                there.extend(us.iter().map(|u| (u.txid, u.vout)));
                let twin_free = |u: &lazswap_bot::chain::Utxo| c != Coin::Btc || twins.as_ref().is_some_and(|t| !t.contains(&(u.txid, u.vout)));
                let (free, twinned): (Coins, Coins) = us.into_iter().filter(|u| u.confirmed && !taken_coins.contains(&(u.txid, u.vout))).partition(twin_free);
                if c == Coin::Btc && twins.is_some() && !twinned.is_empty() {
                    log(format!("{} BTC coin(s) also unspent on the XBT chain are left alone (replay)", twinned.len()));
                    // A person is told, once a day for the same coins: they are out of use until
                    // their XBT copies are moved (`swapbot sweep-twins`).
                    let sats: u64 = twinned.iter().map(|u| u.value).sum();
                    alert(ctx, &format!("{} coin(s) in the bot's BTC wallet, {} sats, are also unspent on the XBT chain and are not being used (a payment made from them could be copied there). To free them: swapbot sweep-twins", twinned.len(), sats));
                }
                spare.insert(name(c), free);
                read.insert(name(c), all);
            }
            Err(e) => log(format!("the {} wallet is unreadable: {e}", name(c))),
        }
    }
    let stock: HashMap<&str, u64> = wallets.iter().map(|(k, v)| (*k, v.1)).collect();
    // Kept for the next round's open-loss guard, which runs before the wallets are read.
    // While a rebalancing batch is away, or the record cannot be read, nothing is kept and the
    // whole open position counts next round.
    saved.held = None;
    if let (Some(x), Some(btc), Ok((_, _, back)), Ok(st)) = (wallets.get("XBT"), wallets.get("BTC"), position(ctx), ctx.store.get::<rebalance::State>("rebalance")) {
        // Only with every coin at home: a batch away in any state cannot be counted exactly, and
        // then nothing is kept (reviews 48, 49, 50).
        if st.unwrap_or_default().all_home() {
            saved.held = Some((x.1 + back.0, btc.1 + back.1));
            saved.held_at = t;
        }
    }
    // Confirmed coins only, for the 35% floor: a coin on its way in neither adds to what a wallet
    // can give nor to the total it is measured against (review 15).
    let firm: HashMap<&str, u64> = wallets.iter().map(|(k, v)| (*k, v.0)).collect();
    let held = |stock: &HashMap<&str, u64>, c: Coin| stock.get(name(c)).copied().unwrap_or(0);
    // Takes the coins a new listing would be locked from out of `spare`, with the very selection
    // the lock uses.
    let set_aside = |spare: &mut HashMap<&str, Coins>, c: Coin, amount: u64, rate: u64| -> Option<Vec<(bitcoin::Txid, u32)>> {
        let free = spare.get_mut(name(c))?;
        let chosen: Vec<_> = lazswap_bot::seller::listing_selection(free, amount, rate)?.iter().map(|u| (u.txid, u.vout)).collect();
        free.retain(|u| !chosen.contains(&(u.txid, u.vout)));
        Some(chosen)
    };
    let pending = ctx.bot.pending()?;
    // Everything still owed out of each wallet, from coins not yet gone: the 35% floor of an
    // absorbed listing, and of a take, is kept after all of it (review 14, R14-1).
    let rebal_state: rebalance::State = ctx.store.get("rebalance")?.unwrap_or_default();
    // A deposit on Hold is the same signed payment, and can be resumed (review 15).
    let deposit = rebal_state.deposit();
    let pending_recs: Vec<Record> = pending.iter().map(|(_, r)| r.clone()).collect();
    // A listing taken off this round and replaced takes its share out (review 40, R40-3).
    let mut owed = buyer::owed(&recs, &pending_recs, &takes, deposit, &there);
    let owed_of = |o: &(u64, u64), c: Coin| if c == Coin::Xbt { o.0 } else { o.1 };
    // Sizes that could not be given a coin although the wallet holds enough in all: the wallet's
    // coins need reshaping (see the end of the round).
    let mut unshaped: HashMap<&str, Vec<u64>> = HashMap::new();

    // Every live and pending listing's draw on the book, reserved before any slot is priced:
    // ladder order no longer decides who gets the depth (review 16, R14-3).
    let xbt_withdraw = book.as_ref().and_then(|(_, a)| price::coin_sats(&a.xbt.withdraw_fee).ok()).unwrap_or(SATS / 100);
    let mut book_drawn: HashMap<bool, u64> = HashMap::new();
    let ours = |r: &Record| r.deposit_key == ctx.key(r.terms.chain_b);
    for r in recs.iter().filter(|r| ours(r)).chain(pending_recs.iter()) {
        let (sells, n) = buyer::book_reserve(r, xbt_withdraw);
        *book_drawn.entry(sells).or_insert(0) += n;
    }
    let mut absorb_drawn: HashMap<bool, u64> = HashMap::new();
    // What demand adds to the sell listings' margin: from the bot's own sales to buyers, by when
    // each was locked (buyer::demand_sales, price::demand_markup).
    let demand = price::demand_markup(t, &buyer::demand_sales(&recs, &takes), PER_DAY_XBT);
    let sell_cfg = Config { spread: cfg.spread + demand, absorb_margin: cfg.absorb_margin + demand, ..cfg.clone() };
    // What the refill bid may buy back: the XBT sold and still open, and what it was sold for.
    // `covered`: every XBT of the open amount has a sale of known price behind it. When some has
    // not (a record is missing), nothing beyond the covered part is bought back: its price is
    // unknown, and the float below does not stand in for it (review 62, Kimi).
    let (sold_open, refill_sale, covered) = match position(ctx) {
        Ok((deals, net, _)) if net > 0 => {
            let sold: Vec<(u64, u64)> = deals.iter().filter(|d| d.1).map(|d| (d.2, d.3)).collect();
            match rebalance::open_price(&sold, net as u64) {
                Some((xbt, btc)) if xbt > 0 => (xbt, Some(btc / xbt as f64), xbt as i128 == net),
                _ => (0, None, false),
            }
        }
        Ok(_) => (0, None, true),
        Err(_) => (0, None, false),
    };
    // And the BTC held beyond the float (outside its band), as XBT at the mid: the bot keeps a
    // fixed BTC float and everything else as XBT, so that BTC is XBT to buy, whether or not an open
    // sale accounts for it. While a sale is open its price still bounds every refill.
    let over_float = book.as_ref().map_or(0, |(b, _)| {
        let total = held(&stock, Coin::Xbt) as f64 + held(&stock, Coin::Btc) as f64 / b.mid;
        let (_, (float, _)) = price::targets(total, b.mid, &cfg);
        (price::float_excess(held(&stock, Coin::Btc), float).max(0) as f64 / b.mid) as u64
    });
    let mut refill_left = if covered { sold_open.max(over_float) } else { sold_open };
    // What a batch on the exchange is buying back now is not bid for on the board as well: it
    // becomes a deal only when it is home, and would be bought twice meanwhile.
    if let Some(b) = rebal_state.batch().filter(|b| b.dir == rebalance::Dir::BtcToXbt && matches!(b.kind, rebalance::Kind::Deposit | rebalance::Kind::Hedge)) {
        refill_left = refill_left.saturating_sub(b.xbt_value);
    }
    // The sell listings first (Mike, 2026-12-06: "Sell listings first on the cap"). Every listing
    // on the board counts toward the day's XBT, so the bot's own buy bids, which had bought 0.5 XBT
    // in all, kept sell listings that sell within the half hour off the board. A sell listing that
    // only the buy bids keep out is `sell_waiting`: the buy bids then make room, and it is listed
    // the round after. The cap itself, and what counts toward it, are as they were.
    let mut slots = ladder.clone();
    slots.sort_by_key(|(_, side, _)| *side != Side::SellXbt);
    let buys_on_board: u64 = recs.iter().filter(|r| r.phase == Phase::Listed && r.terms.chain_b == Coin::Btc).map(xbt_value).sum();
    let mut sell_waiting: u64 = 0;
    for (slot_name, side, size) in slots {
        let (cb, ca) = coin_of(side);
        // The deposit is the wallet of the coin given: never any other key. A slot's listing is
        // the bot's live record of that coin and size.
        let dkey = ctx.key(cb);
        let live: Vec<Record> = recs.iter().filter(|r| r.deposit_key == dkey && r.terms.chain_b == cb && xbt_value(r) == size && !r.phase.is_final()).cloned().collect();
        if live.len() > 1 {
            log(format!("slot {slot_name}: {} live listings of this size; leaving it alone", live.len()));
            continue;
        }

        // Asked for, its answer not seen: not asked for again until that is cleared up.
        if pending.iter().any(|(_, r)| r.terms.chain_b == cb && xbt_value(r) == size) {
            log(format!("slot {slot_name}: waiting to learn whether its listing was made"));
            continue;
        }

        // A fresh quote, then the worst for the bot over the window.
        let mut quote: Option<Quote> = None;
        let mut why_not = stop_why.clone();
        if let (None, Some((b, assets)), Some(fees)) = (&stop_why, &book, fees) {
            // Each wallet aims at its target (the rebalancer's): BTC the fixed float, XBT the rest
            // (Mike, 2026-12-05). Quotes lean when a side is below it.
            let total_xbt = held(&stock, Coin::Xbt) as f64 + held(&stock, Coin::Btc) as f64 / b.mid;
            let ((xt, xf), (bt, bf)) = price::targets(total_xbt, b.mid, &cfg);
            let (target, floor) = if cb == Coin::Xbt { (xt, xf) } else { (bt, bf) };
            // The listings of one side draw on the same exchange book: this one is priced off
            // what the ones before it in the ladder leave, and is not listed if that is not
            // enough within the band (what is listed is what the exchange can actually take).
            let drawn = book_drawn.entry(side == Side::SellXbt).or_insert(0u64);
            // A live slot is repriced against the book less everyone else's reserve.
            let own_reserve: u64 = live.iter().map(|r| buyer::book_reserve(r, xbt_withdraw).1).sum();
            let mut left = b.clone();
            // Priced from the less favourable to the bot's counterparty of the book's mid and the
            // cross price (deep review, 2026-12-05): the mid is the best bid and ask with no size
            // behind them, the two may differ by the cross band, and that band is wider than the
            // margin a wallet-absorbed listing keeps. A mid propped by a small order then moves
            // the bot's price only in the bot's favour.
            // Only the absorbed quote and the watch sample use it: the book-backed quote keeps the
            // book's own mid, from which its depth band and the refill are measured (review 60).
            let safer_mid = match cross_seen.get().filter(|c| c.is_finite() && *c > 0.0) {
                Some(c) if side == Side::SellXbt => b.mid.max(c),
                Some(c) => b.mid.min(c),
                None => b.mid,
            };
            if side == Side::SellXbt {
                left.asks = price::after(&b.asks, drawn.saturating_sub(own_reserve));
            } else {
                left.bids = price::after(&b.bids, drawn.saturating_sub(own_reserve));
            }
            // What the listings before this one on the same side would take from the wallet: a
            // swap is absorbed only if the wallets can take all of them (price::absorbed).
            // Counted: all that is owed out of the wallet (live, pending, takes, a deposit) except
            // this slot's own live listing, and the new listings priced before it this round.
            let own = live.first().map_or(0, |r| buyer::listing_owes(r, &there));
            let committed = owed_of(&owed, cb).saturating_sub(own) + *absorb_drawn.entry(side == Side::SellXbt).or_insert(0u64);
            let firm_total = held(&firm, Coin::Xbt) as f64 + held(&firm, Coin::Btc) as f64 / b.mid;
            let ((fxt, fxf), (fbt, fbf)) = price::targets(firm_total, b.mid, &cfg);
            let (firm_target, firm_floor) = if cb == Coin::Xbt { (fxt, fxf) } else { (fbt, fbf) };
            let side_cfg = if side == Side::SellXbt { &sell_cfg } else { &cfg };
            let fresh = price::listing_quote_at(side, size, &left, safer_mid, assets, fees, Stock { have: held(&stock, cb), target, committed, floor }, Stock { have: held(&firm, cb), target: firm_target, committed, floor: firm_floor }, side_cfg);
            // All that undoing it would take from the book, fees included (none if absorbed). A
            // live listing keeps at least its whole size counted, whatever its fresh quote: it may
            // have been listed off the book (review 14, R14-3).
            // A live listing is already reserved, at its saved terms; a new one adds its need.
            if live.is_empty() {
                *drawn += fresh.as_ref().map_or(size, |q| q.book_xbt);
            }
            // A new listing's draw on the giving wallet; a live one is already in `owed`.
            // Counted once the slot's price is settled, below: the refill bid pays more than the
            // ordinary quote it may replace (review 62, Kimi).
            let fresh_gives = fresh.as_ref().map_or(if cb == Coin::Xbt { size } else { (size as f64 * b.mid) as u64 }, |q| q.amount_b);
            match fresh {
                Ok(q) => {
                    let h = saved.history.entry(slot_name.clone()).or_default();
                    match price::worst_over(h, t, &q, WINDOW, WARMUP) {
                        Some(w) => quote = Some(w),
                        None => why_not = Some("warming up: not enough recent prices yet".into()),
                    }
                }
                Err(e) => {
                    // No quote for want of coins or of book: the price is still watched (deep review).
                    if let Some(s) = price::watch_sample(side, size, safer_mid, fees, side_cfg) {
                        price::keep_watching(saved.history.entry(slot_name.clone()).or_default(), t, s, WINDOW);
                    }
                    why_not = Some(format!("no quote: {e}"))
                }
            }
            // The refill bid (Mike, 2026-12-06: "lots of XBT being taken from bot ... re-up while
            // maintaining profit"). For XBT the bot has sold and not yet bought back, a buy slot
            // bids near the market instead of at the full margin under it: 1% under the safer mid
            // (price::REFILL_UNDER_MID), and never above 2% under the average price of those
            // very sales, so every XBT bought this way costs less SPM than it was sold for and the
            // round trip ends with more XBT. It is watched over the same window as any quote, in a
            // record of its own, and the wallet must be able to absorb it. Beyond the XBT sold,
            // and whenever this cannot be priced, the slot's ordinary quote stands.
            if side == Side::BuyXbt && refill_left >= size {
                {
                    let sale = refill_sale;
                    let firm_stock = Stock { have: held(&firm, cb), target: firm_target, committed, floor: firm_floor };
                    if let Some(mut rq) = price::refill_quote(size, safer_mid, sale, fees, firm_stock, &cfg) {
                        rq.mid = b.mid;
                        let h = saved.history.entry(format!("{slot_name}-refill")).or_default();
                        if let Some(w) = price::worst_over(h, t, &rq, WINDOW, WARMUP) {
                            if quote.as_ref().is_none_or(|q| w.amount_b > q.amount_b) {
                                quote = Some(w);
                                why_not = None;
                                refill_left -= size;
                            }
                        }
                    }
                }
            }
            if live.is_empty() {
                // With its lock's mining fee, as `owed` counts it once it exists (review 15). The
                // larger of the ordinary quote and the price chosen: the slots after this one, and
                // the takes, see all that this listing may pay.
                *absorb_drawn.get_mut(&(side == Side::SellXbt)).unwrap() += price::new_listing_gives(fresh_gives, quote.as_ref().map(|q| q.amount_b)) + ((if cb == Coin::Xbt { fees.xbt } else { fees.btc }) * price::VB_LOCK).div_ceil(1000);
            }
        }
        // A side stopped by the open position's mark (above): no listing on it this round.
        if side_stopped == Some(side) && quote.is_some() {
            quote = None;
            why_not = Some("the open position would lose more than the day's limit if undone now: no new listing on this side".into());
        }
        // Limits: the loss pause, the per-swap cap and stock share (limits.rs), and the day's
        // volume counted ahead.
        if quote.is_some() {
            let own_listed = live.iter().filter(|r| r.phase == Phase::Listed).map(xbt_value).sum::<u64>();
            let stock_xbt = match (cb, &book) {
                (Coin::Xbt, _) => held(&stock, Coin::Xbt),
                (Coin::Btc, Some((b, _))) => (held(&stock, Coin::Btc) as f64 / b.mid) as u64,
                _ => 0,
            };
            if let limits::Verdict::No(w) | limits::Verdict::Pause(w) = limits::allowed(size, &trades, stock_xbt, saved.started, &[], t, &lim) {
                why_not = Some(w);
                quote = None;
            } else if day_paid + on_board.saturating_sub(own_listed) + size > PER_DAY_XBT {
                if price::sell_waits_for_bids(side, size, day_paid, on_board.saturating_sub(own_listed), buys_on_board, sell_waiting, PER_DAY_XBT) {
                    sell_waiting += size;
                }
                why_not = Some(format!("the day's {} XBT would be passed", coins(PER_DAY_XBT)));
                quote = None;
            } else if side == Side::BuyXbt && sell_waiting > 0 && day_paid + on_board.saturating_sub(own_listed) + size + sell_waiting > PER_DAY_XBT {
                why_not = Some(format!("the day's {} XBT has room for this bid or for a sell listing, not both: the sell listing goes first", coins(PER_DAY_XBT)));
                quote = None;
            }
        }

        if let Some(rec) = live.into_iter().next() {
            if rec.phase != Phase::Listed {
                continue; // a buyer is paying or has paid: the swap runs on its own
            }
            let off = match &quote {
                _ if wallets.contains_key(name(cb)) && rec.alloc.iter().any(|o| !there.contains(o)) => Some("the coins set aside for it are gone".into()),
                None => {
                    // A brief gap in the price leaves listings be (their life is short anyway);
                    // a pause, a stale price, a limit or unreadable chains take them off.
                    let brief = book.is_none() && !stale && fees.is_some() && !paused;
                    (!brief).then(|| why_not.clone().unwrap_or_else(|| "no quote".into()))
                }
                Some(q) => {
                    let moved = (q.price / listed_price(&rec) - 1.0).abs();
                    let age = t.saturating_sub(rec.created);
                    if moved > FAST_REPRICE || (moved > REPRICE && age > REPRICE_MIN_AGE) {
                        Some(format!("price moved {:.2}%", moved * 100.0))
                    } else if age + REFRESH_LEFT > LISTING_LIFE {
                        Some("refreshing before it can no longer be held".into())
                    } else {
                        None
                    }
                }
            };
            let Some(why) = off else { continue };
            log(format!("slot {slot_name}: taking {} off the board ({why})", rec.id));
            if ctx.dry {
                continue;
            }
            let mut r = rec.clone();
            match ctx.bot.cancel_listing(&mut r) {
                Ok(()) if r.phase != Phase::Listed => {
                    on_board = on_board.saturating_sub(xbt_value(&rec));
                    // A buyer got there first: that is paid volume now, counted at once
                    // so that a later slot this round cannot use it again (re-audit N1).
                    if r.phase == Phase::Taken {
                        day_paid += xbt_value(&rec);
                        continue;
                    }
                }
                Ok(()) => continue,
                Err(e) => {
                    log(format!("slot {slot_name}: {e}"));
                    continue;
                }
            }
            // Off the board for good (note 11): the new price goes up this round, not the next,
            // so the slot is empty for seconds, not minutes. Only one listing per slot is ever
            // live. Its share of the wallet and the book leaves the round's totals, and its own
            // confirmed coins are free again (BTC ones only if not also unspent on XBT).
            let released = buyer::listing_owes(&rec, &there);
            if cb == Coin::Xbt {
                owed.0 = owed.0.saturating_sub(released);
            } else {
                owed.1 = owed.1.saturating_sub(released);
            }
            let (sells, n) = buyer::book_reserve(&rec, xbt_withdraw);
            if let Some(d) = book_drawn.get_mut(&sells) {
                *d = d.saturating_sub(n);
            }
            if let (Some(free), Some(all)) = (spare.get_mut(name(cb)), read.get(name(cb))) {
                for o in &rec.alloc {
                    let twin_ok = cb != Coin::Btc || twins.as_ref().is_some_and(|tw| !tw.contains(o));
                    if let Some(u) = all.iter().find(|u| u.confirmed && (u.txid, u.vout) == *o) {
                        if twin_ok && !free.iter().any(|f| (f.txid, f.vout) == *o) {
                            free.push(u.clone());
                        }
                    }
                }
            }
            // The replacement's draws, as any new listing's are counted when it is priced.
            if let (Some(q), Some(f)) = (&quote, fees) {
                *book_drawn.entry(side == Side::SellXbt).or_insert(0) += q.book_xbt;
                *absorb_drawn.entry(side == Side::SellXbt).or_insert(0) += q.amount_b + ((if cb == Coin::Xbt { f.xbt } else { f.btc }) * price::VB_LOCK).div_ceil(1000);
            }
        }

        // No listing: fund the deposit if needed, then list.
        let Some(q) = quote else {
            if let Some(w) = &why_not {
                if !paused {
                    log(format!("slot {slot_name}: not listing: {w}"));
                }
            }
            continue;
        };
        if !wallets.contains_key(name(cb)) {
            continue; // the wallet could not be read this round
        }
        // One reading of the fees for the quote, this check and the listing's terms.
        let Some(f) = fees else { continue };
        let (rate_a, rate_b) = if cb == Coin::Xbt { (f.btc, f.xbt) } else { (f.xbt, f.btc) };
        // The wallet must have coins of its own for this listing, by the very selection the lock
        // will use (at most MAX_LOCK_INPUTS coins, the real fee, under a tenth of the amount),
        // after what every listing it already backs needs: nothing is listed that could not be
        // locked, and the same coins are never promised twice (check 6, C8).
        let Some(alloc) = set_aside(&mut spare, cb, q.amount_b, rate_b) else {
            let left: u64 = spare.get(name(cb)).map_or(0, |v| v.iter().map(|u| u.value).sum());
            log(format!("slot {slot_name}: no coin of the {} wallet's is free for {} (free now: {}, in {} coins)", name(cb), coins(q.amount_b), coins(left), spare.get(name(cb)).map_or(0, |v| v.len())));
            unshaped.entry(name(cb)).or_default().push(q.amount_b + lock_fee(1, rate_b) * 3);
            continue;
        };
        log(format!(
            "slot {slot_name}: listing {} {} for {} {} ({:.8} BTC/XBT, {:+.2}% vs mid {:.8})",
            coins(q.amount_b),
            name(cb),
            coins(q.amount_a),
            name(ca),
            q.price,
            (q.price / q.mid - 1.0) * 100.0,
            q.mid
        ));
        if !ctx.dry {
            match ctx.bot.list_for(cb, q.amount_b, q.amount_a, dkey, &ctx.wallet_address(ca), &ctx.wallet_address(cb), ListOpts { ttl: Some(LISTING_LIFE), fees: Some((rate_a, rate_b)), alloc }) {
                Ok(r) => {
                    log(format!("slot {slot_name}: listed {}", r.id));
                    on_board += size;
                }
                Err(e) => log(format!("slot {slot_name}: could not list: {e}")),
            }
        }
    }
    // Taking other people's listings, when one beats the exchange by a clear margin.
    let mut board = BoardFirst::default();
    if !ctx.dry && stop_why.is_none() {
        if let (Some((b, assets)), Some(f)) = (&book, fees) {
            // What each wallet can still give and keep 35% of the total value, after everything
            // owed and the new listings of this round (review 14, R14-1).
            let total_xbt = held(&firm, Coin::Xbt) as f64 + held(&firm, Coin::Btc) as f64 / b.mid;
            // Each wallet keeps its floor (price::targets): XBT 35% of the total, BTC half the float.
            let ((_, xbt_floor), (_, btc_floor)) = price::targets(total_xbt, b.mid, &price::Config::default());
            let room = |c: Coin, out: u64| {
                let keep = if c == Coin::Xbt { xbt_floor } else { btc_floor };
                held(&firm, c).saturating_sub(owed_of(&owed, c)).saturating_sub(out).saturating_sub(keep)
            };
            let room = (room(Coin::Xbt, absorb_drawn.get(&true).copied().unwrap_or(0)), room(Coin::Btc, absorb_drawn.get(&false).copied().unwrap_or(0)));
            // How far each wallet is under its target (BTC the fixed float, XBT the rest), coins on
            // their way back from the exchange counted as home (as the rebalancer counts them).
            // Unknown: no rebalance takes.
            let need = match position(ctx) {
                Ok((_, _, back)) => {
                    let (x, btc) = (held(&firm, Coin::Xbt) + back.0, held(&firm, Coin::Btc) + back.1);
                    let ((xt, _), (bt, _)) = price::targets(x as f64 + btc as f64 / b.mid, b.mid, &price::Config::default());
                    rebal_state.need_less_incoming((xt.saturating_sub(x), bt.saturating_sub(btc)))
                }
                Err(_) => (0, 0),
            };
            if let Err(e) = take_one(ctx, &takes, b, cross_seen.get(), assets, f, &saved.mids, &mut spare, &trades, day_paid + on_board, &stock, room, need, saved.started, t, &mut board) {
                log(format!("taking: {e}"));
            }
        }
    }

    // Shaping the wallet: a listing could not be given a coin although the wallet's free coins
    // hold enough in all (one large coin, say). One payment from the wallet to itself makes a
    // coin for each such listing. Not while a buyer's payment is being locked for, and at most
    // once in half an hour per coin.
    let mut reshaped = false;
    if !ctx.dry && !paused {
        for c in [Coin::Xbt, Coin::Btc] {
            let Some(all) = unshaped.get(name(c)) else { continue };
            let free: u64 = spare.get(name(c)).map_or(0, |v| v.iter().map(|u| u.value).sum());
            let busy = recs.iter().any(|r| r.terms.chain_b == c && matches!(r.phase, Phase::Taken | Phase::Locking));
            let recent = t.saturating_sub(*saved.shaped.get(name(c)).unwrap_or(&0)) < 30 * 60;
            // As many of the sizes as the free coins hold (launch, 2026-12-03): all or nothing
            // left a wallet smaller than the whole ladder with no listing at all.
            let wanted = lazswap_bot::seller::shapeable(all, free, 20_000);
            if busy || recent || wanted.is_empty() {
                continue;
            }
            match ctx.split(c, wanted, spare.get(name(c)).map(|v| v.as_slice())) {
                Ok((txid, fee)) => {
                    // An operating cost like any other: in the ledger (review 8, R8-6).
                    if let Some((b, _)) = &book {
                        ctx.store.put(&format!("ledger-fee-{}", &txid[..16.min(txid.len())]), &Entry { time: t, xbt: 0, pnl_xbt: -(ledger::to_xbt(c, fee as f64, b.mid).round() as i64), mid: b.mid })?;
                    }
                    log(format!("the {} wallet's coins were reshaped for {} listing(s): {txid}", name(c), wanted.len()));
                    saved.shaped.insert(name(c).to_string(), t);
                    reshaped = true;
                }
                Err(e) => log(format!("could not reshape the {} wallet: {e}", name(c))),
            }
        }
    }

    // The board before the exchange (Mike, 2026-12-05): no new batch while a take that rebalances
    // is under way (its first hour) or was made this round, nor for up to an hour while a listing
    // that would rebalance the bot
    // waits on the board but cannot be taken yet. After the hour the exchange is the fallback, so
    // a listing that never becomes takeable cannot hold the rebalance up for ever.
    let board_first = if board.took {
        true
    } else if board.candidate {
        let since: u64 = ctx.store.get("board-first")?.unwrap_or(t);
        if since == t {
            ctx.store.put("board-first", &t)?;
        }
        t.saturating_sub(since) < BOARD_WAIT
    } else {
        // The mark outlives the listing by six hours: one that goes and comes back does not get a
        // fresh hour each time (deep review).
        if ctx.store.get::<u64>("board-first")?.is_some_and(|since| t.saturating_sub(since) > 6 * BOARD_WAIT) {
            ctx.store.delete("board-first")?;
        }
        false
    };

    // Rebalancing between the two wallets through the exchange (rebalance.rs). It runs when the
    // exchange credentials and the pinned deposit addresses are installed; without them the bot
    // lists as before and says so.
    if !ctx.dry {
        let creds = std::fs::read_to_string(store_dir().join("nonkyc")).ok();
        let pins: Option<rebalance::Pins> = std::fs::read(store_dir().join("exchange-pins.json")).ok().and_then(|b| serde_json::from_slice(&b).ok());
        match (creds, pins) {
            (Some(creds), Some(pins)) => match NonKyc::new(&creds) {
                Ok(ex) => rebalance_round(ctx, &ex, &pins, &wallets, &spare, book.as_ref().map(|b| (&b.0, &b.1)), fees, !(paused || stale), reshaped, board_first, t)?,
                Err(e) => log(format!("rebalancing is off: {e}")),
            },
            _ => {
                if !st.said_no_exchange {
                    log("rebalancing is off: SWAPBOT_DIR/nonkyc (key:secret) and exchange-pins.json are not both installed");
                    st.said_no_exchange = true;
                }
            }
        }
        // The day's report, once, after `REPORT_HOUR`: with both wallets read this round. A mail
        // that fails is tried again an hour on and fails nothing else; it is the round's last call.
        if wallets.contains_key("XBT") && wallets.contains_key("BTC") && t / 86_400 > saved.report_day && t % 86_400 >= REPORT_HOUR * 3600 && t.saturating_sub(saved.report_tried) >= REPORT_RETRY {
            saved.report_tried = t;
            ctx.store.put("state", &saved)?;
            match report_inputs(ctx, t).map(|i| lazswap_bot::report::text(&i)) {
                // The day goes with it: the server mails one report for a day, so one
                // whose answer was lost is not mailed again an hour on (review 69, Kimi).
                Ok(text) => match ctx.bot.api.call("POST", "/api/operator/report", Some(serde_json::json!({"text": text.chars().take(4000).collect::<String>(), "day": t / 86_400})), None) {
                    Ok(_) => saved.report_day = t / 86_400,
                    Err(e) => log(format!("the day's report could not be mailed: {}", e.message)),
                },
                Err(e) => log(format!("the day's report could not be made: {e}")),
            }
        }
        ctx.store.put("state", &saved)?;
    }
    Ok(())
}

/// How long the exchange waits for the board: a listing that would rebalance the bot but cannot be
/// taken yet, or a take of ours that rebalances and is still running (Mike, 2026-12-05).
const BOARD_WAIT: u64 = 3600;

/// What the board offers the rebalancer this round (Mike, 2026-12-05: "why use nonkyc when we can
/// use other listings"): a listing taken now, or one that would rebalance the bot (it brings in
/// the coin the bot is short of and passes `buyer::rebalances`) but could not be taken this round.
#[derive(Default, Clone, Copy)]
struct BoardFirst {
    took: bool,
    candidate: bool,
}

/// Takes the best listing on the board, if one is well worth taking and the limits allow it.
#[allow(clippy::too_many_arguments)]
fn take_one(ctx: &Ctx, takes: &[Purchase], b: &price::Book, cross: Option<f64>, assets: &price::Assets, f: price::Fees, mids: &[(u64, f64)], spare: &mut HashMap<&str, Coins>, trades: &[limits::Trade], day: u64, stock: &HashMap<&str, u64>, room: (u64, u64), need: (u64, u64), started: u64, t: u64, seen: &mut BoardFirst) -> Result<(), Error> {
    // `seen` is the caller's, filled in as the board is read: a take that fails afterwards does
    // not lose what the board showed (review 42, Kimi).
    // One of our takes, made in the last hour, that brings in the coin the bot is short of, is
    // still running: its coins are on the way, so the exchange waits for it too.
    let short_of = |c: Coin| if c == Coin::Xbt { need.0 } else { need.1 };
    seen.took = takes.iter().any(|p| !p.phase.is_final() && p.created + BOARD_WAIT > t && short_of(p.terms.chain_b) > 0);
    let open = takes.iter().filter(|p| !p.phase.is_final()).count();
    let today = takes.iter().filter(|p| p.created + 86_400 > t).count();
    // At the take limits nothing is taken, but the board is still read for a listing that would
    // rebalance (review 42, Kimi): the exchange waits for it all the same.
    let capped = open >= buyer::OPEN_TAKES || today >= buyer::TAKES_A_DAY;
    // Sellers who left the bot waiting (no lock, a decline) in the last week are not taken again.
    let shy: Vec<&bitcoin::ScriptBuf> = takes.iter().filter(|p| p.created + 7 * 86_400 > t && p.claimed.is_none() && p.phase.is_final()).map(|p| &p.seller).collect();
    let ours = [ctx.bot.script(&ctx.wallet_address(Coin::Xbt)).map_err(Error::Stop)?, ctx.bot.script(&ctx.wallet_address(Coin::Btc)).map_err(Error::Stop)?];
    // The board unreadable: what was last known about it stands (the `board-first` mark), rather
    // than reading as "no listing to wait for".
    let board = match ctx.bot.api.call("GET", "/api/listings", None, None) {
        Ok(v) => v,
        Err(e) => {
            seen.candidate = ctx.store.get::<u64>("board-first").ok().flatten().is_some();
            return Err(e.into());
        }
    };
    let mut fit: Vec<(f64, serde_json::Value, bool)> = Vec::new();
    for l in board["listings"].as_array().into_iter().flatten() {
        let Some(script) = l["deposit_script"].as_str().and_then(|h| hex::decode(h).ok()).map(bitcoin::ScriptBuf::from_bytes) else { continue };
        if l["status"] != "open" || l["funded"] != true || ours.contains(&script) || shy.contains(&&script) || l["expires"].as_u64().unwrap_or(0) < t + 25 * 60 {
            continue;
        }
        let Ok(terms) = serde_json::from_value::<lazswap_taker::protocol2::Terms>(l["terms"].clone()) else { continue };
        // Checked before any sum is made with its numbers (deep review).
        if terms.validate().is_err() {
            continue;
        }
        let xbt = if terms.chain_b == Coin::Xbt { terms.amount_b } else { terms.amount_a };
        // Would rebalance the bot, whatever stops it being taken this round (coins unconfirmed,
        // the 35% room, a limit): the rebalancer waits for it before using the exchange.
        // A rebalance: it brings in the coin the bot is short of, ends nearer its targets than it started
        // (less than twice the shortfall), and is still clearly better than the market (Mike,
        // 2026-12-05).
        let short_of = if terms.chain_b == Coin::Xbt { need.0 } else { need.1 };
        let rebalance = terms.amount_b < short_of.saturating_mul(2) && cross.is_some() && buyer::rebalances_against(&terms, f, mids, t, cross).is_ok();
        if rebalance {
            seen.candidate = true;
        }
        // The paying wallet keeps 35% of the total after this and all it owes (R14-1); a fee of
        // up to 1% of the payment is allowed for.
        if terms.amount_a + terms.amount_a / 100 > if terms.chain_a == Coin::Xbt { room.0 } else { room.1 } {
            continue;
        }
        let stock_xbt = match terms.chain_a {
            Coin::Xbt => stock.get("XBT").copied().unwrap_or(0),
            Coin::Btc => (stock.get("BTC").copied().unwrap_or(0) as f64 / b.mid) as u64,
        };
        // A rebalance does not count toward the day's volume, so the day's caps do not stop it; the
        // loss pause, the cap per swap and the share of stock still do (Mike, 2026-12-05).
        let lim = if rebalance { limits::Limits { per_day: u64::MAX, ..limits::Limits::default() } } else { limits::Limits::default() };
        if !matches!(limits::allowed(xbt, trades, stock_xbt, started, &[], t, &lim), limits::Verdict::Ok { .. }) || (!rebalance && day + xbt > PER_DAY_XBT) {
            continue;
        }
        // Worth it as a trade (beats the exchange round trip), or as a rebalance (above).
        if !rebalance && buyer::worth(&terms, b, assets, f, mids, t).is_err() {
            continue;
        }
        // Best first: how far its price is on the bot's side of the mid, as a share of it, so that
        // the two directions compare (deep review: by the bare price, any listing giving BTC beat
        // every listing giving XBT). A rebalance goes before any other.
        let p = if terms.chain_b == Coin::Xbt { terms.amount_a as f64 / terms.amount_b as f64 } else { terms.amount_b as f64 / terms.amount_a as f64 };
        let edge = if terms.chain_b == Coin::Xbt { 1.0 - p / b.mid } else { p / b.mid - 1.0 };
        fit.push((edge + if rebalance { 1000.0 } else { 0.0 }, l.clone(), rebalance));
    }
    if capped {
        return Ok(());
    }
    fit.sort_by(|x, y| y.0.total_cmp(&x.0));
    let Some((_, l, rebalancing)) = fit.into_iter().next() else { return Ok(()) };
    let terms: lazswap_taker::protocol2::Terms = serde_json::from_value(l["terms"].clone()).map_err(|e| Error::Stop(e.to_string()))?;
    let (ca, cb) = (terms.chain_a, terms.chain_b);
    // Paid only from coins nothing else has a claim to.
    let have: Coins = spare.get(name(ca)).cloned().unwrap_or_default();
    let key = ctx.key(ca);
    let change = sign::p2wpkh_script(&sign::pubkey(&key).map_err(|e| Error::Stop(format!("{e:?}")))?);
    let rate = ctx.bot.fee_rate(ca)?;
    // At most four coins, as the price budgets (`price::VB_LOCK`), and a fee of at most 1% of the
    // payment; otherwise the listing is not taken (review 9, R9-1).
    let pay = |c: Coin, to: bitcoin::ScriptBuf, sats: u64| -> Result<(bitcoin::Transaction, u64), Error> {
        let selection = lock_selection(&have, sats, rate).ok_or_else(|| Error::Retry(format!("no four free {} coins cover {sats} sats and the fee", name(c))))?;
        let tx = wallet::pay(c, &key, &selection, to, sats, rate, change.clone()).map_err(|e| Error::Retry(format!("the {} wallet cannot pay that: {e:?}", name(c))))?;
        let spent: u64 = selection.iter().map(|u| u.value).sum();
        let fee = ledger::tx_fee(spent, &tx).unwrap_or(u64::MAX);
        if fee.saturating_mul(100) > sats {
            return Err(Error::Retry(format!("its mining fee would be {fee} sats, over 1% of {sats}")));
        }
        Ok((tx, fee))
    };
    let mut p = ctx.bot.take(&l, &ctx.wallet_address(cb), &ctx.wallet_address(ca), b.mid, &pay)?;
    // Marked once made (Mike, 2026-12-05): if the bot stops before this, the take counts toward the
    // day's volume, the safe way round.
    if rebalancing {
        p.rebalance = true;
        ctx.bot.save_purchase(&p)?;
    }
    if let Some(v) = spare.get_mut(name(ca)) {
        v.retain(|u| !p.pay_tx.input.iter().any(|i| i.previous_output.txid == u.txid && i.previous_output.vout == u.vout));
    }
    log(format!("took listing {}{}: {} {} for {} {} (mid {:.8})", p.id, if buyer::worth(&terms, b, assets, f, mids, t).is_err() { " to rebalance" } else { "" }, coins(terms.amount_b), name(cb), coins(terms.amount_a), name(ca), b.mid));
    seen.took = true;
    Ok(())
}

/// The bot's own position: what it sold and bought of XBT (listings, takes), newest first, as
/// (when, sold XBT?, XBT sats, BTC sats), and how much XBT is sold (positive) or bought (negative)
/// net of the rebalancing batches that undid it.
/// The bot's open position (see `buyer::deals`), XBT sold (positive) or bought (negative) net of
/// the batches that undid it, and what is on its way back to the wallets.
type Position = (Vec<buyer::Deal>, i128, (u64, u64));

fn position(ctx: &Ctx) -> Result<Position, Error> {
    let (mut deals, back) = buyer::deals(&ctx.bot.records()?, &ctx.bot.purchases()?);
    let mut net: i128 = deals.iter().map(|d| if d.1 { d.2 as i128 } else { -(d.2 as i128) }).sum();
    // The batches on the exchange are deals too, each at its own price (rebalance::batch_deal). One
    // whose price is not known still moves the open amount: that part then has no deal to answer
    // for it, and whoever prices the position sees that it is not all covered.
    for k in ctx.store.keys("rebal-")? {
        if let Some(r) = ctx.store.get::<Rebalanced>(&k)? {
            // The XBT sold on the exchange before the fixed float (30 November to 3 December 2026,
            // about 7.1 XBT; the records without a price) built the BTC float the bot is meant to
            // keep: they are no position to buy back (Mike, 2026-12-06: "They are the float").
            // Since then the exchange only sells to undo the bot's own purchases, at their price.
            if r.btc.is_none() && r.sold > 0 {
                continue;
            }
            net += r.sold as i128 - r.bought as i128;
            let entry = if r.btc.is_none() { ctx.store.get::<Entry>(&format!("ledger-{k}"))?.map(|e| (-e.pnl_xbt, e.mid)) } else { None };
            if let Some((sold, x, b)) = rebalance::batch_deal(r.sold, r.bought, r.btc, entry) {
                deals.push((Some(if r.ended > 0 { r.ended } else { r.time }), sold, x, b));
            }
        }
    }
    deals.sort_by_key(|d| std::cmp::Reverse(d.0));
    Ok((deals, net, back))
}

/// What the bot is to keep at the exchange for hedging, in sats: written by the operator as
/// `hedge.json`. Absent: nothing is kept there.
#[derive(Serialize, Deserialize)]
struct HedgeTarget {
    #[serde(default)]
    xbt: u64,
    #[serde(default)]
    btc: u64,
}

/// One finished rebalancing batch, kept for the day's cap.
#[derive(Serialize, Deserialize)]
struct Rebalanced {
    time: u64,
    xbt: u64,
    /// Whether it traded at all: some of the other coin came back (review 48). Older records have
    /// none, and are taken as traded.
    #[serde(default)]
    traded: Option<bool>,
    /// The share of it that traded (0 to 1), and when it ended: what the pause before the next
    /// batch goes by (deep review). Older records have neither.
    #[serde(default)]
    share: Option<f64>,
    #[serde(default)]
    ended: u64,
    /// XBT that came back from buying, and XBT sold.
    #[serde(default)]
    bought: u64,
    #[serde(default)]
    sold: u64,
    /// The BTC sats the sale brought in, or the purchase took, the payment's mining fee counted:
    /// its price as a deal (review 62). Older records have none (see `rebalance::batch_deal`).
    #[serde(default)]
    btc: Option<u64>,
}

/// The rebalancer's hands: the wallet, the chains and the store.
struct Hands<'a, 'b> {
    ctx: &'a Ctx<'b>,
    pins: &'a rebalance::Pins,
    spare: &'a HashMap<&'a str, Coins>,
}

impl rebalance::Host for Hands<'_, '_> {
    fn save(&self, s: &rebalance::State) -> Result<(), String> {
        self.ctx.store.put("rebalance", s).map_err(|e| e.to_string())
    }
    fn pay(&self, c: Coin, address: &str, sats: u64) -> Result<(bitcoin::Transaction, u64), String> {
        if address != self.pins.of(c) {
            return Err(format!("{address} is not the pinned {c:?} deposit address"));
        }
        // Only coins no listing, swap or payment has a claim to; at most four of them, and a fee
        // of at most 1% of the payment (review 8, R8-3: the price budgets for no more).
        let none = Vec::new();
        let (tx, fee) = self.ctx.build_at_most(c, address, Some(sats), self.spare.get(name(c)).unwrap_or(&none), 4).map_err(|e| e.to_string())?;
        if fee.saturating_mul(100) > sats {
            return Err(format!("its mining fee would be {fee} sats, over 1% of {sats}"));
        }
        Ok((tx, fee))
    }
    fn send(&self, c: Coin, tx: &bitcoin::Transaction) {
        self.ctx.bot.chain(c).broadcast(tx);
    }
    fn received(&self, c: Coin, txid: &str) -> Option<u64> {
        // In a block: a withdrawal only counts once it cannot be swapped out (review 8, R8-4).
        let seen = self.ctx.bot.chain(c).tx(&txid.parse().ok()?).ok()?.filter(|s| s.confirmations > 0)?;
        let own = self.ctx.bot.script(&self.ctx.wallet_address(c)).ok()?;
        Some(seen.tx.output.iter().filter(|o| o.script_pubkey == own).map(|o| o.value.to_sat()).sum())
    }
    fn wallet(&self, c: Coin) -> String {
        self.ctx.wallet_address(c)
    }
    fn deposit_pin(&self, c: Coin) -> String {
        self.pins.of(c).to_string()
    }
    fn log(&self, line: String) {
        log(line);
    }
}

#[allow(clippy::too_many_arguments)]
fn rebalance_round(ctx: &Ctx, ex: &NonKyc, pins: &rebalance::Pins, wallets: &HashMap<&str, (u64, u64)>, spare: &HashMap<&str, Coins>, book: Option<(&price::Book, &price::Assets)>, fees: Option<price::Fees>, go: bool, reshaped: bool, board_first: bool, t: u64) -> Result<(), Error> {
    let state: rebalance::State = ctx.store.get("rebalance")?.unwrap_or_default();
    // The float at the exchange, by the bot's own books. A hedge or a drain that had begun when the
    // bot last stopped takes its amount out now, before anything else is read or done.
    let mut float: rebalance::Float = ctx.store.get("exchange-float")?.unwrap_or_default();
    if state.batch().is_some_and(|b| float.take(b)) {
        ctx.store.put("exchange-float", &float)?;
    }
    let idle = state == rebalance::State::Idle;
    // A batch starts only when both wallets were read this round and their coins are as read.
    let both = wallets.contains_key("XBT") && wallets.contains_key("BTC");
    if idle && (!both || reshaped) {
        return Ok(());
    }
    // A batch that came home having traded nothing (the market moved past it while it waited for
    // its confirmations) is not tried again at once: each try costs the exchange's fees and comes
    // home again while the market keeps moving (Mike, 2026-12-05: two in a row cost 0.014 XBT).
    if idle {
        let mut last: Option<Rebalanced> = None;
        for k in ctx.store.keys("rebal-")? {
            if let Some(r) = ctx.store.get::<Rebalanced>(&k)? {
                if last.as_ref().is_none_or(|l| r.time > l.time) {
                    last = Some(r);
                }
            }
        }
        // By the share that traded and the batch's end; a record from before those, by its mark
        // and its start.
        let newest = last.map(|l| (l.share.or(l.traded.map(|x| if x { 1.0 } else { 0.0 })), if l.ended > 0 { l.ended } else { l.time }));
        if let Some(until) = rebalance::waits_until(newest, t) {
            log(format!("rebalance: the last batch traded less than half; the next waits until {until}"));
            return Ok(());
        }
    }
    // A listing on the board does the rebalance, or is about to: no new batch (a batch already
    // under way carries on).
    if idle && board_first {
        log("rebalance: a listing on the board rebalances the wallets; no batch on the exchange this round");
        return Ok(());
    }
    let total = |c: &str| wallets.get(c).map_or(0, |v| v.1);
    let free = |c: &str| spare.get(c).map_or(0, |v| v.iter().map(|u| u.value).sum::<u64>()).saturating_sub(20_000);
    let rc = rebalance::Cfg::default();
    let (deals, net, back) = position(ctx)?;
    // Coins on their way back count as at home: their absence is no imbalance to trade on.
    let w = rebalance::Wallets { xbt: total("XBT") + back.0, xbt_free: free("XBT"), btc: total("BTC") + back.1, btc_free: free("BTC") };
    let side = |sold: bool| deals.iter().filter(|d| d.1 == sold).map(|d| (d.2, d.3)).collect::<Vec<_>>();
    let band = price::Config::default().max_impact;
    // Without the fees a refill's cost is unknown: no market, so no batch starts this round.
    let market = book.zip(fees).and_then(|((b, assets), f)| {
        let (open_sold, open_bought) = (net.max(0) as u64, (-net).max(0) as u64);
        // Undoing a deal may cost no more than it brought in, all fees counted (refill_keep).
        let keep = |buying: bool| price::refill_keep(buying, b.mid, rc.min_batch, rc.trade_fee, assets, f, 0.0025).ok();
        let (cap, buy_most) = rebalance::undo(b.mid, &side(true), open_sold, &b.asks, true, keep(true)?, band, &rc);
        let (floor, sell_most) = rebalance::undo(b.mid, &side(false), open_bought, &b.bids, false, keep(false)?, band, &rc);
        // On the exchange the bot only ever undoes its own deals, at no loss (Mike, 2026-12-06:
        // "wait for price ... find a way to not lose money on this"; its goal is more XBT). With
        // nothing open on a side there is nothing to undo, and no batch at the market's price:
        // BTC beyond the float that no sale accounts for is turned into XBT by the refill bid on
        // the board, under the market, or waits.
        let buy_most = if open_sold == 0 { 0 } else { buy_most };
        let sell_most = if open_bought == 0 { 0 } else { sell_most };
        let (bid, ask) = (b.bids.first()?.price, b.asks.first()?.price);
        let takes = b.bids.iter().filter(|l| l.price >= floor).map(|l| l.qty).sum();
        let gives = b.asks.iter().filter(|l| l.price <= cap).map(|l| l.qty).sum();
        Some(rebalance::Market { bid, ask, mid: b.mid, floor, cap, takes, gives, buy_most, sell_most })
    });
    let mut done_today = 0u64;
    for k in ctx.store.keys("rebal-")? {
        if let Some(r) = ctx.store.get::<Rebalanced>(&k)? {
            if r.time + 86_400 > t {
                done_today += r.xbt;
            }
        }
    }
    let was_held = matches!(state, rebalance::State::Hold { .. });
    // The fixed BTC float (Mike, 2026-12-05): everything else is held as XBT.
    let mut cfg = rebalance::Cfg { btc_float: Some(price::BTC_FLOAT), per_day: PER_DAY_XBT, ..rebalance::Cfg::default() };
    for k in ctx.store.keys("rebal-")? {
        if let Some(r) = ctx.store.get::<Rebalanced>(&k)? {
            // Only a real trade lifts the trial: at least half of a trial batch (review 10b).
            cfg.first_xbt_to_btc &= r.sold < cfg.first_batch / 2;
            cfg.first_btc_to_xbt &= r.bought < cfg.first_batch / 2;
        }
    }
    // The standing balance at the exchange and what it may hedge (Mike, 2026-12-06). Its target is
    // the operator's to write (`hedge.json`: sats of XBT and of BTC), and is never more than
    // `FLOAT_MOST`; with none there is no float, and whatever the books still hold comes home.
    // Hedged: the bot's own swaps from the moment they are locked both ways, as far as `undo`
    // prices them (`buy_most`, `sell_most`).
    let target = ctx.store.get::<HedgeTarget>("hedge")?.map_or((0, 0), |h| (h.xbt.min(rebalance::FLOAT_MOST.0), h.btc.min(rebalance::FLOAT_MOST.1)));
    if target != (0, 0) || float.pair() != (0, 0) {
        let (unsold, unbought) = buyer::unlocked(&ctx.bot.records()?, &ctx.bot.purchases()?);
        let (open_sold, open_bought) = (net.max(0) as u64, (-net).max(0) as u64);
        cfg.hedge = Some(rebalance::Hedge { float: float.pair(), target, buy: open_sold.saturating_sub(unsold), sell: open_bought.saturating_sub(unbought) });
    }
    let (next, done) = rebalance::step(state, ex, &Hands { ctx, pins, spare }, w, market, done_today, go, t, &cfg);
    if next.batch().is_some_and(|b| float.take(b)) {
        ctx.store.put("exchange-float", &float)?;
    }
    if let Some(d) = done.as_ref().filter(|d| d.b.kind != rebalance::Kind::Deposit) {
        // A batch on the float. Its books first, by the batch's name (a crash before the state is
        // saved repeats this, and changes nothing the second time).
        if float.give(d) {
            ctx.store.put("exchange-float", &float)?;
        }
        let cost = d.cost_xbt();
        let sent = d.b.sats.saturating_sub(d.kept);
        let traded = d.b.kind == rebalance::Kind::Hedge && rebalance::traded(d.b.dir, d.got_xbt, d.got_btc);
        log(format!("rebalance: {:?} of {} XBT value ended: {} sats of XBT and {} of BTC came home, {} sats stay at the exchange; cost {cost} sats of XBT", d.b.kind, coins(d.b.xbt_value), d.got_xbt, d.got_btc, d.kept));
        // A hedge that traded is a deal like any batch's, at what it really spent and got. One
        // that did not, a top-up and a drain are no trade: only their fees are booked.
        if traded {
            ctx.store.put(&format!("rebal-{}", d.b.id), &Rebalanced { time: d.b.started, xbt: (d.b.xbt_value as u128 * sent as u128 / d.b.sats.max(1) as u128) as u64, traded: Some(true), share: Some(1.0), ended: t,
                bought: if d.b.dir == rebalance::Dir::BtcToXbt { d.got_xbt } else { 0 },
                sold: if d.b.dir == rebalance::Dir::XbtToBtc { rebalance::batch_sold(sent, 0, d.got_xbt, true) } else { 0 },
                btc: Some(if d.b.dir == rebalance::Dir::XbtToBtc { d.got_btc } else { sent.saturating_sub(d.got_btc) }) })?;
        }
        if cost != 0 {
            ctx.store.put(&format!("ledger-rebal-{}", d.b.id), &Entry { time: t, xbt: 0, pnl_xbt: -cost, mid: d.b.mid })?;
        }
    }
    if let Some(d) = done.filter(|d| d.b.kind == rebalance::Kind::Deposit) {
        // Booked under the batch's own name before the batch is closed: a crash in between books
        // the same entries again, never twice over.
        let cost = d.cost_xbt();
        log(format!("rebalance: batch of {} XBT value cost {cost} sats of XBT (fees, spread, slippage)", coins(d.b.xbt_value)));
        // Traded: some of the other coin came back. Untraded, the exchange's withdrawal fee is a
        // cost (in the ledger), not XBT sold (review 48, Grok).
        let traded = rebalance::traded(d.b.dir, d.got_xbt, d.got_btc);
        ctx.store.put(&format!("rebal-{}", d.b.id), &Rebalanced { time: d.b.started, xbt: d.b.xbt_value, traded: Some(traded),
            share: Some(rebalance::traded_share(d.b.dir, d.b.sats, d.got_xbt, d.got_btc)), ended: t,
            bought: if d.b.dir == rebalance::Dir::BtcToXbt { d.got_xbt } else { 0 },
            sold: if d.b.dir == rebalance::Dir::XbtToBtc { rebalance::batch_sold(d.b.sats, d.b.fee, d.got_xbt, traded) } else { 0 },
            btc: traded.then(|| if d.b.dir == rebalance::Dir::XbtToBtc { d.got_btc } else { (d.b.sats + d.b.fee).saturating_sub(d.got_btc) }) })?;
        ctx.store.put(&format!("ledger-rebal-{}", d.b.id), &Entry { time: t, xbt: 0, pnl_xbt: -cost, mid: d.b.mid })?;
    }
    if let (rebalance::State::Hold { why, .. }, false) = (&next, was_held) {
        alert(ctx, &format!("rebalancing has stopped: {why}. After checking: swapbot resume"));
    }
    ctx.store.put("rebalance", &next)?;
    Ok(())
}
