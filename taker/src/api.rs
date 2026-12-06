//! Everything the page needs, as one function from a JSON request to a JSON reply.
//!
//! The page keeps each swap as an opaque `state` string, hands it in with every step and stores
//! the one that comes back. All bytes are hex. A reply is `{"ok": {...}}` or `{"error": "..."}`.
//! The swap is the `seller_*`, `taker_*` and `finish` operations, the steps of
//! [`crate::protocol2`]. The caller does the networking and reads the chains.

use std::str::FromStr;

use bitcoin::consensus::{deserialize, serialize};
use bitcoin::{Address, Network, ScriptBuf, Transaction};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};

use crate::protocol2;
use crate::sign::{self, Chain};
use crate::wallet::{self, Utxo};

type Reply = Result<Value, String>;

fn err(e: impl std::fmt::Debug) -> String {
    format!("{e:?}")
}

fn field<T: DeserializeOwned>(req: &Value, name: &str) -> Result<T, String> {
    serde_json::from_value(req.get(name).cloned().unwrap_or(Value::Null)).map_err(|e| format!("{name}: {e}"))
}

fn bytes(req: &Value, name: &str) -> Result<Vec<u8>, String> {
    hex::decode(field::<String>(req, name)?).map_err(|e| format!("{name}: {e}"))
}

fn fixed<const N: usize>(req: &Value, name: &str) -> Result<[u8; N], String> {
    bytes(req, name)?.try_into().map_err(|_| format!("{name}: must be {N} bytes"))
}

fn tx(req: &Value, name: &str) -> Result<Transaction, String> {
    deserialize(&bytes(req, name)?).map_err(|e| format!("{name}: {e}"))
}

fn state<T: DeserializeOwned>(req: &Value) -> Result<T, String> {
    serde_json::from_str(&field::<String>(req, "state")?).map_err(|e| format!("state: {e}"))
}

fn save(state: &impl serde::Serialize) -> Result<String, String> {
    serde_json::to_string(state).map_err(err)
}

fn tx_out(tx: &Transaction) -> Value {
    json!({"hex": hex::encode(serialize(tx)), "txid": tx.compute_txid().to_string()})
}

fn network(req: &Value) -> Result<Network, String> {
    match field::<Option<String>>(req, "network")?.as_deref() {
        None | Some("main") => Ok(Network::Bitcoin),
        Some("regtest") => Ok(Network::Regtest),
        Some(other) => Err(format!("network: {other}")),
    }
}

fn address_of(script: &ScriptBuf, network: Network) -> Result<String, String> {
    Address::from_script(script, network).map(|a| a.to_string()).map_err(err)
}

/// One of a swap's secrets, from the swap's random seed. The seed never leaves the page; every
/// swap has its own, so no key and no `y` is ever used twice.
fn derive(seed: &[u8; 32], label: &str) -> [u8; 32] {
    use bitcoin::hashes::{sha256, Hash, HashEngine};
    let mut engine = sha256::Hash::engine();
    engine.input(b"LazSwap/seed/v1/");
    engine.input(label.as_bytes());
    engine.input(seed);
    sha256::Hash::from_engine(engine).to_byte_array()
}

fn script(req: &Value, name: &str) -> Result<ScriptBuf, String> {
    Ok(ScriptBuf::from(bytes(req, name)?))
}

/// A listing from its terms: the swap key from `seed`, the given deposit key and refund address.
fn new_listing(req: &Value, terms: protocol2::Terms, seed: &[u8; 32], refund_b: ScriptBuf, deposit_key: [u8; 32]) -> Reply {
    let seller = protocol2::Seller::new(terms.clone(), derive(seed, "ks"), script(req, "recv_a")?, refund_b.clone()).map_err(err)?;
    let deposit_script = sign::p2wpkh_script(&sign::pubkey(&deposit_key).map_err(err)?);
    let listing = seller.listing().map_err(err)?;
    // The proof signs the terms too (its second form): good for this price only.
    let (deposit_pubkey, deposit_proof) = protocol2::prove_listing_terms(&listing, &deposit_key, &terms).map_err(err)?;
    let state = SellerState { seller, deposit_key, chain_b: terms.chain_b, amount_b: terms.amount_b, fee_rate_b: terms.fee_rate_b, refund_b };
    Ok(json!({"state": save(&state)?, "listing": listing, "deposit_pubkey": hex::encode(deposit_pubkey), "deposit_proof": hex::encode(deposit_proof), "proof_v": 2, "deposit_script": hex::encode(deposit_script.as_bytes()),
        "deposit_address": address_of(&deposit_script, network(req)?)?, "deposit_sats": wallet::deposit_for(terms.amount_b, terms.fee_rate_b)}))
}

