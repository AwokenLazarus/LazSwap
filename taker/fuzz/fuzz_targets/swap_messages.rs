//! A real swap's messages with bytes changed by the fuzzer, fed to every step that takes input
//! from the other party or from storage. Two things are asked of every outcome:
//!   - no step stops the program;
//!   - whatever the finisher returns is the payout the seller signed, to the seller's address,
//!     and whatever the taker's claim returns pays the taker's address: nothing an attacker
//!     can write into a message redirects a coin.
#![no_main]
use bitcoin::{Amount, OutPoint, ScriptBuf, Transaction, TxIn, TxOut};
use lazswap_taker::protocol2::{check_locked, check_take, Finisher, Locked, Seller, Take, Taker, Terms};
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::wallet::Utxo;
use libfuzzer_sys::fuzz_target;
use std::sync::OnceLock;

const NOW: u32 = 1_800_000_000;

fn script(n: u8) -> ScriptBuf {
    sign::p2wpkh_script(&sign::pubkey(&[n; 32]).unwrap())
}

fn paying(spk: ScriptBuf, sats: u64) -> Transaction {
    Transaction {
        version: bitcoin::transaction::Version::TWO,
        lock_time: bitcoin::absolute::LockTime::ZERO,
        input: vec![TxIn { previous_output: OutPoint::null(), ..Default::default() }],
        output: vec![TxOut { value: Amount::from_sat(sats), script_pubkey: spk }],
    }
}

struct World {
    terms: Terms,
    seller: Seller,
    taker: Taker,
    take: String,
    locked: String,
    finisher: String,
    claim_b: Transaction,
    utxos: [Utxo; 1],
}

fn world() -> &'static World {
    static W: OnceLock<World> = OnceLock::new();
    W.get_or_init(|| {
        let terms = Terms { chain_a: Chain::Btc, chain_b: Chain::Xbt, amount_a: 300_000, amount_b: 80_000_000, fee_rate_a: 2000, fee_rate_b: 2000, service_fee: None };
        let seller = Seller::new(terms.clone(), [1; 32], script(2), script(3)).unwrap();
        let taker = Taker::new(terms.clone(), [4; 32], [5; 32], seller.listing().unwrap(), script(6), script(7), NOW).unwrap();
        let (take, _) = taker.take(&paying(taker.lock_a_script().unwrap().to_p2wsh(), 300_000)).unwrap();
        let utxos = [Utxo { txid: paying(script(9), 1).compute_txid(), vout: 0, value: 80_010_000 }];
        let visit = seller.clone().lock(&take, &[8u8; 32], &utxos, NOW).unwrap();
        let claim_b = taker.claim(&visit.locked, NOW).unwrap();
        World { terms, seller, taker, take: serde_json::to_string(&take).unwrap(), locked: serde_json::to_string(&visit.locked).unwrap(),
            finisher: serde_json::to_string(&visit.finisher).unwrap(), claim_b, utxos }
    })
}

/// Applies the fuzzer's edits to a JSON text: (position, byte) pairs.
fn mutate(text: &str, edits: &[u8]) -> String {
    let mut bytes = text.as_bytes().to_vec();
    for e in edits.chunks_exact(3) {
        let at = (usize::from(e[0]) << 8 | usize::from(e[1])) % bytes.len();
        bytes[at] = e[2];
    }
    String::from_utf8_lossy(&bytes).into_owned()
}

fuzz_target!(|data: &[u8]| {
    let w = world();
    let Some((&which, edits)) = data.split_first() else { return };
    let seller_addr = script(2);
    let taker_addr = script(6);
    match which % 3 {
        0 => {
            if let Ok(take) = serde_json::from_str::<Take>(&mutate(&w.take, edits)) {
                let _ = check_take(&w.terms, &w.seller.listing().unwrap(), &take, NOW);
                if let Ok(visit) = w.seller.clone().lock(&take, &[8u8; 32], &w.utxos, NOW) {
                    // What the seller signed for pays the seller, in full.
                    assert_eq!(visit.finisher.claim_a_tx.output[0].script_pubkey, seller_addr);
                    assert!(visit.finisher.claim_a_tx.output[0].value.to_sat() > 299_000);
                    // Every higher-fee version too: one output, to the seller, and never more
                    // than a tenth of the coin to the miner.
                    for bump in &visit.finisher.bumps {
                        assert_eq!(bump.claim_a_tx.output.len(), 1);
                        assert_eq!(bump.claim_a_tx.output[0].script_pubkey, seller_addr);
                        assert!(bump.claim_a_tx.output[0].value.to_sat() >= 270_000);
                    }
                }
            }
        }
        1 => {
            if let Ok(locked) = serde_json::from_str::<Locked>(&mutate(&w.locked, edits)) {
                if let Ok(claim) = w.taker.claim(&locked, NOW) {
                    assert_eq!(claim.output.len(), 1);
                    assert_eq!(claim.output[0].script_pubkey, taker_addr);
                    assert!(claim.output[0].value.to_sat() > 79_990_000);
                }
                // Every version of the claim: to the taker, never more than a tenth to the miner.
                if let Ok(all) = w.taker.claim_all(&locked, NOW) {
                    for claim in &all {
                        assert_eq!(claim.output.len(), 1);
                        assert_eq!(claim.output[0].script_pubkey, taker_addr);
                        assert!(claim.output[0].value.to_sat() >= 72_000_000);
                    }
                }
                if let (Ok(take), Ok(fin)) = (serde_json::from_str::<Take>(&w.take), serde_json::from_str::<Finisher>(&w.finisher)) {
                    let _ = check_locked(&w.terms, &w.seller.listing().unwrap(), &take, &locked, &fin, &w.claim_b);
                }
            }
        }
        _ => {
            if let Ok(fin) = serde_json::from_str::<Finisher>(&mutate(&w.finisher, edits)) {
                let original: Finisher = serde_json::from_str(&w.finisher).unwrap();
                if let Ok(paid) = fin.finish(&w.claim_b) {
                    // A finisher that still works after being tampered with can only be one whose
                    // payout is untouched: the signatures cover it.
                    assert_eq!(paid.output, original.claim_a_tx.output);
                    assert_eq!(paid.input[0].previous_output, original.claim_a_tx.input[0].previous_output);
                }
                // The same for the whole ladder: whatever comes out is one of the payouts the two
                // parties signed, spending lock A and paying the seller. Nothing new can be made.
                if let Ok(all) = fin.finish_all(&w.claim_b) {
                    let signed: Vec<_> = std::iter::once(&original.claim_a_tx).chain(original.bumps.iter().map(|b| &b.claim_a_tx)).collect();
                    for paid in &all {
                        assert!(signed.iter().any(|t| t.output == paid.output && t.input[0].previous_output == paid.input[0].previous_output && t.lock_time == paid.lock_time && t.input[0].sequence == paid.input[0].sequence),
                            "a payout nobody signed came out of a tampered finisher");
                        assert_eq!(paid.output[0].script_pubkey, seller_addr);
                    }
                }
            }
        }
    }
});
