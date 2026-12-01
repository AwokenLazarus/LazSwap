//! Signatures as the chains require them: strict DER, this chain's hash type byte on the end,
//! and nothing else accepted. `InvalidSignature` means the bytes were refused before any
//! arithmetic; `WrongSignature` means they were well formed and did not verify.

use bitcoin::hashes::{sha256, Hash};
use lazswap_taker::sign::{self, Chain, Error};

const KEY: [u8; 32] = [7; 32];

fn msg(n: u32) -> [u8; 32] {
    sha256::Hash::hash(&n.to_le_bytes()).to_byte_array()
}

/// A signature from an encoding of r and an encoding of s (each with its 02 tag and length).
fn sig(r: &[u8], s: &[u8], chain: Chain) -> Vec<u8> {
    let mut out = vec![0x30, (r.len() + s.len()) as u8];
    out.extend_from_slice(r);
    out.extend_from_slice(s);
    out.push(chain.hash_type());
    out
}

fn int(bytes: &[u8]) -> Vec<u8> {
    let mut out = vec![0x02, bytes.len() as u8];
    out.extend_from_slice(bytes);
    out
}

fn verdict(bytes: &[u8]) -> Error {
    Chain::Btc.verify(&sign::pubkey(&KEY).unwrap(), &msg(0), bytes).unwrap_err()
}

#[test]
fn a_signature_is_for_one_chain() {
    let pubkey = sign::pubkey(&KEY).unwrap();
    for (chain, other) in [(Chain::Btc, Chain::Xbt), (Chain::Xbt, Chain::Btc)] {
        let s = chain.sign(&KEY, &msg(1)).unwrap();
        assert_eq!(*s.last().unwrap(), chain.hash_type());
        assert_eq!(chain.verify(&pubkey, &msg(1), &s), Ok(()));
        assert_eq!(chain.verify(&pubkey, &msg(2), &s), Err(Error::WrongSignature));
        assert_eq!(chain.verify(&sign::pubkey(&[8; 32]).unwrap(), &msg(1), &s), Err(Error::WrongSignature));
        // The same signature offered to the other chain, or with the byte missing or changed.
        assert_eq!(other.verify(&pubkey, &msg(1), &s), Err(Error::InvalidSignature));
        assert_eq!(chain.verify(&pubkey, &msg(1), &s[..s.len() - 1]), Err(Error::InvalidSignature));
        let mut any = s.clone();
        *any.last_mut().unwrap() = 0x81;
        assert_eq!(chain.verify(&pubkey, &msg(1), &any), Err(Error::InvalidSignature));
        assert_eq!(chain.verify(&pubkey, &msg(1), &[]), Err(Error::InvalidSignature));
    }
    assert_eq!((Chain::Btc.hash_type(), Chain::Xbt.hash_type()), (0x01, 0x21));
}

#[test]
fn what_this_code_signs_is_minimal_and_low_s() {
    let pubkey = sign::pubkey(&KEY).unwrap();
    let mut short = 0;
    for n in 0..3000 {
        let s = Chain::Xbt.sign(&KEY, &msg(n)).unwrap();
        assert_eq!(Chain::Xbt.verify(&pubkey, &msg(n), &s), Ok(()), "{n}");
        let (r_len, s_len) = (usize::from(s[3]), usize::from(s[5 + usize::from(s[3])]));
        assert_eq!(s.len(), 6 + r_len + s_len + 1);
        assert!(s_len <= 32, "s is in the lower half, so it never needs a pad byte");
        // A value with leading zero bytes is written without them.
        if r_len < 32 || s_len < 32 {
            short += 1;
        }
        for at in [4, 6 + r_len] {
            assert!(s[at] != 0 || s[at + 1] >= 0x80, "no padding that is not needed ({n})");
        }
    }
    assert!(short > 5, "some of 3000 signatures have a short value: {short}");
}