/// A seller as the page keeps it: the swap state and the key of its deposit address.
#[derive(serde::Serialize, serde::Deserialize)]
struct SellerState {
    seller: protocol2::Seller,
    #[serde(with = "crate::hexser")]
    deposit_key: [u8; 32],
    chain_b: Chain,
    amount_b: u64,
    fee_rate_b: u64,
    refund_b: ScriptBuf,
}

fn dispatch2(op: &str, req: &Value) -> Option<Reply> {
    Some((|| -> Reply {
        match op {
            "terms_check" => {
                field::<protocol2::Terms>(req, "terms")?.validate().map_err(err)?;
                Ok(json!({}))
            }
            // A listing: the seller's public part, and the address to fund it at.
            "seller_new" => {
                let terms: protocol2::Terms = field(req, "terms")?;
                let seed: [u8; 32] = fixed(req, "seed")?;
                new_listing(req, terms, &seed, script(req, "refund_b")?, derive(&seed, "deposit"))
            }
            // A listing made again from an earlier one's deposit (2026-12-05: a deposit a little
            // short of its amount, the seller's wallet having taken its fee out). The deposit key
            // and refund address are the earlier listing's, so the coins already there fund it;
            // the swap key comes from a fresh seed, so no swap key is used twice. The coins and
            // the chains stay as they were, and the amount may only shrink.
            "seller_relist" => {
                let old: SellerState = state(req)?;
                let terms: protocol2::Terms = field(req, "terms")?;
                let seed: [u8; 32] = fixed(req, "seed")?;
                terms.validate().map_err(err)?;
                if terms.chain_b != old.chain_b {
                    return Err("a listing made again keeps its coins".into());
                }
                if terms.amount_b > old.amount_b {
                    return Err("a listing made again may only be smaller".into());
                }
                // The earlier listing's seed would give it the same swap key again.
                if derive(&seed, "deposit") == old.deposit_key {
                    return Err("a fresh seed is needed".into());
                }
                new_listing(req, terms, &seed, old.refund_b, old.deposit_key)
            }
            // The seller's one visit. `take.lock_a_tx` must be confirmed on chain: the page checks.
            "seller_lock" => {
                let mut st: SellerState = state(req)?;
                let take: protocol2::Take = field(req, "take")?;
                let utxos: Vec<Utxo> = field(req, "utxos")?;
                let visit = st.seller.lock(&take, &st.deposit_key, &utxos, field(req, "now")?).map_err(err)?;
                Ok(json!({"state": save(&st)?, "lock_b_tx": tx_out(&visit.lock_b_tx), "locked": visit.locked, "finisher": visit.finisher, "refund_b_tx": tx_out(&visit.refund_b_tx)}))
            }
            // Declines a taker that has paid: the seller's signature on lock A paid straight back.
            // The page must save the returned state before it sends the signature anywhere.
            "seller_decline" => {
                let mut st: SellerState = state(req)?;
                let take: protocol2::Take = field(req, "take")?;
                let sig = st.seller.decline(&take).map_err(err)?;
                Ok(json!({"state": save(&st)?, "cancel_sig": hex::encode(sig)}))
            }
            // Takes a listing's deposit back to the seller's refund address.
            "seller_withdraw" => {
                let st: SellerState = state(req)?;
                let utxos: Vec<Utxo> = field(req, "utxos")?;
                Ok(tx_out(&wallet::sweep(st.chain_b, &st.deposit_key, &utxos, st.refund_b.clone(), st.fee_rate_b).map_err(err)?))
            }
            // Coins sent to the deposit's address on the OTHER chain (a wrong wallet, or a copy): the
            // same sweep, signed that chain's way, at its fee rate, to the seller's receive address,
            // which is the one given for that chain (deep review, 2026-12-05: not the refund script,
            // an address given for the listing's own chain).
            "seller_withdraw_twin" => {
                let st: SellerState = state(req)?;
                let utxos: Vec<Utxo> = field(req, "utxos")?;
                let rate: u64 = field(req, "fee_rate")?;
                let other = match st.chain_b {
                    sign::Chain::Btc => sign::Chain::Xbt,
                    sign::Chain::Xbt => sign::Chain::Btc,
                };
                Ok(tx_out(&wallet::sweep(other, &st.deposit_key, &utxos, st.seller.listing().map_err(err)?.recv_a, rate).map_err(err)?))
            }
            "taker_new" => {
                let terms: protocol2::Terms = field(req, "terms")?;
                let seed: [u8; 32] = fixed(req, "seed")?;
                // How long the payment stays locked if the seller never answers: the taker's choice.
                let lock_secs = field::<Option<u32>>(req, "lock_secs")?.unwrap_or(protocol2::TAKER_LOCK_SECS);
                let taker = protocol2::Taker::with_lock(terms.clone(), derive(&seed, "kt"), derive(&seed, "y"), field(req, "listing")?, script(req, "recv_b")?, script(req, "refund_a")?, field(req, "now")?, lock_secs).map_err(err)?;
                let (witness_script, kt, ks) = taker.lock_a().map_err(err)?;
                let lock = witness_script.to_p2wsh();
                Ok(json!({"state": save(&taker)?, "lock_a_witness_script": hex::encode(witness_script.as_bytes()), "kt": hex::encode(kt), "ks": hex::encode(ks), "lock_a_script": hex::encode(lock.as_bytes()), "lock_a_address": address_of(&lock, network(req)?)?, "amount": terms.amount_a}))
            }
            // The taker's payment as seen on chain: the message for the seller, and the refund.
            "taker_take" => {
                let taker: protocol2::Taker = state(req)?;
                let (take, refund) = taker.take(&tx(req, "lock_a_tx")?).map_err(err)?;
                Ok(json!({"take": take, "refund_a_tx": tx_out(&refund)}))
            }
            // The refund alone, for a payment that is not the agreed one.
            "taker_refund" => {
                let taker: protocol2::Taker = state(req)?;
                Ok(json!({"refund_a_tx": tx_out(&taker.refund(&tx(req, "lock_a_tx")?).map_err(err)?)}))
            }
            // The refund for a copy of the payment on the other chain (replay).
            "taker_refund_twin" => {
                let taker: protocol2::Taker = state(req)?;
                Ok(json!({"refund_a_tx": tx_out(&taker.refund_twin(&tx(req, "lock_a_tx")?).map_err(err)?)}))
            }
            // The seller declined: the taker's payment back now, with both signatures.
            "taker_cancel" => {
                let taker: protocol2::Taker = state(req)?;
                Ok(tx_out(&taker.cancel(&tx(req, "lock_a_tx")?, &bytes(req, "cancel_sig")?).map_err(err)?))
            }
            // When the taker's refund becomes valid.
            "taker_take_time" => {
                let taker: protocol2::Taker = state(req)?;
                Ok(json!({"refund_a_time": taker.refund_time()}))
            }
            "taker_claim" => {
                let taker: protocol2::Taker = state(req)?;
                let locked: protocol2::Locked = field(req, "locked")?;
                // `claim_b_tx` is the claim at the agreed fee; `claim_b_txs` is that one followed by
                // the same claim at each higher fee, for replacing one that does not confirm.
                let all = taker.claim_all(&locked, field(req, "now")?).map_err(err)?;
                Ok(json!({"claim_b_tx": tx_out(&all[0]), "claim_b_txs": all.iter().map(tx_out).collect::<Vec<_>>(), "lock_b_txid": locked.lock_b_tx.compute_txid().to_string(),
                    "lock_b_witness_script": hex::encode(taker.lock_b_script(locked.refund_b_time).map_err(err)?.as_bytes())}))
            }
            // What a transaction spending a lock is, judged by its signatures: "claim" or "refund".
            // Fails for anything else, such as bytes that only name the lock's outpoint.
            "spend_kind" => {
                let kind = protocol2::classify_spend(field(req, "chain")?, &tx(req, "lock_tx")?, &script(req, "script")?, &fixed(req, "kt")?, &fixed(req, "ks")?, &fixed(req, "owner")?, &tx(req, "seen")?).map_err(err)?;
                Ok(json!({"kind": if kind == protocol2::SpendKind::Claim { "claim" } else { "refund" }, "txid": tx(req, "seen")?.compute_txid().to_string()}))
            }
            // The public check of a seller's decline, as the server runs it.
            "cancel_check" => {
                let txid = protocol2::check_cancel(&field(req, "terms")?, &field(req, "listing")?, &field(req, "take")?, &bytes(req, "cancel_sig")?).map_err(err)?;
                Ok(json!({"cancel_txid": txid.to_string()}))
            }
            // A listing's proof that its poster holds the deposit key.
            "listing_check" => {
                // With `terms`: the second form, which signs them. Without: the first, for listings
                // made before it.
                let (listing, pubkey, proof) = (field(req, "listing")?, fixed(req, "deposit_pubkey")?, bytes(req, "deposit_proof")?);
                let spk = match req.get("terms").filter(|t| !t.is_null()) {
                    Some(_) => protocol2::check_listing_terms(&listing, &pubkey, &proof, &field(req, "terms")?),
                    None => protocol2::check_listing(&listing, &pubkey, &proof),
                }
                .map_err(err)?;
                Ok(json!({"deposit_script": hex::encode(spk.as_bytes())}))
            }
            // The public checks of a take and of a seller's visit, as the server runs them.
            "take_check" => {
                let take: protocol2::Take = field(req, "take")?;
                let spk = protocol2::check_take(&field(req, "terms")?, &field(req, "listing")?, &take, field(req, "now")?).map_err(err)?;
                let listing: protocol2::Listing = field(req, "listing")?;
                let witness_script = crate::swap2::lock_script(&take.kt, &listing.ks, &take.kt, take.refund_a_time);
                Ok(json!({"lock_a_script": hex::encode(spk.as_bytes()), "lock_a_witness_script": hex::encode(witness_script.as_bytes()), "kt": hex::encode(take.kt), "ks": hex::encode(listing.ks),
                    "lock_a_txid": take.lock_a_tx.compute_txid().to_string(), "lock_a_tx": hex::encode(serialize(&take.lock_a_tx)), "refund_a_time": take.refund_a_time}))
            }
            "locked_check" => {
                let locked: protocol2::Locked = field(req, "locked")?;
                let spk = protocol2::check_locked(&field(req, "terms")?, &field(req, "listing")?, &field(req, "take")?, &locked, &field(req, "finisher")?, &tx(req, "refund_b_tx")?).map_err(err)?;
                Ok(json!({"lock_b_script": hex::encode(spk.as_bytes()), "lock_b_txid": locked.lock_b_tx.compute_txid().to_string(), "refund_b_time": locked.refund_b_time,
                    "refund_b_txid": tx(req, "refund_b_tx")?.compute_txid().to_string()}))
            }
            // Pays the seller from the taker's claim. Needs no secret: anyone may run it.
            "finish" => {
                let finisher: protocol2::Finisher = field(req, "finisher")?;
                // `claim_a_tx` is the payout at the agreed fee; `claim_a_txs` is that one followed
                // by the same payout at each higher fee, for replacing one that does not confirm.
                let all = finisher.finish_all(&tx(req, "seen")?).map_err(err)?;
                Ok(json!({"claim_a_tx": tx_out(&all[0]), "claim_a_txs": all.iter().map(tx_out).collect::<Vec<_>>()}))
            }
            other => Err(format!("unknown op: {other}")),
        }
    })())
}

