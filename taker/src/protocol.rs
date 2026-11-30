//! A swap as two parties run it: what each sends, and what each checks before it acts.
//!
//! The leader sells coin A, which is locked in a script; the follower pays with coin B, locked
//! to a key the two share. Nothing here touches a network or a chain: each step takes the other
//! party's message, or a transaction the caller saw on chain, and returns a message to send or
//! a transaction to publish. The caller must see for itself that a transaction is confirmed
//! before passing it in.
//!
//! ```text
//!   follower                              leader
//!   SwapInit     ───────────────────────►  on_init, then funds coin A's lock, unpublished
//!   on_accept    ◄───────────────────────  SwapAccept
//!   SwapSigs     ───────────────────────►  on_sigs, publishes coin A's lock
//!   sees it confirmed, locks coin B
//!   on_release   ◄───────────────────────  release, having seen coin B's lock confirmed
//!   publishes coin A's payout  ─ chain ─►  on_spend: takes coin B
//! ```
//!
//! If it stops anywhere, coin A's refund becomes valid `lock1` after its lock. When the leader
//! spends the refund the follower learns the key to coin B ([`Follower::on_refund_spend`]); if
//! the leader does not, the follower takes coin A after `csv` ([`Follower::swipe_tx`]).

use bitcoin::consensus::{deserialize, serialize};
use bitcoin::{ScriptBuf, Transaction, Witness};
use serde::{Deserialize, Serialize};

use crate::adaptor::{self, CIPHERTEXT_LEN};
use crate::messages::{self, SwapAccept, SwapInit, SwapRelease, SwapSigs};
use crate::sign::{self, Chain};
use crate::swap_tx::{self, ServiceFee};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terms {
    pub chain_a: Chain,
    pub chain_b: Chain,
    pub amount_a: u64,
    pub amount_b: u64,
    /// Sats per 1000 virtual bytes for the swap's own transactions on each chain.
    pub fee_rate_a: u64,
    pub fee_rate_b: u64,
    /// Relative lock on coin A's refund, as a sequence number.
    pub lock1: u32,
    /// Relative lock after which the follower may take a refund the leader left.
    pub csv: u32,
    pub service_fee: Option<FeeTerms>,
}

/// The service's cut of coin A: `ppm` millionths, at least `min_sats`, paid to `script`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeeTerms {
    pub ppm: u64,
    pub min_sats: u64,
    pub script: ScriptBuf,
}

