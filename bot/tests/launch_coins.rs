//! Launch, 2026-12-03: one 5.1 XBT coin backed the 0.5 XBT listing, so the 1 and 1.5 XBT listings
//! had no coin and the wallet was never split.
use bitcoin::hashes::Hash;
use bitcoin::Txid;
use lazswap_bot::chain::Utxo;
use lazswap_bot::price::SATS;
use lazswap_bot::seller::{listing_selection, lock_selection, shapeable};

fn coin(n: u8, value: u64) -> Utxo {
    Utxo { txid: Txid::from_raw_hash(Hash::from_byte_array([n; 32])), vout: 0, value, confirmed: true }
}
const RATE: u64 = 2_000;

#[test]
fn a_listing_never_holds_a_coin_over_twice_its_size() {
    let big = [coin(1, 510_000_000), coin(2, 9_000_000)];
    // The lock alone would take the 5.1 coin for 0.5 XBT; a listing does not.
    assert!(lock_selection(&big, SATS / 2, RATE).is_some());
    assert!(listing_selection(&big, SATS / 2, RATE).is_none());
    assert!(listing_selection(&big, SATS, RATE).is_none());
    assert!(listing_selection(&big, 3 * SATS / 2, RATE).is_none());
    // A coin of about its size is fine; so is one up to twice it.
    let shaped = [coin(3, SATS / 2 + 10_000), coin(4, SATS + 10_000), coin(5, 3 * SATS / 2 + 10_000), coin(6, 309_000_000)];
    assert_eq!(listing_selection(&shaped, SATS / 2, RATE).unwrap()[0].value, SATS / 2 + 10_000);
    assert_eq!(listing_selection(&shaped, SATS, RATE).unwrap()[0].value, SATS + 10_000);
    assert_eq!(listing_selection(&shaped, 3 * SATS / 2, RATE).unwrap()[0].value, 3 * SATS / 2 + 10_000);
    assert!(listing_selection(&[coin(7, 2 * SATS)], SATS, RATE).is_some(), "twice its size is allowed");
}

#[test]
fn a_split_makes_coins_for_as_many_sizes_as_the_free_coins_hold() {
    let ladder = [SATS / 2, SATS, 3 * SATS / 2];
    assert_eq!(shapeable(&ladder, 510_000_000, 20_000), &ladder[..]);
    assert_eq!(shapeable(&ladder, 2 * SATS, 20_000), &ladder[..2], "2 XBT: the 0.5 and the 1");
    assert_eq!(shapeable(&ladder, SATS / 2 + 20_000, 20_000), &ladder[..1]);
    assert!(shapeable(&ladder, SATS / 2, 20_000).is_empty());
    assert!(shapeable(&[], SATS, 20_000).is_empty());
}