#[test]
fn only_strict_der_is_read() {
    let one = int(&[1]);
    // Well formed, and the smallest there is: read, then found not to verify.
    assert_eq!(verdict(&sig(&one, &one, Chain::Btc)), Error::WrongSignature);
    // The largest: two 33-byte values, each a pad byte and 32 bytes with the top bit set.
    let mut big = vec![0u8, 0x80];
    big.extend_from_slice(&[0; 30]);
    big.push(1);
    assert_eq!(sig(&int(&big), &int(&big), Chain::Btc).len(), 73);
    assert_eq!(verdict(&sig(&int(&big), &int(&big), Chain::Btc)), Error::WrongSignature);
    assert_eq!(verdict(&sig(&int(&[0, 0x80]), &one, Chain::Btc)), Error::WrongSignature, "a pad byte that is needed");
    assert_eq!(verdict(&sig(&int(&[0x7f]), &int(&[0x7f; 32]), Chain::Btc)), Error::WrongSignature);

    let refused = |r: &[u8], s: &[u8], why: &str| {
        assert_eq!(verdict(&sig(r, s, Chain::Btc)), Error::InvalidSignature, "{why}");
        assert_eq!(verdict(&sig(s, r, Chain::Btc)), Error::InvalidSignature, "{why}, as s");
    };
    refused(&int(&[0]), &one, "zero");
    refused(&int(&[]), &one, "no bytes");
    refused(&int(&[0x80]), &one, "negative");
    refused(&int(&[0xff; 32]), &one, "negative, 32 bytes");
    refused(&int(&[0, 1]), &one, "a pad byte that is not needed");
    refused(&int(&[0, 0x7f, 1]), &one, "a pad byte that is not needed");
    refused(&int(&[0, 0]), &one, "padded zero");
    refused(&int(&[1; 33]), &one, "33 bytes with no pad");
    refused(&int(&[0; 34]), &one, "34 bytes");
    let mut over = vec![0u8];
    over.extend_from_slice(&[0xff; 32]);
    refused(&int(&over), &one, "not below the group order");
    refused(&[0x03, 1, 1], &one, "another tag");
    refused(&[0x02, 5, 1], &one, "a length past the end");
    refused(&[0x02], &one, "cut short");

    // A value that claims every remaining byte leaves nothing, or one byte, for the second:
    // refused, and without stopping the program (a stopped module is a dead page).
    for bytes in [vec![0x30, 0x06, 0x02, 0x04, 1, 1, 1, 1], vec![0x30, 0x07, 0x02, 0x04, 1, 1, 1, 1, 0x02], vec![0x30, 0x08, 0x02, 0x06, 1, 1, 1, 1, 1, 1]] {
        let mut s = bytes.clone();
        s.push(0x01);
        assert_eq!(verdict(&s), Error::InvalidSignature, "{bytes:?}");
    }
    // A value of no bytes at all, in a signature long enough to get past the first checks.
    refused(&int(&[]), &int(&[1; 6]), "no bytes, long signature");
    refused(&int(&[1; 6]), &int(&[]), "no bytes, long signature");

    let good = sig(&one, &one, Chain::Btc);
    let changed = |f: &dyn Fn(&mut Vec<u8>)| {
        let mut s = good.clone();
        f(&mut s);
        verdict(&s)
    };
    assert_eq!(changed(&|s| s[0] = 0x31), Error::InvalidSignature);
    assert_eq!(changed(&|s| s[1] += 1), Error::InvalidSignature);
    assert_eq!(changed(&|s| s[1] -= 1), Error::InvalidSignature);
    assert_eq!(changed(&|s| s.insert(8, 0)), Error::InvalidSignature, "a byte after the two values");
    assert_eq!(changed(&|s| { s.insert(8, 0); s[1] += 1 }), Error::InvalidSignature, "the same, counted in the length");
    assert_eq!(changed(&|s| { s.truncate(5); s[1] = 3; s.push(1) }), Error::InvalidSignature, "one value only");
    // Over 72 bytes of DER is refused whatever it holds.
    let mut long = vec![0x30, 71];
    long.extend_from_slice(&int(&big));
    long.extend_from_slice(&int(&big));
    long.extend_from_slice(&[0x02, 0x01]);
    long.push(0x01);
    assert_eq!(verdict(&long), Error::InvalidSignature);
}