const KNOWN2: [&str; 20] = ["spend_kind", "listing_check", "take_check", "locked_check", "cancel_check", "terms_check", "seller_new", "seller_relist", "seller_lock", "seller_decline", "seller_withdraw", "seller_withdraw_twin", "taker_new", "taker_take", "taker_take_time", "taker_refund", "taker_refund_twin", "taker_cancel", "taker_claim", "finish"];

/// One request. See the module's tests for each operation's fields.
pub fn call(request: &str) -> String {
    let reply = serde_json::from_str::<Value>(request).map_err(err).and_then(|req| dispatch(&req));
    match reply {
        Ok(v) => json!({"ok": v}),
        Err(e) => json!({"error": e}),
    }
    .to_string()
}

fn dispatch(req: &Value) -> Reply {
    let op: String = field(req, "op")?;
    if KNOWN2.contains(&op.as_str()) {
        return dispatch2(&op, req).unwrap_or_else(|| Err(format!("unknown op: {op}")));
    }
    match op.as_str() {
        // A key's public half and the address coins are sent to. Both chains share the format.
        "key" => {
            let pubkey = sign::pubkey(&fixed(req, "key")?).map_err(err)?;
            let script = sign::p2wpkh_script(&pubkey);
            Ok(json!({"pubkey": hex::encode(pubkey), "script": hex::encode(script.as_bytes()), "address": address_of(&script, network(req)?)?}))
        }
        // An address the user typed, as the script it pays. Segwit addresses only.
        "address" => {
            let text: String = field(req, "address")?;
            let address = Address::from_str(&text).map_err(err)?.require_network(network(req)?).map_err(err)?;
            let script = address.script_pubkey();
            if !script.is_witness_program() {
                return Err("not a segwit address (bc1...)".into());
            }
            Ok(json!({"script": hex::encode(script.as_bytes()), "p2wpkh": script.is_p2wpkh()}))
        }
        "script_address" => Ok(json!({"address": address_of(&ScriptBuf::from(bytes(req, "script")?), network(req)?)?})),
        // Which output of a transaction pays a script, and how much.
        "find_output" => {
            let (tx, spk) = (tx(req, "tx")?, ScriptBuf::from(bytes(req, "script")?));
            let (vout, out) = tx.output.iter().enumerate().find(|(_, o)| o.script_pubkey == spk).ok_or("no output pays that script")?;
            Ok(json!({"vout": vout, "value": out.value.to_sat(), "txid": tx.compute_txid().to_string()}))
        }
        // A transaction as it travels inside a message (JSON): its id and its bytes.
        "tx_of" => Ok(tx_out(&field::<Transaction>(req, "tx")?)),
        // How a transaction's first input is shaped: used to tell a claim from a refund.
        "witness_items" => Ok(json!({"items": tx(req, "tx")?.input.first().map_or(0, |i| i.witness.len())})),
        // A transaction's plain facts: its id, its lock time, what it spends and what it pays.
        "tx_info" => {
            let t = tx(req, "tx")?;
            Ok(json!({"txid": t.compute_txid().to_string(), "lock_time": t.lock_time.to_consensus_u32(),
                "inputs": t.input.iter().map(|i| json!({"txid": i.previous_output.txid.to_string(), "vout": i.previous_output.vout})).collect::<Vec<_>>(),
                "outputs": t.output.iter().map(|o| json!({"script": hex::encode(o.script_pubkey.as_bytes()), "value": o.value.to_sat()})).collect::<Vec<_>>()}))
        }
        // The output script (P2WSH) of a witness script.
        "p2wsh" => Ok(json!({"script": hex::encode(ScriptBuf::from(bytes(req, "script")?).to_p2wsh().as_bytes())})),
        "txid" => Ok(json!({"txid": tx(req, "tx")?.compute_txid().to_string()})),
        // Whether a transaction spends a given output.
        "spends" => {
            let (tx, txid, vout): (_, String, u32) = (tx(req, "tx")?, field(req, "txid")?, field(req, "vout")?);
            Ok(json!({"spends": tx.input.iter().any(|i| i.previous_output.vout == vout && i.previous_output.txid.to_string() == txid)}))
        }
        // The script of the one output of a transaction that carries exactly `value`.
        "find_output_script" => {
            let (tx, value): (_, u64) = (tx(req, "tx")?, field(req, "value")?);
            let mut hits = tx.output.iter().filter(|o| o.value.to_sat() == value);
            match (hits.next(), hits.next()) {
                (Some(o), None) => Ok(json!({"script": hex::encode(o.script_pubkey.as_bytes())})),
                _ => Err("not exactly one output of that value".into()),
            }
        }
        "deposit_for" => Ok(json!({"sats": wallet::deposit_for(field(req, "amount")?, field(req, "fee_rate")?)})),
        // Pays `amount` to `dest` from the coins at a key's address; the rest goes to `change`.
        "pay" => {
            let utxos: Vec<Utxo> = field(req, "utxos")?;
            let paid = wallet::pay(field::<Chain>(req, "chain")?, &fixed(req, "key")?, &utxos, ScriptBuf::from(bytes(req, "dest")?), field(req, "amount")?, field(req, "fee_rate")?, ScriptBuf::from(bytes(req, "change")?));
            Ok(tx_out(&paid.map_err(err)?))
        }
        other => Err(format!("unknown op: {other}")),
    }
}