impl Terms {
    fn service_fee(&self) -> Result<Option<ServiceFee>, Error> {
        self.service_fee.as_ref().map(|f| ServiceFee::of(self.amount_a, f.ppm, f.min_sats, f.script.clone())).transpose().map_err(Error::Tx)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The message does not parse.
    Message(messages::Error),
    /// A field of the message is the wrong size or kind.
    Field(&'static str),
    /// What the other party sent does not check out. Stop, and wait for the refund.
    Refused(&'static str),
    /// A step was called before the one it depends on.
    TooEarly,
    Sign(sign::Error),
    Tx(swap_tx::Error),
}

impl From<messages::Error> for Error {
    fn from(e: messages::Error) -> Self {
        Error::Message(e)
    }
}
impl From<sign::Error> for Error {
    fn from(e: sign::Error) -> Self {
        Error::Sign(e)
    }
}
impl From<adaptor::Error> for Error {
    fn from(e: adaptor::Error) -> Self {
        Error::Sign(sign::Error::Adaptor(e))
    }
}
impl From<swap_tx::Error> for Error {
    fn from(e: swap_tx::Error) -> Self {
        Error::Tx(e)
    }
}

fn fixed<const N: usize>(bytes: &[u8], what: &'static str) -> Result<[u8; N], Error> {
    bytes.try_into().map_err(|_| Error::Field(what))
}

/// A key share with proof that its maker knows the secret.
fn share(pubkey: &[u8], proof: &[u8], what: &'static str) -> Result<[u8; 33], Error> {
    let pubkey: [u8; 33] = fixed(pubkey, what)?;
    sign::check_key_proof(&pubkey, proof).map_err(|_| Error::Refused(what))?;
    Ok(pubkey)
}

fn pay_to(script: &[u8], what: &'static str) -> Result<ScriptBuf, Error> {
    let script = ScriptBuf::from(script.to_vec());
    if !script.is_witness_program() {
        return Err(Error::Field(what));
    }
    Ok(script)
}

fn without_witness(tx: &Transaction) -> Transaction {
    let mut tx = tx.clone();
    tx.input.iter_mut().for_each(|i| i.witness = Witness::new());
    tx
}

/// Coin A's lock and the transactions that hang off it, the same for both parties.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct CoinA {
    #[serde(with = "crate::hexser")]
    kal: [u8; 33],
    lock_script: ScriptBuf,
    lock_tx: Transaction,
    refund_tx: Transaction,
    refund_script: ScriptBuf,
    refund_spend_tx: Transaction,
    #[serde(with = "crate::hexser")]
    refund_hash: [u8; 32],
    #[serde(with = "crate::hexser")]
    refund_spend_hash: [u8; 32],
}

impl CoinA {
    fn build(terms: &Terms, kal: [u8; 33], kaf: [u8; 33], lock_tx: Transaction, refund_to: &[u8; 20]) -> Result<Self, Error> {
        let lock_script = swap_tx::lock_script(&kal, &kaf);
        let spk = lock_script.to_p2wsh();
        let locked: Vec<u64> = lock_tx.output.iter().filter(|o| o.script_pubkey == spk).map(|o| o.value.to_sat()).collect();
        if locked != [terms.amount_a] {
            return Err(Error::Refused("coin A's lock does not hold the agreed amount, once"));
        }
        let (refund_tx, refund_script) = swap_tx::lock_refund_tx(&lock_tx, &lock_script, &kal, &kaf, terms.lock1, terms.csv, terms.fee_rate_a)?;
        let refund_spend_tx = swap_tx::lock_refund_spend_tx(&refund_tx, &refund_script, refund_to, terms.fee_rate_a)?;
        let refund_hash = terms.chain_a.sighash_p2wsh(&refund_tx, &lock_script, terms.amount_a)?;
        let refund_spend_hash = terms.chain_a.sighash_p2wsh(&refund_spend_tx, &refund_script, refund_tx.output[0].value.to_sat())?;
        Ok(CoinA { kal, lock_script, lock_tx, refund_tx, refund_script, refund_spend_tx, refund_hash, refund_spend_hash })
    }

    /// The payout to the follower, and what a signature on it signs.
    fn spend(&self, terms: &Terms, dest: &ScriptBuf) -> Result<(Transaction, [u8; 32]), Error> {
        let fee = terms.service_fee()?;
        let tx = swap_tx::lock_spend_tx(&self.lock_tx, &self.lock_script, dest.clone(), terms.fee_rate_a, fee.as_ref(), Some(&self.refund_tx))?;
        let hash = terms.chain_a.sighash_p2wsh(&tx, &self.lock_script, terms.amount_a)?;
        Ok((tx, hash))
    }

    fn signed_refund(&self, sig_l: &[u8], sig_f: &[u8]) -> Transaction {
        let mut tx = self.refund_tx.clone();
        tx.input[0].witness = sign::lock_witness(sig_l, sig_f, &self.lock_script);
        tx
    }
}

/// The one input of `seen` must spend the one output of `prev` locked by `script`; returns its
/// witness.
fn spending_witness<'a>(seen: &'a Transaction, prev: &Transaction, script: &ScriptBuf) -> Result<&'a Witness, Error> {
    let spk = script.to_p2wsh();
    let vout = prev.output.iter().position(|o| o.script_pubkey == spk).ok_or(Error::Refused("no such output"))?;
    match seen.input.as_slice() {
        [only] if only.previous_output.txid == prev.compute_txid() && only.previous_output.vout == vout as u32 => Ok(&only.witness),
        _ => Err(Error::Refused("not a spend of that output")),
    }
}

