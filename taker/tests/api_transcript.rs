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
    let dest = |log: &mut Vec<Value>, n: u8| ok(log, json!({"op": "key", "key": key(n)}));
    let (l_dest, l_refund, f_dest, f_refund, deposit) = (dest(log, 1), dest(log, 2), dest(log, 3), dest(log, 4), dest(log, 5));
    assert_eq!(dest(log, 5)["address"], deposit["address"]);
    assert!(deposit["address"].as_str().unwrap().starts_with("bc1q"));
    let back = ok(log, json!({"op": "address", "address": deposit["address"]}));
    assert_eq!(back["script"], deposit["script"]);

    // The swap: a seller lists, a taker takes, the seller visits once, the taker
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

    // A seller that declines signs the payment back; the taker sends it with no waiting, and
    // that seller state will not lock for the payment afterwards.
    let declined = ok(log, json!({"op": "seller_decline", "state": seller["state"], "take": take["take"]}));
    let cancel = ok(log, json!({"op": "taker_cancel", "state": taker["state"], "lock_a_tx": lock_a["hex"], "cancel_sig": declined["cancel_sig"]}));
    assert_eq!(cancel["txid"].as_str().unwrap().len(), 64);
    let checked = ok(log, json!({"op": "cancel_check", "terms": terms2, "listing": seller["listing"], "take": take["take"], "cancel_sig": declined["cancel_sig"]}));
    assert_eq!(checked["cancel_txid"], cancel["txid"], "the server sees the same cancel the taker sends");
    let bad: Value = serde_json::from_str(&call(&json!({"op": "cancel_check", "terms": terms2, "listing": seller["listing"], "take": take["take"], "cancel_sig": "30440220".to_string() + &"11".repeat(32) + "0220" + &"22".repeat(32)}).to_string())).unwrap();
    assert!(bad["error"].is_string(), "a signature that is not the seller's is refused");
    let refused: Value = serde_json::from_str(&call(&json!({"op": "seller_lock", "state": declined["state"], "take": take["take"], "utxos": [{"txid": "dd".repeat(32), "vout": 1, "value": seller["deposit_sats"]}], "now": NOW + 600}).to_string())).unwrap();
    assert!(refused["error"].as_str().unwrap().contains("signed that payment back"));
    // The taker may choose how long its payment stays locked, within the range.
    let short = ok(log, json!({"op": "taker_new", "terms": terms2, "seed": key(23), "listing": seller["listing"], "recv_b": f_dest["script"], "refund_a": f_refund["script"], "now": NOW, "lock_secs": 22 * 3600}));
    assert_eq!(ok(log, json!({"op": "taker_take_time", "state": short["state"]}))["refund_a_time"], NOW + 22 * 3600);
    let too_short: Value = serde_json::from_str(&call(&json!({"op": "taker_new", "terms": terms2, "seed": key(23), "listing": seller["listing"], "recv_b": f_dest["script"], "refund_a": f_refund["script"], "now": NOW, "lock_secs": 3600}).to_string())).unwrap();
    assert!(too_short["error"].as_str().unwrap().contains("lock period"));

    let deposit = json!([{"txid": "dd".repeat(32), "vout": 1, "value": seller["deposit_sats"]}]);
    let back = ok(log, json!({"op": "seller_withdraw", "state": seller["state"], "utxos": deposit}));
    assert_eq!(back["txid"].as_str().unwrap().len(), 64, "an untaken listing's deposit can be taken back");
    let visit = ok(log, json!({"op": "seller_lock", "state": seller["state"], "take": take["take"], "utxos": deposit, "now": NOW + 600}));
    let again: Value = serde_json::from_str(&call(&json!({"op": "seller_lock", "state": visit["state"], "take": take["take"], "utxos": deposit, "now": NOW + 600}).to_string())).unwrap();
    assert_eq!(again["error"], "AlreadyLocked");

    let claim = ok(log, json!({"op": "taker_claim", "state": taker["state"], "locked": visit["locked"], "now": NOW + 1200}));
    assert_eq!(claim["lock_b_txid"], visit["lock_b_tx"]["txid"]);
    // The claim too comes at the agreed fee and at three and ten times it.
    let claims = claim["claim_b_txs"].as_array().unwrap();
    assert_eq!(claims.len(), 3);
    assert_eq!(claims[0], claim["claim_b_tx"]);
    for c in claims {
        let same = ok(log, json!({"op": "finish", "finisher": visit["finisher"], "seen": c["hex"]}));
        assert_eq!(same["claim_a_tx"]["txid"].as_str().unwrap().len(), 64, "any version of the claim finishes the swap");
    }
    let paid = ok(log, json!({"op": "finish", "finisher": visit["finisher"], "seen": claim["claim_b_tx"]["hex"]}));
    assert_eq!(paid["claim_a_tx"]["txid"].as_str().unwrap().len(), 64);
    // The payout comes at the agreed fee and at three times it (ten times would be over a
    // tenth of this small coin, so that step is left out).
    let ladder = paid["claim_a_txs"].as_array().unwrap();
    assert_eq!(ladder.len(), 2);
    assert_eq!(ladder[0], paid["claim_a_tx"]);
    assert_ne!(ladder[1]["txid"], ladder[0]["txid"]);

    // The public checks, as the server runs them, and the judging of spends by signature.
    let proof = ok(log, json!({"op": "listing_check", "listing": seller["listing"], "deposit_pubkey": seller["deposit_pubkey"], "deposit_proof": seller["deposit_proof"], "terms": terms2}));
    assert_eq!(proof["deposit_script"], seller["deposit_script"]);
    assert_eq!(seller["proof_v"], 2, "the proof signs the terms");
    let checked = ok(log, json!({"op": "take_check", "terms": terms2, "listing": seller["listing"], "take": take["take"], "now": NOW + 600}));
    assert_eq!(checked["lock_a_script"], taker["lock_a_script"]);
    let locked = ok(log, json!({"op": "locked_check", "terms": terms2, "listing": seller["listing"], "take": take["take"], "locked": visit["locked"], "finisher": visit["finisher"], "refund_b_tx": visit["refund_b_tx"]["hex"]}));
    assert_eq!(locked["lock_b_txid"], visit["lock_b_tx"]["txid"]);
    for (n, payout) in ladder.iter().enumerate() {
        let kind = ok(log, json!({"op": "spend_kind", "chain": "btc", "lock_tx": lock_a["hex"], "script": taker["lock_a_witness_script"], "kt": taker["kt"], "ks": taker["ks"], "owner": taker["kt"], "seen": payout["hex"]}));
        assert_eq!(kind["kind"], "claim", "step {n}");
    }
    let kind = ok(log, json!({"op": "spend_kind", "chain": "btc", "lock_tx": lock_a["hex"], "script": taker["lock_a_witness_script"], "kt": taker["kt"], "ks": taker["ks"], "owner": taker["kt"], "seen": take["refund_a_tx"]["hex"]}));
    assert_eq!(kind["kind"], "refund");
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
