//! A whole swap through the JSON function the page calls, with fixed keys. Every request and
//! reply is written to `target/api_transcript.json`; `web/test/replay.mjs` replays the requests
//! against the WebAssembly build and expects the same replies, byte for byte.

use lazswap_taker::api::call;
use serde_json::{json, Value};

fn ok(log: &mut Vec<Value>, request: Value) -> Value {
    let reply: Value = serde_json::from_str(&call(&request.to_string())).unwrap();
    log.push(json!({"request": request, "reply": reply}));
    assert!(reply["error"].is_null(), "{}: {}", request["op"], reply["error"]);
    reply["ok"].clone()
}

fn key(n: u8) -> String {
    hex::encode([n; 32])
}

#[test]
fn a_swap_through_the_json_function() {
    let mut log = Vec::new();
    let log = &mut log;
    let fee = ok(log, json!({"op": "address", "address": "bc1qxvflts8zpcwarmls2z75ehx4n0rsjdzqwe56uu7syan9preazfcqdt7pf4"}));
    assert_eq!(fee["p2wpkh"], false);
    let terms = json!({"chain_a": "xbt", "chain_b": "btc", "amount_a": 9_000_000, "amount_b": 30_000, "fee_rate_a": 2000, "fee_rate_b": 5000,
        "lock1": 36, "csv": 72, "service_fee": {"ppm": 10_000, "min_sats": 546, "script": fee["script"]}});

    let dest = |log: &mut Vec<Value>, n: u8| ok(log, json!({"op": "key", "key": key(n)}));
    let (l_dest, l_refund, f_dest, f_refund, deposit) = (dest(log, 1), dest(log, 2), dest(log, 3), dest(log, 4), dest(log, 5));
    assert_eq!(dest(log, 5)["address"], deposit["address"]);
    assert!(deposit["address"].as_str().unwrap().starts_with("bc1q"));
    let back = ok(log, json!({"op": "address", "address": deposit["address"]}));
    assert_eq!(back["script"], deposit["script"]);

    let leader = ok(log, json!({"op": "leader_new", "terms": terms, "ka": key(11), "kbs": key(12), "dest_b": l_dest["script"], "refund_to": l_refund["script"].as_str().unwrap()[4..]}));
    let follower = ok(log, json!({"op": "follower_new", "terms": terms, "ka": key(13), "kbs": key(14), "dest_a": f_dest["script"], "refund_b": f_refund["script"]}));
    let leader = ok(log, json!({"op": "leader_on_init", "state": leader["state"], "msg": follower["msg"]}));

    // The leader's deposit pays coin A's lock.
    let need = ok(log, json!({"op": "deposit_for", "amount": 9_000_000, "fee_rate": 2000}))["sats"].as_u64().unwrap();
    let utxos = json!([{"txid": "aa".repeat(32), "vout": 1, "value": need}]);
    let pay = |log: &mut Vec<Value>, chain: &str, dest: &Value, amount: u64, utxos: &Value| {
        ok(log, json!({"op": "pay", "chain": chain, "key": key(5), "utxos": utxos, "dest": dest, "amount": amount, "fee_rate": 2000, "change": l_refund["script"]}))
    };
    let lock = pay(log, "xbt", &leader["lock_script"], 9_000_000, &utxos);
    let accept = ok(log, json!({"op": "leader_accept", "state": leader["state"], "lock_tx": lock["hex"]}));
    let sigs = ok(log, json!({"op": "follower_on_accept", "state": follower["state"], "msg": accept["msg"]}));
    assert_eq!(sigs["a_lock_txid"], lock["txid"]);
    let leader = ok(log, json!({"op": "leader_on_sigs", "state": accept["state"], "msg": sigs["msg"]}));
    assert_eq!(leader["lock_tx"]["hex"], lock["hex"]);

    // The follower's deposit pays coin B's lock.
    let b_lock = pay(log, "btc", &sigs["b_lock_script"], 30_000, &json!([{"txid": "bb".repeat(32), "vout": 0, "value": 40_000}]));
    let release = ok(log, json!({"op": "leader_release", "state": leader["state"], "b_lock_tx": b_lock["hex"]}));
    let spend = ok(log, json!({"op": "follower_on_release", "state": sigs["state"], "msg": release["msg"]}));
    let take = ok(log, json!({"op": "leader_on_spend", "state": release["state"], "seen": spend["spend_tx"]["hex"], "b_lock_tx": b_lock["hex"]}));
    assert_eq!(take["tx"]["txid"].as_str().unwrap().len(), 64);

    // The ways out, from the same states.
    let refund = ok(log, json!({"op": "leader_refund", "state": release["state"]}));
    let f_refund_txs = ok(log, json!({"op": "follower_refund", "state": sigs["state"]}));
    assert_eq!(refund["refund_tx"]["txid"], f_refund_txs["refund_tx"]["txid"]);
    assert!(f_refund_txs["swipe_tx"]["hex"].is_string());
    ok(log, json!({"op": "follower_on_refund_spend", "state": sigs["state"], "seen": refund["refund_spend_tx"]["hex"], "b_lock_tx": b_lock["hex"]}));

    // The website's swap: a seller lists, a taker takes, the seller visits once, the taker
    // collects and a finisher with no secrets pays the seller. No service fee between users.
    const NOW: u32 = 1_800_000_000;
    let terms2 = json!({"chain_a": "btc", "chain_b": "xbt", "amount_a": 30_000, "amount_b": 9_000_000, "fee_rate_a": 5000, "fee_rate_b": 2000, "service_fee": null});
    ok(log, json!({"op": "terms_check", "terms": terms2}));
    let seller = ok(log, json!({"op": "seller_new", "terms": terms2, "seed": key(21), "recv_a": l_dest["script"], "refund_b": l_refund["script"]}));
    assert!(seller["deposit_address"].as_str().unwrap().starts_with("bc1q"));
    let taker = ok(log, json!({"op": "taker_new", "terms": terms2, "seed": key(22), "listing": seller["listing"], "recv_b": f_dest["script"], "refund_a": f_refund["script"], "now": NOW}));
    assert_eq!(taker["lock_a_address"].as_str().unwrap().len(), 62, "a P2WSH address to pay from any wallet");
    // The taker's wallet pays the lock; here a key of the test stands in for that wallet.
    let lock_a = ok(log, json!({"op": "pay", "chain": "btc", "key": key(5), "utxos": [{"txid": "cc".repeat(32), "vout": 0, "value": 50_000}],
        "dest": taker["lock_a_script"], "amount": 30_000, "fee_rate": 5000, "change": f_refund["script"]}));
    let take = ok(log, json!({"op": "taker_take", "state": taker["state"], "lock_a_tx": lock_a["hex"]}));
    assert_eq!(ok(log, json!({"op": "taker_refund", "state": taker["state"], "lock_a_tx": lock_a["hex"]}))["refund_a_tx"], take["refund_a_tx"]);

    let deposit = json!([{"txid": "dd".repeat(32), "vout": 1, "value": seller["deposit_sats"]}]);
    let back = ok(log, json!({"op": "seller_withdraw", "state": seller["state"], "utxos": deposit}));
    assert_eq!(back["txid"].as_str().unwrap().len(), 64, "an untaken listing's deposit can be taken back");
    let visit = ok(log, json!({"op": "seller_lock", "state": seller["state"], "take": take["take"], "utxos": deposit, "now": NOW + 600}));
    let again: Value = serde_json::from_str(&call(&json!({"op": "seller_lock", "state": visit["state"], "take": take["take"], "utxos": deposit, "now": NOW + 600}).to_string())).unwrap();
    assert_eq!(again["error"], "AlreadyLocked");

    let claim = ok(log, json!({"op": "taker_claim", "state": taker["state"], "locked": visit["locked"], "now": NOW + 1200}));
    assert_eq!(claim["lock_b_txid"], visit["lock_b_tx"]["txid"]);
    let paid = ok(log, json!({"op": "finish", "finisher": visit["finisher"], "seen": claim["claim_b_tx"]["hex"]}));
    assert_eq!(paid["claim_a_tx"]["txid"].as_str().unwrap().len(), 64);
    // Two swaps from two seeds share no key.
    let other = ok(log, json!({"op": "seller_new", "terms": terms2, "seed": key(23), "recv_a": l_dest["script"], "refund_b": l_refund["script"]}));
    assert_ne!(other["listing"]["ks"], seller["listing"]["ks"]);
    assert_ne!(other["deposit_address"], seller["deposit_address"]);

    // Errors are replies too.
    let bad: Value = serde_json::from_str(&call(&json!({"op": "address", "address": "1BvBMSEYstWetqTFn5Au4m4GFg7xJaNVN2"}).to_string())).unwrap();
    assert!(bad["error"].as_str().unwrap().contains("segwit"), "{bad}");
    assert!(call("not json").contains("\"error\""));

    std::fs::create_dir_all("target").unwrap();
    std::fs::write("target/api_transcript.json", serde_json::to_string(log).unwrap()).unwrap();
}