/// Spends coin B's lock with the whole shared key.
fn take_b(terms: &Terms, b_lock_tx: &Transaction, mine: &[u8; 32], theirs: &[u8; 32], dest: &ScriptBuf) -> Result<Transaction, Error> {
    let key = sign::sum_keys(mine, theirs)?;
    let pubkey = sign::pubkey(&key)?;
    let spk = sign::p2wpkh_script(&pubkey);
    let mut tx = swap_tx::b_lock_spend_tx(b_lock_tx, &spk, dest.clone(), terms.fee_rate_b)?;
    let value = b_lock_tx.output[tx.input[0].previous_output.vout as usize].value.to_sat();
    let hash = terms.chain_b.sighash_p2wpkh(&tx, &pubkey, value)?;
    tx.input[0].witness = sign::p2wpkh_witness(&terms.chain_b.sign(&key, &hash)?, &pubkey);
    Ok(tx)
}

fn check_b_lock(terms: &Terms, b_lock_tx: &Transaction, kbsl: &[u8; 33], kbsf: &[u8; 33]) -> Result<(), Error> {
    let spk = sign::p2wpkh_script(&sign::sum_pubkeys(kbsl, kbsf)?);
    match b_lock_tx.output.iter().find(|o| o.script_pubkey == spk) {
        Some(o) if o.value.to_sat() >= terms.amount_b => Ok(()),
        _ => Err(Error::Refused("coin B's lock does not hold the agreed amount")),
    }
}

/// An encrypted signature.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Esig(#[serde(with = "crate::hexser")] [u8; CIPHERTEXT_LEN]);

/// The follower's signatures on the refund path, as the leader holds them.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct RefundSigs {
    #[serde(with = "crate::hexser")]
    sig: Vec<u8>,
    spend_esig: Esig,
}

/// What the follower holds of the leader's.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct LeaderPart {
    #[serde(with = "crate::hexser")]
    kbs: [u8; 33],
    #[serde(with = "crate::hexser")]
    refund_sig: Vec<u8>,
    /// The encrypted refund spend signature the follower gave.
    refund_spend_esig: Esig,
}

/// The seller of coin A.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Leader {
    terms: Terms,
    #[serde(with = "crate::hexser")]
    ka: [u8; 32],
    #[serde(with = "crate::hexser")]
    kbs: [u8; 32],
    /// Where the leader is paid coin B.
    dest_b: ScriptBuf,
    /// Where coin A returns if the swap is called off.
    #[serde(with = "crate::hexser")]
    refund_to: [u8; 20],
    peer: Option<Peer>,
    a: Option<CoinA>,
    /// The lock as the wallet signed it, for publishing.
    signed_lock_tx: Option<Transaction>,
    /// The follower's signatures on the refund path.
    refund: Option<RefundSigs>,
    spend_esig: Option<Esig>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Peer {
    #[serde(with = "crate::hexser")]
    ka: [u8; 33],
    #[serde(with = "crate::hexser")]
    kbs: [u8; 33],
    dest_a: ScriptBuf,
}

impl Leader {
    pub fn new(terms: Terms, ka: [u8; 32], kbs: [u8; 32], dest_b: ScriptBuf, refund_to: [u8; 20]) -> Self {
        Leader { terms, ka, kbs, dest_b, refund_to, peer: None, a: None, signed_lock_tx: None, refund: None, spend_esig: None }
    }

    /// Takes the follower's opening message. Returns the script coin A's lock must pay
    /// `amount_a` to: the caller builds and signs that transaction and passes it to [`accept`].
    ///
    /// [`accept`]: Leader::accept
    pub fn on_init(&mut self, msg: &[u8]) -> Result<ScriptBuf, Error> {
        let m = SwapInit::from_bytes(msg)?;
        let ka: [u8; 33] = fixed(&m.kaf, "kaf")?;
        sign::check_pubkey(&ka).map_err(|_| Error::Field("kaf"))?;
        let peer = Peer { ka, kbs: share(&m.kbsf, &m.kbsf_proof, "kbsf")?, dest_a: pay_to(&m.dest_a, "dest_a")? };
        let spk = swap_tx::lock_script(&sign::pubkey(&self.ka)?, &peer.ka).to_p2wsh();
        self.peer = Some(peer);
        Ok(spk)
    }

