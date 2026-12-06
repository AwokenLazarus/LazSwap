//! Deep review, 2026-12-05 (the owner's pick, 2026-12-06): a listing's proof signs its terms.

use lazswap_taker::protocol2::*;
use lazswap_taker::sign::{self, Chain};

fn script(n: u8) -> bitcoin::ScriptBuf { sign::p2wpkh_script(&sign::pubkey(&[n; 32]).unwrap()) }
fn terms() -> Terms { Terms { chain_a: Chain::Btc, chain_b: Chain::Xbt, amount_a: 300_000, amount_b: 80_000_000, fee_rate_a: 2000, fee_rate_b: 2000, service_fee: None } }

#[test]
fn a_proof_that_signs_the_terms_is_good_for_those_terms_only() {
    let listing = Seller::new(terms(), [1; 32], script(2), script(3)).unwrap().listing().unwrap();
    let (pubkey, proof) = prove_listing_terms(&listing, &[8; 32], &terms()).unwrap();
    assert_eq!(check_listing_terms(&listing, &pubkey, &proof, &terms()).unwrap(), sign::p2wpkh_script(&pubkey));
    // Any other amount, rate or direction: not this proof.
    for t in [
        Terms { amount_a: 200_000, ..terms() },
        Terms { amount_b: 80_000_001, ..terms() },
        Terms { fee_rate_a: 2001, ..terms() },
        Terms { fee_rate_b: 1999, ..terms() },
        Terms { chain_a: Chain::Xbt, chain_b: Chain::Btc, ..terms() },
    ] {
        assert!(check_listing_terms(&listing, &pubkey, &proof, &t).is_err(), "{t:?}");
    }
    // Nor is it a proof of the first form (which signs no terms), nor the other way round.
    assert!(check_listing(&listing, &pubkey, &proof).is_err());
    let (_, first) = prove_listing(&listing, &[8; 32]).unwrap();
    assert!(check_listing_terms(&listing, &pubkey, &first, &terms()).is_err());
    assert!(check_listing(&listing, &pubkey, &first).is_ok(), "listings made before still check by the first form");
    // Another key's proof, or another listing's.
    let (other_key, other) = prove_listing_terms(&listing, &[9; 32], &terms()).unwrap();
    assert!(check_listing_terms(&listing, &pubkey, &other, &terms()).is_err());
    assert!(check_listing_terms(&listing, &other_key, &other, &terms()).is_ok());
    let listing2 = Seller::new(terms(), [5; 32], script(2), script(3)).unwrap().listing().unwrap();
    assert!(check_listing_terms(&listing2, &pubkey, &proof, &terms()).is_err());
}