/// The same function for a WebAssembly host, which passes the request as bytes in the module's
/// memory: `lazswap_alloc` a buffer, write the request, `lazswap_call` it, read the reply from
/// the returned pointer and length (packed as `ptr << 32 | len`), then `lazswap_free` both.
#[cfg(target_arch = "wasm32")]
mod wasm {
    #[no_mangle]
    pub extern "C" fn lazswap_alloc(len: usize) -> *mut u8 {
        let mut buf = Vec::<u8>::with_capacity(len.max(1));
        let ptr = buf.as_mut_ptr();
        std::mem::forget(buf);
        ptr
    }

    /// # Safety
    /// `ptr` and `len` are a buffer from `lazswap_alloc` or a reply from `lazswap_call`.
    #[no_mangle]
    pub unsafe extern "C" fn lazswap_free(ptr: *mut u8, len: usize) {
        drop(Vec::from_raw_parts(ptr, 0, len.max(1)));
    }

    /// # Safety
    /// `ptr` and `len` are a buffer from `lazswap_alloc` holding `len` written bytes.
    #[no_mangle]
    pub unsafe extern "C" fn lazswap_call(ptr: *const u8, len: usize) -> u64 {
        let request = String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len));
        let reply = super::call(&request).into_bytes().into_boxed_slice();
        let len = reply.len();
        let packed = ((Box::into_raw(reply) as *mut u8 as u64) << 32) | len as u64;
        packed
    }
}