    /// Takes coin A's lock, signed and not published. Returns the message for the follower.
    pub fn accept(&mut self, lock_tx: Transaction) -> Result<Vec<u8>, Error> {
        let peer = self.peer.as_ref().ok_or(Error::TooEarly)?;
        let a = CoinA::build(&self.terms, sign::pubkey(&self.ka)?, peer.ka, without_witness(&lock_tx), &self.refund_to)?;
        let msg = SwapAccept {
            kal: a.kal.to_vec(),
            kbsl: sign::pubkey(&self.kbs)?.to_vec(),
            kbsl_proof: sign::prove_key(&self.kbs)?,
            lock_tx: serialize(&a.lock_tx),
            refund_to: self.refund_to.to_vec(),
            refund_sig: self.terms.chain_a.sign(&self.ka, &a.refund_hash)?,
        };
        self.a = Some(a);
        self.signed_lock_tx = Some(lock_tx);
        Ok(msg.to_bytes())
    }

    /// Takes the follower's refund signatures. Returns coin A's lock, now safe to publish: the
    /// leader can get it back without the follower.
    pub fn on_sigs(&mut self, msg: &[u8]) -> Result<Transaction, Error> {
        let (a, peer) = (self.a.as_ref().ok_or(Error::TooEarly)?, self.peer.as_ref().ok_or(Error::TooEarly)?);
        let m = SwapSigs::from_bytes(msg)?;
        self.terms.chain_a.verify(&peer.ka, &a.refund_hash, &m.refund_sig).map_err(|_| Error::Refused("refund signature"))?;
        let esig: [u8; CIPHERTEXT_LEN] = fixed(&m.refund_spend_esig, "refund_spend_esig")?;
        adaptor::enc_verify(&peer.ka, &sign::pubkey(&self.kbs)?, &a.refund_spend_hash, &esig).map_err(|_| Error::Refused("refund spend signature"))?;
        self.refund = Some(RefundSigs { sig: m.refund_sig, spend_esig: Esig(esig) });
        Ok(self.signed_lock_tx.clone().ok_or(Error::TooEarly)?)
    }

    /// Takes coin B's lock, which the caller has seen confirmed. Returns the message that lets
    /// the follower take coin A.
    pub fn release(&mut self, b_lock_tx: &Transaction) -> Result<Vec<u8>, Error> {
        let (a, peer) = (self.a.as_ref().ok_or(Error::TooEarly)?, self.peer.as_ref().ok_or(Error::TooEarly)?);
        self.refund.as_ref().ok_or(Error::TooEarly)?;
        check_b_lock(&self.terms, b_lock_tx, &sign::pubkey(&self.kbs)?, &peer.kbs)?;
        let (_, hash) = a.spend(&self.terms, &peer.dest_a)?;
        let esig = adaptor::enc_sign(&self.ka, &peer.kbs, &hash)?;
        self.spend_esig = Some(Esig(esig));
        Ok(SwapRelease { spend_esig: esig.to_vec() }.to_bytes())
    }

    /// Takes coin A's payout as seen on chain. Returns the transaction that pays coin B to the
    /// leader.
    pub fn on_spend(&self, seen: &Transaction, b_lock_tx: &Transaction) -> Result<Transaction, Error> {
        let (a, peer) = (self.a.as_ref().ok_or(Error::TooEarly)?, self.peer.as_ref().ok_or(Error::TooEarly)?);
        let esig = &self.spend_esig.as_ref().ok_or(Error::TooEarly)?.0;
        let witness = spending_witness(seen, &a.lock_tx, &a.lock_script)?;
        let sig = witness.nth(1).ok_or(Error::Refused("no signature"))?;
        let share = self.terms.chain_a.recover(&peer.kbs, esig, sig)?;
        take_b(&self.terms, b_lock_tx, &self.kbs, &share, &self.dest_b)
    }

