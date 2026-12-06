//! A listing made again from an earlier one's deposit (2026-12-05: a deposit a little short of
//! its amount, the seller's wallet having taken its fee out).

use lazswap_taker::api::call;
use serde_json::{json, Value};

fn run(request: Value) -> Value {
    serde_json::from_str(&call(&request.to_string())).unwrap()
}
fn ok(request: Value) -> Value {
    let reply = run(request.clone());
    assert!(reply["error"].is_null(), "{}: {}", request["op"], reply["error"]);
    reply["ok"].clone()
}
fn key(n: u8) -> String {
    hex::encode([n; 32])
}

#[test]
fn a_listing_made_again_keeps_its_deposit_takes_a_fresh_swap_key_and_locks_from_the_coins_there() {
    const NOW: u32 = 1_800_000_000;
    let dest = |n: u8| ok(json!({"op": "key", "key": key(n)}));
    let (l_dest, l_refund, f_dest, f_refund) = (dest(1), dest(2), dest(3), dest(4));
    let terms = json!({"chain_a": "xbt", "chain_b": "btc", "amount_a": 334_430_000u64, "amount_b": 926_200, "fee_rate_a": 16000, "fee_rate_b": 16000, "service_fee": null});
    let first = ok(json!({"op": "seller_new", "terms": terms, "seed": key(21), "recv_a": l_dest["script"], "refund_b": l_refund["script"]}));
    // What arrived: 3,023 sats short. The listing shrinks to fit, at the same price.
    let have = first["deposit_sats"].as_u64().unwrap() - 3_023;
    let fee_part = first["deposit_sats"].as_u64().unwrap() - 926_200;
    let amount_b = have - fee_part;
    let smaller = json!({"chain_a": "xbt", "chain_b": "btc", "amount_a": 334_430_000u64 * amount_b / 926_200, "amount_b": amount_b, "fee_rate_a": 16000, "fee_rate_b": 16000, "service_fee": null});
    let again = ok(json!({"op": "seller_relist", "state": first["state"], "terms": smaller, "seed": key(31), "recv_a": l_dest["script"]}));
    // The same deposit address and key; a different swap key.
    assert_eq!(again["deposit_address"], first["deposit_address"]);
    assert_eq!(again["deposit_pubkey"], first["deposit_pubkey"]);
    assert_ne!(again["listing"]["ks"], first["listing"]["ks"]);
    assert_eq!(again["deposit_sats"].as_u64().unwrap(), have, "the coins already there fund it exactly");
    // Its proof stands: the deposit key signed this listing.
    let checked = ok(json!({"op": "listing_check", "listing": again["listing"], "deposit_pubkey": again["deposit_pubkey"], "deposit_proof": again["deposit_proof"], "terms": smaller}));
    assert_eq!(checked["deposit_script"], again["deposit_script"]);
    // A whole take against it: the seller locks from the one coin that arrived, with change to
    // the earlier listing's refund address.
    let taker = ok(json!({"op": "taker_new", "terms": smaller, "seed": key(22), "listing": again["listing"], "recv_b": f_dest["script"], "refund_a": f_refund["script"], "now": NOW}));
    let lock_a = ok(json!({"op": "pay", "chain": "xbt", "key": key(5), "utxos": [{"txid": "cc".repeat(32), "vout": 0, "value": 400_000_000u64}],
        "dest": taker["lock_a_script"], "amount": smaller["amount_a"], "fee_rate": 16000, "change": f_refund["script"]}));
    let take = ok(json!({"op": "taker_take", "state": taker["state"], "lock_a_tx": lock_a["hex"]}));
    let coin = json!([{"txid": "dd".repeat(32), "vout": 1, "value": have}]);
    let visit = ok(json!({"op": "seller_lock", "state": again["state"], "take": take["take"], "utxos": coin, "now": NOW + 600}));
    assert_eq!(visit["lock_b_tx"]["txid"].as_str().unwrap().len(), 64);
    // The earlier listing's own state could not lock from that coin: it was short.
    let short = run(json!({"op": "seller_lock", "state": first["state"], "take": take["take"], "utxos": coin, "now": NOW + 600}));
    assert!(short["error"].is_string());
}

#[test]
fn a_listing_made_again_may_not_grow_change_coins_or_reuse_its_seed() {
    let dest = |n: u8| ok(json!({"op": "key", "key": key(n)}));
    let (l_dest, l_refund) = (dest(1), dest(2));
    let terms = json!({"chain_a": "xbt", "chain_b": "btc", "amount_a": 300_000_000u64, "amount_b": 900_000, "fee_rate_a": 16000, "fee_rate_b": 16000, "service_fee": null});
    let first = ok(json!({"op": "seller_new", "terms": terms, "seed": key(21), "recv_a": l_dest["script"], "refund_b": l_refund["script"]}));
    let with = |t: Value, seed: u8| run(json!({"op": "seller_relist", "state": first["state"], "terms": t, "seed": key(seed), "recv_a": l_dest["script"]}));
    let bigger = json!({"chain_a": "xbt", "chain_b": "btc", "amount_a": 300_000_000u64, "amount_b": 900_001, "fee_rate_a": 16000, "fee_rate_b": 16000, "service_fee": null});
    assert!(with(bigger, 31)["error"].as_str().unwrap().contains("smaller"));
    let flipped = json!({"chain_a": "btc", "chain_b": "xbt", "amount_a": 900_000, "amount_b": 300_000, "fee_rate_a": 16000, "fee_rate_b": 16000, "service_fee": null});
    assert!(with(flipped, 31)["error"].as_str().unwrap().contains("keeps its coins"));
    assert!(with(terms.clone(), 21)["error"].as_str().unwrap().contains("fresh seed"));
    assert!(with(terms, 31)["error"].is_null(), "the same size is allowed");
}