#[test]
fn keys_points_and_inputs_are_checked_where_they_come_in() {
    use bitcoin::{Amount, OutPoint, ScriptBuf, Transaction, TxIn, TxOut};
    // A compressed point: prefix 2 or 3, and on the curve.
    assert_eq!(sign::check_pubkey(&sign::pubkey(&KEY).unwrap()), Ok(()));
    for bad in [[0u8; 33], [4u8; 33], [0xffu8; 33]] {
        assert_eq!(sign::check_pubkey(&bad), Err(Error::InvalidKey));
    }
    let mut off_curve = sign::pubkey(&KEY).unwrap();
    off_curve[0] = 5;
    assert_eq!(sign::check_pubkey(&off_curve), Err(Error::InvalidKey));
    // The message for an input needs the spent output of every input, and an input that exists.
    let pubkey = sign::pubkey(&KEY).unwrap();
    let out = TxOut { value: Amount::from_sat(1000), script_pubkey: sign::p2wpkh_script(&pubkey) };
    let tx = Transaction { version: bitcoin::transaction::Version::TWO, lock_time: bitcoin::absolute::LockTime::ZERO,
        input: vec![TxIn { previous_output: OutPoint::null(), ..Default::default() }, TxIn::default()], output: vec![TxOut { value: Amount::from_sat(1), script_pubkey: ScriptBuf::new() }] };
    for chain in [Chain::Btc, Chain::Xbt] {
        assert!(chain.sighash_p2wpkh_input(&tx, 0, &pubkey, &[out.clone(), out.clone()]).is_ok());
        assert!(chain.sighash_p2wpkh_input(&tx, 1, &pubkey, &[out.clone(), out.clone()]).is_ok());
        assert_eq!(chain.sighash_p2wpkh_input(&tx, 0, &pubkey, &[out.clone()]), Err(Error::Sighash), "one spent output for two inputs");
        assert_eq!(chain.sighash_p2wpkh_input(&tx, 2, &pubkey, &[out.clone(), out.clone()]), Err(Error::Sighash), "no such input");
        assert_eq!(chain.sighash_p2wpkh_input(&tx, 0, &pubkey, &[out.clone(), out.clone(), out.clone()]), Err(Error::Sighash));
    }
    // Errors of the XBT message have words.
    use lazswap_taker::sighash::Error as SighashError;
    for e in [SighashError::NotUnified, SighashError::SpentOutputsMismatch, SighashError::InputOutOfRange, SighashError::SingleWithoutOutput] {
        assert!(e.to_string().len() > 10, "{e:?}");
    }
}

/// Two of the three mutations no test catches, shown equivalent by trying every case in which
/// they could differ, so that "cannot be caught" is checked and not only argued.
#[test]
fn two_surviving_mutations_are_equivalent_by_exhaustion() {
    use lazswap_taker::sighash::{SIGHASH_ALL, SIGHASH_UNIFIED, SWAP_HASH_TYPE};
    // `SIGHASH_ALL | SIGHASH_UNIFIED` against `^`: the same byte.
    assert_eq!(SIGHASH_ALL | SIGHASH_UNIFIED, SIGHASH_ALL ^ SIGHASH_UNIFIED);
    assert_eq!(SWAP_HASH_TYPE, 0x21);
    // In reading one value of a signature, "fewer than 2 bytes left" against "2 or fewer"
    // differ only when exactly two bytes are left for that value. Every such signature (all
    // 65,536 pairs of final bytes, after a first value that is well formed) is refused by the
    // code as it stands; the mutated code refuses them by construction. So they agree everywhere.
    let pubkey = sign::pubkey(&KEY).unwrap();
    for a in 0..=255u8 {
        for b in 0..=255u8 {
            // 30 <len> 02 04 01 01 01 01 <a> <b>: the second value has exactly two bytes.
            let der = [0x30, 0x08, 0x02, 0x04, 1, 1, 1, 1, a, b, 0x01];
            assert_eq!(Chain::Btc.verify(&pubkey, &msg(0), &der), Err(Error::InvalidSignature), "{a:02x} {b:02x}");
        }
    }
}