    /// Coin A's refund, valid `lock1` after its lock confirms.
    pub fn refund_tx(&self) -> Result<Transaction, Error> {
        let (a, refund) = (self.a.as_ref().ok_or(Error::TooEarly)?, self.refund.as_ref().ok_or(Error::TooEarly)?);
        Ok(a.signed_refund(&self.terms.chain_a.sign(&self.ka, &a.refund_hash)?, &refund.sig))
    }

    /// Returns the refunded coin to the leader, valid one block after the refund. Publishing it
    /// gives the follower the key to coin B, so the leader gives up any claim to that.
    pub fn refund_spend_tx(&self) -> Result<Transaction, Error> {
        let (a, refund) = (self.a.as_ref().ok_or(Error::TooEarly)?, self.refund.as_ref().ok_or(Error::TooEarly)?);
        let sig_f = self.terms.chain_a.decrypt(&self.kbs, &refund.spend_esig.0)?;
        let sig_l = self.terms.chain_a.sign(&self.ka, &a.refund_spend_hash)?;
        let mut tx = a.refund_spend_tx.clone();
        tx.input[0].witness = sign::refund_spend_witness(&sig_l, &sig_f, &a.refund_script);
        Ok(tx)
    }
}

/// The buyer of coin A.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Follower {
    terms: Terms,
    #[serde(with = "crate::hexser")]
    ka: [u8; 32],
    #[serde(with = "crate::hexser")]
    kbs: [u8; 32],
    /// Where the follower is paid coin A.
    dest_a: ScriptBuf,
    /// Where coin B returns if the swap is called off.
    refund_b: ScriptBuf,
    a: Option<CoinA>,
    /// The leader's coin B share, its refund signature and the encrypted refund spend signature
    /// the follower gave.
    leader: Option<LeaderPart>,
}

impl Follower {
    /// Returns the follower and its opening message.
    pub fn new(terms: Terms, ka: [u8; 32], kbs: [u8; 32], dest_a: ScriptBuf, refund_b: ScriptBuf) -> Result<(Self, Vec<u8>), Error> {
        let msg = SwapInit { kaf: sign::pubkey(&ka)?.to_vec(), kbsf: sign::pubkey(&kbs)?.to_vec(), kbsf_proof: sign::prove_key(&kbs)?, dest_a: dest_a.to_bytes() };
        Ok((Follower { terms, ka, kbs, dest_a, refund_b, a: None, leader: None }, msg.to_bytes()))
    }

    /// Takes the leader's keys and coin A's lock. Returns the follower's signatures on the
    /// refund path.
    pub fn on_accept(&mut self, msg: &[u8]) -> Result<Vec<u8>, Error> {
        let m = SwapAccept::from_bytes(msg)?;
        let kal: [u8; 33] = fixed(&m.kal, "kal")?;
        sign::check_pubkey(&kal).map_err(|_| Error::Field("kal"))?;
        let kbsl = share(&m.kbsl, &m.kbsl_proof, "kbsl")?;
        let lock_tx: Transaction = deserialize(&m.lock_tx).map_err(|_| Error::Field("lock_tx"))?;
        let a = CoinA::build(&self.terms, kal, sign::pubkey(&self.ka)?, without_witness(&lock_tx), &fixed(&m.refund_to, "refund_to")?)?;
        self.terms.chain_a.verify(&kal, &a.refund_hash, &m.refund_sig).map_err(|_| Error::Refused("refund signature"))?;
        let esig = adaptor::enc_sign(&self.ka, &kbsl, &a.refund_spend_hash)?;
        let reply = SwapSigs { refund_sig: self.terms.chain_a.sign(&self.ka, &a.refund_hash)?, refund_spend_esig: esig.to_vec() };
        self.a = Some(a);
        self.leader = Some(LeaderPart { kbs: kbsl, refund_sig: m.refund_sig, refund_spend_esig: Esig(esig) });
        Ok(reply.to_bytes())
    }

