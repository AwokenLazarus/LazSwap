//! Review 7: coins set aside for listings (R7-2), listings whose answer was lost (R7-3), the fee
//! budget of a lock (R7-9).
use bitcoin::hashes::Hash;
use bitcoin::{Network, ScriptBuf, Txid};
use lazswap_bot::chain::{Chain, Ureq};
use lazswap_bot::seller::{lock_fee, Api, ApiError, Bot, Phase, Record, MAX_LOCK_INPUTS};
use lazswap_bot::store::Store;
use lazswap_taker::protocol2::{Seller, Terms};
use lazswap_taker::sign::Chain as Coin;
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::Arc;
use std::time::Duration;

fn coin(n: u8) -> (Txid, u32) { (Txid::from_byte_array([n; 32]), 0) }

fn record(id: &str, phase: Phase, alloc: &[u8]) -> Record {
    let terms = Terms { chain_a: Coin::Btc, chain_b: Coin::Xbt, amount_a: 280_000, amount_b: 100_000_000, fee_rate_a: 4000, fee_rate_b: 2000, service_fee: None };
    let spk = ScriptBuf::new_p2wpkh(&bitcoin::WPubkeyHash::all_zeros());
    let seller = Seller::new(terms.clone(), [7; 32], spk.clone(), spk).unwrap();
    let listing = seller.listing().unwrap();
    serde_json::from_value(json!({"id": id, "created": 1_000, "updated": 0, "token": "t", "terms": terms, "seller": seller, "listing": listing, "deposit_key": "07".repeat(32),
        "deposit_address": "x", "deposit_sats": 1, "funded": true, "phase": phase, "note": "", "alloc": alloc.iter().map(|n| coin(*n)).collect::<Vec<_>>()})).unwrap()
}

struct Fake(RefCell<Vec<String>>, Vec<(&'static str, Option<u16>)>);
impl Api for Fake {
    fn call(&self, _: &str, path: &str, _: Option<Value>, _: Option<&str>) -> Result<Value, ApiError> {
        self.0.borrow_mut().push(path.into());
        match self.1.iter().find(|(id, _)| path.ends_with(id)).map(|x| x.1) {
            Some(None) => Ok(json!({"status": "taken"})),
            Some(Some(s)) => Err(ApiError { status: Some(s), message: "".into() }),
            None => Err(ApiError { status: None, message: "down".into() }),
        }
    }
}

fn with_bot(api: Fake, now: u64, f: impl FnOnce(&Bot, &Store)) {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let dir = std::env::temp_dir().join(format!("lazswap-review7-{}-{}", std::process::id(), N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)));
    let store = Store::open(&dir).unwrap();
    let http = Arc::new(Ureq::new(Duration::from_millis(1)));
    let (btc, xbt) = (Chain::new(Coin::Btc, &["http://127.0.0.1:1"], http.clone()), Chain::new(Coin::Xbt, &["http://127.0.0.1:1"], http));
    let clock = move || now;
    f(&Bot { api: &api, btc: &btc, xbt: &xbt, store: &store, clock: &clock, network: Network::Bitcoin, conf_btc: 2, conf_xbt: 3, spare_wallet: true }, &store);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn coins_set_aside_for_one_listing_are_not_free_for_another() {
    with_bot(Fake(Default::default(), vec![]), 0, |bot, store| {
        for (id, phase, c) in [("aa", Phase::Listed, 1), ("bb", Phase::Taken, 2), ("cc", Phase::Done, 3), ("dd", Phase::Listed, 4)] {
            store.put(&format!("swap-{id}"), &record(id, phase, &[c])).unwrap();
        }
        store.put("pending-x", &record("ee", Phase::Listed, &[5])).unwrap();
        let set = |v: &[u8]| v.iter().map(|n| coin(*n)).collect::<std::collections::HashSet<_>>();
        // For anything new: all but the finished swap's. For "dd" itself: not its own.
        assert_eq!(bot.reserved_coins("", true).unwrap(), set(&[1, 2, 4, 5]));
        assert_eq!(bot.reserved_coins("dd", true).unwrap(), set(&[1, 2, 5]));
        // A buyer who has paid comes before listings nobody has taken, not before other buyers.
        assert_eq!(bot.reserved_coins("dd", false).unwrap(), set(&[2]));
    });
}

#[test]
fn a_listing_whose_answer_was_lost_is_found_whatever_became_of_it() {
    // aa: exists and is already taken. bb: the server has none. cc: the server is down.
    let api = || Fake(Default::default(), vec![("aa", None), ("bb", Some(404))]);
    for (now, bb_kept) in [(1_100, true), (1_700, false)] {
        with_bot(api(), now, |bot, store| {
            for id in ["aa", "bb"] { store.put(&format!("pending-{id}"), &record(id, Phase::Listed, &[1])).unwrap(); }
            bot.adopt_pending().unwrap();
            assert!(store.get::<Record>("swap-aa").unwrap().is_some() && store.get::<Record>("pending-aa").unwrap().is_none());
            assert_eq!(store.get::<Record>("pending-bb").unwrap().is_some(), bb_kept, "given ten minutes to appear");
        });
    }
    with_bot(api(), 99_999, |bot, store| {
        store.put("pending-cc", &record("cc", Phase::Listed, &[1])).unwrap();
        assert!(bot.adopt_pending().is_err());
        assert!(store.get::<Record>("pending-cc").unwrap().is_some(), "never dropped without an answer");
        // A record that has moved on is not put back to where it was when it was made.
        store.put("swap-cc", &record("cc", Phase::Locked, &[1])).unwrap();
        bot.adopt_pending().unwrap();
        assert_eq!(store.get::<Record>("swap-cc").unwrap().unwrap().phase, Phase::Locked);
    });
}

#[test]
fn the_quote_budgets_for_the_largest_lock() {
    for rate in [1_000, 2_000, 10_000, 300_000] {
        assert!(lock_fee(MAX_LOCK_INPUTS, rate) <= (rate * lazswap_bot::price::VB_LOCK).div_ceil(1000));
    }
}