    /// Coin A's lock, without signatures: the caller watches for it to confirm, comparing the
    /// transaction id, before locking coin B.
    pub fn a_lock_tx(&self) -> Result<&Transaction, Error> {
        Ok(&self.a.as_ref().ok_or(Error::TooEarly)?.lock_tx)
    }

    /// The script coin B's lock must pay `amount_b` to.
    pub fn b_lock_script(&self) -> Result<ScriptBuf, Error> {
        let leader = self.leader.as_ref().ok_or(Error::TooEarly)?;
        Ok(sign::p2wpkh_script(&sign::sum_pubkeys(&leader.kbs, &sign::pubkey(&self.kbs)?)?))
    }

    /// Takes the leader's release. Returns coin A's payout, signed, to publish.
    pub fn on_release(&self, msg: &[u8]) -> Result<Transaction, Error> {
        let a = self.a.as_ref().ok_or(Error::TooEarly)?;
        let m = SwapRelease::from_bytes(msg)?;
        let esig: [u8; CIPHERTEXT_LEN] = fixed(&m.spend_esig, "spend_esig")?;
        let (mut tx, hash) = a.spend(&self.terms, &self.dest_a)?;
        let kbsf = sign::pubkey(&self.kbs)?;
        adaptor::enc_verify(&a.kal, &kbsf, &hash, &esig).map_err(|_| Error::Refused("payout signature"))?;
        let sig_l = self.terms.chain_a.decrypt(&self.kbs, &esig)?;
        let sig_f = self.terms.chain_a.sign(&self.ka, &hash)?;
        tx.input[0].witness = sign::lock_witness(&sig_l, &sig_f, &a.lock_script);
        Ok(tx)
    }

    /// Coin A's refund, which either party may publish `lock1` after the lock confirms. The
    /// follower does so when the leader has gone quiet with coin B locked.
    pub fn refund_tx(&self) -> Result<Transaction, Error> {
        let (a, leader) = (self.a.as_ref().ok_or(Error::TooEarly)?, self.leader.as_ref().ok_or(Error::TooEarly)?);
        Ok(a.signed_refund(&leader.refund_sig, &self.terms.chain_a.sign(&self.ka, &a.refund_hash)?))
    }

    /// Takes the leader's spend of the refund as seen on chain. Returns the transaction that
    /// brings coin B back to the follower.
    pub fn on_refund_spend(&self, seen: &Transaction, b_lock_tx: &Transaction) -> Result<Transaction, Error> {
        let (a, leader) = (self.a.as_ref().ok_or(Error::TooEarly)?, self.leader.as_ref().ok_or(Error::TooEarly)?);
        let witness = spending_witness(seen, &a.refund_tx, &a.refund_script)?;
        let sig = witness.nth(2).ok_or(Error::Refused("no signature"))?;
        let share = self.terms.chain_a.recover(&leader.kbs, &leader.refund_spend_esig.0, sig)?;
        take_b(&self.terms, b_lock_tx, &self.kbs, &share, &self.refund_b)
    }

    /// Takes coin A for the follower, valid `csv` after a refund the leader did not spend.
    pub fn swipe_tx(&self) -> Result<Transaction, Error> {
        let a = self.a.as_ref().ok_or(Error::TooEarly)?;
        let dest: [u8; 20] = match self.dest_a.as_bytes() {
            [0, 20, pkh @ ..] => fixed(pkh, "dest_a")?,
            _ => return Err(Error::Field("the swipe pays a P2WPKH destination")),
        };
        let mut tx = swap_tx::lock_refund_swipe_tx(&a.refund_tx, &a.refund_script, self.terms.csv, &dest, self.terms.fee_rate_a)?;
        let hash = self.terms.chain_a.sighash_p2wsh(&tx, &a.refund_script, a.refund_tx.output[0].value.to_sat())?;
        tx.input[0].witness = sign::refund_swipe_witness(&self.terms.chain_a.sign(&self.ka, &hash)?, &a.refund_script);
        Ok(tx)
    }
}
