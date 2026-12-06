//! The website's swap as its parties run it: a taker, a seller who visits once, and a finisher
//! that needs no secrets. The transactions are those of [`crate::swap2`].
//!
//! Times are Unix seconds. A lock's refund time is compared by its chain against the median
//! time of recent blocks, which runs about an hour behind the clock, so a refund is never
//! early. The callers read the chains: a lock passed in here must already be confirmed.

use bitcoin::{ScriptBuf, Transaction};
use serde::{Deserialize, Serialize};

use crate::curve;
use crate::ecdsa_adaptor::{self, ADAPTOR_SIG_LEN};
use crate::sign::{self, Chain};
use crate::swap2;
use crate::swap2::ServiceFee;
use crate::wallet::{self, Utxo};

/// The longest the taker's coin may stay locked if the seller never answers, and the period
/// used when the taker does not choose.
pub const TAKER_LOCK_SECS: u32 = TAKER_LOCK_MAX_SECS;
pub const TAKER_LOCK_MAX_SECS: u32 = 48 * 3600;
/// The shortest the taker may choose: the seller's own windows ([`SELLER_MIN_LEFT_SECS`]) plus
/// two hours for the seller to answer. A seller that is always online (the Lazarus bot) answers
/// in minutes; one that is not should be given longer.
pub const TAKER_LOCK_MIN_SECS: u32 = 22 * 3600;
/// The seller does not join a swap whose taker lock has less than this left. With
/// [`SELLER_LOCK_SECS`] it leaves at least 12 hours between the two refund times. A taker that
/// collects as late as it may, on a chain whose clock a miner has pushed two hours ahead, leaves
/// the seller 9 of them to get its payout confirmed (model/timing.qnt), at fees fixed in
/// advance with the payout's fee ladder. Over the 30 days to 2026-12-01 the XBT chain's longest
/// gap between blocks was 89 minutes and its slowest three confirmations took two hours.
pub const SELLER_MIN_LEFT_SECS: u32 = 20 * 3600;
/// How long the taker has to collect once the seller has locked.
pub const SELLER_LOCK_SECS: u32 = 8 * 3600;
/// The taker does not collect with less than this left: its claim shows the secret, and a
/// claim that loses the race against the seller's refund would give the secret away for
/// nothing. Miners may stamp blocks up to two hours ahead, so the margin is above that.
pub const CLAIM_MARGIN_SECS: u32 = 3 * 3600;
/// A taker's refund time further ahead than its lock period plus this is refused.
pub const CLOCK_SLACK_SECS: u32 = 2 * 3600;
/// Bounds on the mining fee rate of the swap's own transactions, in sats per 1000 vbytes.
pub const FEE_RATE_RANGE: std::ops::RangeInclusive<u64> = 1_000..=1_000_000;
/// The seller's payout is signed at the agreed fee rate and again at each of these multiples of
/// it, so that whoever finishes the swap can replace a payout that is not confirming with one
/// that pays more. A step is left out if its rate is over the range or its fee would be more
/// than a tenth of the coin. The higher fee comes out of the seller's payout.
pub const PAYOUT_BUMPS: [u64; 2] = [3, 10];
/// The taker's claim of lock B is signed by the seller at the agreed rate and at the same
/// multiples, under the same two limits, so that the taker can replace a claim that is not
/// confirming: its window is short, and its secret is out from the first one it sends. The
/// higher fee comes out of what the taker receives.
pub const CLAIM_BUMPS: [u64; 2] = PAYOUT_BUMPS;
/// The smallest amount either side may swap.
pub const MIN_AMOUNT: u64 = 20_000;

/// The service's cut of coin A: `ppm` millionths, at least `min_sats`, paid to `script`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FeeTerms {
    pub ppm: u64,
    pub min_sats: u64,
    pub script: ScriptBuf,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terms {
    /// The taker's coin and the seller's.
    pub chain_a: Chain,
    pub chain_b: Chain,
    pub amount_a: u64,
    pub amount_b: u64,
    pub fee_rate_a: u64,
    pub fee_rate_b: u64,
    /// Taken from the taker's coin as it is paid to the seller.
    pub service_fee: Option<FeeTerms>,
}

impl Terms {
    fn service_fee(&self) -> Result<Option<ServiceFee>, Error> {
        self.service_fee.as_ref().map(|f| ServiceFee::of(self.amount_a, f.ppm, f.min_sats, f.script.clone())).transpose().map_err(Error::Tx)
    }

    /// Terms a party will sign for. Both parties check, whoever wrote them.
    pub fn validate(&self) -> Result<(), Error> {
        if self.chain_a == self.chain_b {
            return Err(Error::Terms("the two coins are on the same chain"));
        }
        if self.amount_a < MIN_AMOUNT || self.amount_b < MIN_AMOUNT || self.amount_a > 21_000_000 * 100_000_000 || self.amount_b > 21_000_000 * 100_000_000 {
            return Err(Error::Terms("an amount is out of range"));
        }
        if !FEE_RATE_RANGE.contains(&self.fee_rate_a) || !FEE_RATE_RANGE.contains(&self.fee_rate_b) {
            return Err(Error::Terms("a mining fee rate is out of range"));
        }
        if let Some(fee) = self.service_fee()? {
            // At most a tenth of the coin, whatever the minimum says, and an output a node relays.
            if fee.value > self.amount_a / 10 || fee.value < 546 || !fee.script.is_witness_program() {
                return Err(Error::Terms("the service fee is out of range"));
            }
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// What the other party sent does not check out.
    Refused(&'static str),
    /// Too little time is left to act safely.
    TooLate(&'static str),
    /// The terms themselves are not ones to sign for.
    Terms(&'static str),
    /// This seller has already locked its coin for a taker.
    AlreadyLocked,
    Sign(sign::Error),
    Tx(swap2::Error),
    Wallet(wallet::Error),
}

impl From<sign::Error> for Error {
    fn from(e: sign::Error) -> Self {
        Error::Sign(e)
    }
}
impl From<curve::Error> for Error {
    fn from(e: curve::Error) -> Self {
        Error::Sign(sign::Error::Adaptor(e))
    }
}
impl From<swap2::Error> for Error {
    fn from(e: swap2::Error) -> Self {
        Error::Tx(e)
    }
}
impl From<wallet::Error> for Error {
    fn from(e: wallet::Error) -> Self {
        Error::Wallet(e)
    }
}

/// An encrypted signature.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Esig(#[serde(with = "crate::hexser")] pub [u8; ADAPTOR_SIG_LEN]);

/// What a seller publishes with a listing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listing {
    #[serde(with = "crate::hexser")]
    pub ks: [u8; 33],
    /// Where the seller is paid the taker's coin.
    pub recv_a: ScriptBuf,
}

/// Taker to seller, once the taker's lock is on chain.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Take {
    #[serde(with = "crate::hexser")]
    pub kt: [u8; 33],
    /// The point the encrypted signatures are locked to. Its secret is the taker's.
    #[serde(with = "crate::hexser")]
    pub y: [u8; 33],
    /// Where the taker is paid the seller's coin.
    pub recv_b: ScriptBuf,
    pub refund_a_time: u32,
    pub lock_a_tx: Transaction,
    /// The taker's signature on the payout of lock A to the seller.
    pub claim_a_esig: Esig,
    /// The same for the payout at each higher fee of the ladder ([`PAYOUT_BUMPS`]).
    #[serde(default)]
    pub claim_a_bumps: Vec<Esig>,
    /// Where lock A goes back to: lets a seller that declines this taker sign the coin straight
    /// back ([`Seller::decline`]) instead of leaving it locked until the refund time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refund_a: Option<ScriptBuf>,
}

/// Seller to taker, once the seller's lock is published.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Locked {
    pub refund_b_time: u32,
    pub lock_b_tx: Transaction,
    /// The seller's signature on the payout of lock B to the taker.
    pub claim_b_esig: Esig,
    /// The same for the claim at each higher fee of its ladder ([`CLAIM_BUMPS`]).
    #[serde(default)]
    pub claim_b_bumps: Vec<Esig>,
}

/// All it takes to pay the seller once the taker has collected. Holds no secret, and the one
/// transaction it can make pays the seller.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Finisher {
    pub chain_a: Chain,
    pub chain_b: Chain,
    #[serde(with = "crate::hexser")]
    pub y: [u8; 33],
    pub lock_a_script: ScriptBuf,
    pub lock_a_value: u64,
    #[serde(with = "crate::hexser")]
    pub kt: [u8; 33],
    #[serde(with = "crate::hexser")]
    pub ks: [u8; 33],
    pub claim_a_tx: Transaction,
    pub claim_a_esig: Esig,
    #[serde(with = "crate::hexser")]
    pub claim_a_sig_s: Vec<u8>,
    /// The same payout at each higher fee of the ladder, lowest first.
    #[serde(default)]
    pub bumps: Vec<Bump>,
    pub lock_b_tx: Transaction,
    pub lock_b_script: ScriptBuf,
    pub claim_b_esig: Esig,
    /// The seller's encrypted signatures on the higher-fee claims: the secret is taken from
    /// whichever version of the claim is seen.
    #[serde(default)]
    pub claim_b_bumps: Vec<Esig>,
}

/// The seller's payout at one higher fee: the transaction and both parties' signatures on it,
/// the taker's still encrypted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Bump {
    pub claim_a_tx: Transaction,
    pub claim_a_esig: Esig,
    #[serde(with = "crate::hexser")]
    pub claim_a_sig_s: Vec<u8>,
}

fn pay_to(script: &ScriptBuf, what: &'static str) -> Result<(), Error> {
    if script.is_witness_program() {
        Ok(())
    } else {
        Err(Error::Refused(what))
    }
}

/// Lock A, its payout to the seller and what a signature on that signs.
fn coin_a(terms: &Terms, kt: &[u8; 33], listing: &Listing, refund_a_time: u32, lock_a_tx: &Transaction) -> Result<(ScriptBuf, Transaction, [u8; 32]), Error> {
    let script = swap2::lock_script(kt, &listing.ks, kt, refund_a_time);
    let (_, value) = swap2::locked(lock_a_tx, &script).map_err(|_| Error::Refused("no lock A in that transaction"))?;
    if value != terms.amount_a {
        return Err(Error::Refused("lock A does not hold the agreed amount"));
    }
    let claim = swap2::claim_tx(lock_a_tx, &script, listing.recv_a.clone(), terms.fee_rate_a, terms.service_fee()?.as_ref())?;
    let hash = terms.chain_a.sighash_p2wsh(&claim, &script, value)?;
    Ok((script, claim, hash))
}

/// Lock A paid back to the taker through both keys, and what a signature on that signs. Takes
/// whatever amount the lock holds: a payment of the wrong size comes back too.
fn cancel_a(terms: &Terms, kt: &[u8; 33], ks: &[u8; 33], refund_a_time: u32, refund_a: &ScriptBuf, lock_a_tx: &Transaction) -> Result<(ScriptBuf, Transaction, [u8; 32]), Error> {
    let script = swap2::lock_script(kt, ks, kt, refund_a_time);
    let (_, value) = swap2::locked(lock_a_tx, &script).map_err(|_| Error::Refused("no lock A in that transaction"))?;
    let tx = swap2::claim_tx(lock_a_tx, &script, refund_a.clone(), terms.fee_rate_a, None)?;
    let hash = terms.chain_a.sighash_p2wsh(&tx, &script, value)?;
    Ok((script, tx, hash))
}

/// The payout of lock A at each higher fee of the ladder, with what a signature on it signs.
/// Both parties compute this from the terms and the lock alone, and must agree.
fn bumps_a(terms: &Terms, script: &ScriptBuf, listing: &Listing, lock_a_tx: &Transaction) -> Result<Vec<(Transaction, [u8; 32])>, Error> {
    let service_fee = terms.service_fee()?;
    let mut out = Vec::new();
    for times in PAYOUT_BUMPS {
        let rate = terms.fee_rate_a.saturating_mul(times);
        if !FEE_RATE_RANGE.contains(&rate) {
            continue;
        }
        let Ok(claim) = swap2::claim_tx(lock_a_tx, script, listing.recv_a.clone(), rate, service_fee.as_ref()) else { continue };
        let paid: u64 = claim.output.iter().map(|o| o.value.to_sat()).sum();
        if terms.amount_a.saturating_sub(paid) > terms.amount_a / 10 {
            continue;
        }
        let hash = terms.chain_a.sighash_p2wsh(&claim, script, terms.amount_a)?;
        out.push((claim, hash));
    }
    Ok(out)
}

/// Checks the taker's encrypted signatures on the ladder: one for each step, no more, no fewer.
fn check_bumps(terms: &Terms, script: &ScriptBuf, listing: &Listing, take: &Take) -> Result<Vec<(Transaction, [u8; 32])>, Error> {
    let ladder = bumps_a(terms, script, listing, &take.lock_a_tx)?;
    if ladder.len() != take.claim_a_bumps.len() {
        return Err(Error::Refused("the taker's signatures for higher fees"));
    }
    for ((_, hash), esig) in ladder.iter().zip(&take.claim_a_bumps) {
        ecdsa_adaptor::verify(&esig.0, &take.kt, hash, &take.y).map_err(|_| Error::Refused("the taker's signatures for higher fees"))?;
    }
    Ok(ladder)
}

/// Lock B, its payout to the taker and what a signature on that signs.
fn coin_b(terms: &Terms, kt: &[u8; 33], ks: &[u8; 33], recv_b: &ScriptBuf, refund_b_time: u32, lock_b_tx: &Transaction) -> Result<(ScriptBuf, Transaction, [u8; 32]), Error> {
    let script = swap2::lock_script(kt, ks, ks, refund_b_time);
    let (_, value) = swap2::locked(lock_b_tx, &script).map_err(|_| Error::Refused("no lock B in that transaction"))?;
    if value != terms.amount_b {
        return Err(Error::Refused("lock B does not hold the agreed amount"));
    }
    let claim = swap2::claim_tx(lock_b_tx, &script, recv_b.clone(), terms.fee_rate_b, None)?;
    let hash = terms.chain_b.sighash_p2wsh(&claim, &script, value)?;
    Ok((script, claim, hash))
}

/// The claim of lock B at each higher fee of its ladder, with what a signature on it signs.
fn bumps_b(terms: &Terms, script: &ScriptBuf, recv_b: &ScriptBuf, lock_b_tx: &Transaction) -> Result<Vec<(Transaction, [u8; 32])>, Error> {
    let mut out = Vec::new();
    for times in CLAIM_BUMPS {
        let rate = terms.fee_rate_b.saturating_mul(times);
        if !FEE_RATE_RANGE.contains(&rate) {
            continue;
        }
        let Ok(claim) = swap2::claim_tx(lock_b_tx, script, recv_b.clone(), rate, None) else { continue };
        let paid: u64 = claim.output.iter().map(|o| o.value.to_sat()).sum();
        if terms.amount_b.saturating_sub(paid) > terms.amount_b / 10 {
            continue;
        }
        let hash = terms.chain_b.sighash_p2wsh(&claim, script, terms.amount_b)?;
        out.push((claim, hash));
    }
    Ok(out)
}

/// Checks the seller's encrypted signatures on the claim's ladder: one for each step, no more, no fewer.
fn check_bumps_b(terms: &Terms, script: &ScriptBuf, ks: &[u8; 33], y: &[u8; 33], recv_b: &ScriptBuf, locked: &Locked) -> Result<Vec<(Transaction, [u8; 32])>, Error> {
    let ladder = bumps_b(terms, script, recv_b, &locked.lock_b_tx)?;
    if ladder.len() != locked.claim_b_bumps.len() {
        return Err(Error::Refused("the seller's signatures for higher fees"));
    }
    for ((_, hash), esig) in ladder.iter().zip(&locked.claim_b_bumps) {
        ecdsa_adaptor::verify(&esig.0, ks, hash, y).map_err(|_| Error::Refused("the seller's signatures for higher fees"))?;
    }
    Ok(ladder)
}

fn is_time(t: u32) -> bool {
    // A lock time below this is a block height.
    t >= 500_000_000
}

/// The party that takes a listing. Goes first, and holds the secret.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Taker {
    terms: Terms,
    #[serde(with = "crate::hexser")]
    kt: [u8; 32],
    #[serde(with = "crate::hexser")]
    y: [u8; 32],
    listing: Listing,
    recv_b: ScriptBuf,
    /// Where lock A returns if the seller never answers.
    refund_a: ScriptBuf,
    refund_a_time: u32,
}

impl Taker {
    /// `now` is the present time. The caller takes it from its own clock and checks it against
    /// both chains' latest blocks. `kt` and `y` must be new random values for every swap: `y`
    /// becomes public when the swap completes.
    pub fn new(terms: Terms, kt: [u8; 32], y: [u8; 32], listing: Listing, recv_b: ScriptBuf, refund_a: ScriptBuf, now: u32) -> Result<Self, Error> {
        Self::with_lock(terms, kt, y, listing, recv_b, refund_a, now, TAKER_LOCK_SECS)
    }

    /// As [`Taker::new`], with the taker's own choice of how long its coin stays locked if the
    /// seller never answers: from [`TAKER_LOCK_MIN_SECS`] to [`TAKER_LOCK_MAX_SECS`].
    #[allow(clippy::too_many_arguments)]
    pub fn with_lock(terms: Terms, kt: [u8; 32], y: [u8; 32], listing: Listing, recv_b: ScriptBuf, refund_a: ScriptBuf, now: u32, lock_secs: u32) -> Result<Self, Error> {
        if !(TAKER_LOCK_MIN_SECS..=TAKER_LOCK_MAX_SECS).contains(&lock_secs) {
            return Err(Error::Terms("the lock period is out of range"));
        }
        sign::check_pubkey(&listing.ks).map_err(|_| Error::Refused("the seller's key"))?;
        pay_to(&listing.recv_a, "the seller's address")?;
        pay_to(&recv_b, "the receiving address")?;
        pay_to(&refund_a, "the refund address")?;
        sign::pubkey(&y)?;
        terms.validate()?;
        let refund_a_time = now.checked_add(lock_secs).filter(|t| is_time(now) && is_time(*t)).ok_or(Error::TooLate("not a time"))?;
        Ok(Taker { terms, kt, y, listing, recv_b, refund_a, refund_a_time })
    }

    /// When the taker's refund becomes valid.
    pub fn refund_time(&self) -> u32 {
        self.refund_a_time
    }

    /// The script to pay `amount_a` to, as a P2WSH output, from any wallet.
    pub fn lock_a_script(&self) -> Result<ScriptBuf, Error> {
        Ok(swap2::lock_script(&sign::pubkey(&self.kt)?, &self.listing.ks, &sign::pubkey(&self.kt)?, self.refund_a_time))
    }

    /// Takes the payment to lock A as seen on chain. Returns the message for the seller and
    /// the taker's refund, signed, valid from the refund time.
    pub fn take(&self, lock_a_tx: &Transaction) -> Result<(Take, Transaction), Error> {
        let kt = sign::pubkey(&self.kt)?;
        let y = sign::pubkey(&self.y)?;
        let (script, _, hash) = coin_a(&self.terms, &kt, &self.listing, self.refund_a_time, lock_a_tx)?;
        let esig = ecdsa_adaptor::encrypt(&self.kt, &y, &hash, None)?;
        let mut claim_a_bumps = Vec::new();
        for (_, hash) in bumps_a(&self.terms, &script, &self.listing, lock_a_tx)? {
            claim_a_bumps.push(Esig(ecdsa_adaptor::encrypt(&self.kt, &y, &hash, None)?));
        }
        let refund = self.refund(lock_a_tx)?;
        let take = Take { kt, y, recv_b: self.recv_b.clone(), refund_a_time: self.refund_a_time, lock_a_tx: lock_a_tx.clone(), claim_a_esig: Esig(esig), claim_a_bumps, refund_a: Some(self.refund_a.clone()) };
        Ok((take, refund))
    }

    /// The taker's way back for whatever `lock_a_tx` pays to lock A, signed, valid from the
    /// refund time. It does not need the amount to be the agreed one, so a payment of the wrong
    /// size is not lost.
    pub fn refund(&self, lock_a_tx: &Transaction) -> Result<Transaction, Error> {
        let script = self.lock_a_script()?;
        let (_, value) = swap2::locked(lock_a_tx, &script)?;
        let mut refund = swap2::refund_tx(lock_a_tx, &script, self.refund_a_time, self.refund_a.clone(), self.terms.fee_rate_a)?;
        let hash = self.terms.chain_a.sighash_p2wsh(&refund, &script, value)?;
        refund.input.first_mut().ok_or(Error::Refused("no input"))?.witness = swap2::refund_witness(&self.terms.chain_a.sign(&self.kt, &hash)?, &script);
        Ok(refund)
    }

    /// The same refund for coins at the lock's address on the OTHER chain: a copy of the payment
    /// (coins that exist on both chains can be replayed there), or a payment made with the wrong
    /// wallet. Signed the other chain's way (Mike, 2026-12-04: replay protection). They go to the
    /// taker's receive address, which is the one the taker gave for that chain (deep review,
    /// 2026-12-05: they went to the refund script, an address given for the chain paid from; where
    /// that was an exchange's deposit address, nobody held its key on this chain).
    pub fn refund_twin(&self, lock_a_tx: &Transaction) -> Result<Transaction, Error> {
        let mut other = self.clone();
        other.refund_a = self.recv_b.clone();
        other.terms.chain_a = match self.terms.chain_a {
            sign::Chain::Btc => sign::Chain::Xbt,
            sign::Chain::Xbt => sign::Chain::Btc,
        };
        other.refund(lock_a_tx)
    }

    /// The seller declined and signed lock A back ([`Seller::decline`]): adds the taker's own
    /// signature. The result returns the coin to the refund address now, with no waiting.
    pub fn cancel(&self, lock_a_tx: &Transaction, sig_s: &[u8]) -> Result<Transaction, Error> {
        let kt = sign::pubkey(&self.kt)?;
        let (script, mut tx, hash) = cancel_a(&self.terms, &kt, &self.listing.ks, self.refund_a_time, &self.refund_a, lock_a_tx)?;
        self.terms.chain_a.verify(&self.listing.ks, &hash, sig_s).map_err(|_| Error::Refused("the seller's signature"))?;
        let sig_t = self.terms.chain_a.sign(&self.kt, &hash)?;
        tx.input.first_mut().ok_or(Error::Refused("no input"))?.witness = swap2::claim_witness(&sig_t, sig_s, &script);
        Ok(tx)
    }

    /// Takes the seller's lock, which the caller has seen confirmed. Returns the transaction
    /// that pays it to the taker, at the agreed fee. `now` is the clock's time.
    pub fn claim(&self, locked: &Locked, now: u32) -> Result<Transaction, Error> {
        let mut all = self.claim_all(locked, now)?;
        Ok(all.swap_remove(0))
    }

    /// The same, followed by the claim at each higher fee of its ladder. They spend the same
    /// coin, so at most one confirms; a later one is for replacing an earlier one that is not
    /// confirming. Every one is checked before any is handed out: the first to be published
    /// shows the secret, and the others must then be good.
    pub fn claim_all(&self, locked: &Locked, now: u32) -> Result<Vec<Transaction>, Error> {
        if !is_time(locked.refund_b_time) || locked.refund_b_time < now.saturating_add(CLAIM_MARGIN_SECS) {
            return Err(Error::TooLate("too close to the seller's refund to collect safely"));
        }
        let (kt, y) = (sign::pubkey(&self.kt)?, sign::pubkey(&self.y)?);
        let (script, claim, hash) = coin_b(&self.terms, &kt, &self.listing.ks, &self.recv_b, locked.refund_b_time, &locked.lock_b_tx)?;
        ecdsa_adaptor::verify(&locked.claim_b_esig.0, &self.listing.ks, &hash, &y).map_err(|_| Error::Refused("the seller's signature"))?;
        let ladder = check_bumps_b(&self.terms, &script, &self.listing.ks, &y, &self.recv_b, locked)?;
        let mut out = Vec::new();
        for ((mut tx, hash), esig) in std::iter::once((claim, hash)).chain(ladder).zip(std::iter::once(&locked.claim_b_esig).chain(&locked.claim_b_bumps)) {
            let sig_s = self.terms.chain_b.decrypt(&self.y, &esig.0)?;
            let sig_t = self.terms.chain_b.sign(&self.kt, &hash)?;
            tx.input.first_mut().ok_or(Error::Refused("no input"))?.witness = swap2::claim_witness(&sig_t, &sig_s, &script);
            out.push(tx);
        }
        Ok(out)
    }
}

/// What a seller's visit produces.
#[derive(Clone, Debug)]
pub struct SellerVisit {
    /// To publish now.
    pub lock_b_tx: Transaction,
    /// For the taker.
    pub locked: Locked,
    /// For whoever will finish the swap: the site, and the seller's own safety file.
    pub finisher: Finisher,
    /// The seller's way back if the taker never collects, valid from the refund time.
    pub refund_b_tx: Transaction,
}

/// The party that lists. Its swap key is made when it lists; its coins wait at a deposit
/// address of its own.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Seller {
    terms: Terms,
    #[serde(with = "crate::hexser")]
    ks: [u8; 32],
    recv_a: ScriptBuf,
    /// Where lock B returns if the taker never collects.
    refund_b: ScriptBuf,
    /// Set once the seller has locked for a taker. One listing, one swap.
    #[serde(default)]
    locked: bool,
    /// Takers' payments this seller has signed back ([`Seller::decline`]). It never locks for
    /// one of these: the taker could then have both its coin back and the seller's.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    declined: Vec<bitcoin::Txid>,
}

impl Seller {
    pub fn new(terms: Terms, ks: [u8; 32], recv_a: ScriptBuf, refund_b: ScriptBuf) -> Result<Self, Error> {
        pay_to(&recv_a, "the receiving address")?;
        pay_to(&refund_b, "the refund address")?;
        sign::pubkey(&ks)?;
        terms.validate()?;
        Ok(Seller { terms, ks, recv_a, refund_b, locked: false, declined: Vec::new() })
    }

    pub fn listing(&self) -> Result<Listing, Error> {
        Ok(Listing { ks: sign::pubkey(&self.ks)?, recv_a: self.recv_a.clone() })
    }

    /// The seller's refund of its own lock B, signed again at another fee rate: for a refund that
    /// is due and does not confirm at the listing's rate (deep review, 2026-12-05: until it does,
    /// the buyer can still collect). Only the seller can make it; it pays the same refund script.
    pub fn refund_at(&self, lock_b_tx: &Transaction, lock_b_script: &bitcoin::Script, refund_b_time: u32, fee_rate: u64) -> Result<Transaction, Error> {
        let mut tx = swap2::refund_tx(lock_b_tx, lock_b_script, refund_b_time, self.refund_b.clone(), fee_rate)?;
        let hash = self.terms.chain_b.sighash_p2wsh(&tx, lock_b_script, self.terms.amount_b)?;
        tx.input.first_mut().ok_or(Error::Refused("no input"))?.witness = swap2::refund_witness(&self.terms.chain_b.sign(&self.ks, &hash)?, lock_b_script);
        Ok(tx)
    }

    /// The seller's one visit. `take.lock_a_tx` must be confirmed on chain A, which the caller
    /// has checked. Pays lock B from `utxos` at `deposit_key`'s address, with the change back
    /// to the refund address. `now` is the clock's time.
    pub fn lock(&mut self, take: &Take, deposit_key: &[u8; 32], utxos: &[Utxo], now: u32) -> Result<SellerVisit, Error> {
        if self.locked {
            return Err(Error::AlreadyLocked);
        }
        if self.declined.contains(&take.lock_a_tx.compute_txid()) {
            return Err(Error::Refused("this seller has signed that payment back"));
        }
        if !is_time(now) || !is_time(take.refund_a_time) || take.refund_a_time < now.saturating_add(SELLER_MIN_LEFT_SECS) {
            return Err(Error::TooLate("the taker's lock runs out too soon"));
        }
        if take.refund_a_time > now.saturating_add(TAKER_LOCK_SECS + CLOCK_SLACK_SECS) {
            return Err(Error::Refused("the taker's lock runs longer than agreed"));
        }
        sign::check_pubkey(&take.kt).map_err(|_| Error::Refused("the taker's key"))?;
        sign::check_pubkey(&take.y).map_err(|_| Error::Refused("the taker's point"))?;
        pay_to(&take.recv_b, "the taker's address")?;
        let ks = sign::pubkey(&self.ks)?;
        let listing = self.listing()?;
        let (lock_a_script, claim_a_tx, claim_a_hash) = coin_a(&self.terms, &take.kt, &listing, take.refund_a_time, &take.lock_a_tx)?;
        ecdsa_adaptor::verify(&take.claim_a_esig.0, &take.kt, &claim_a_hash, &take.y).map_err(|_| Error::Refused("the taker's signature"))?;
        let mut bumps = Vec::new();
        for ((claim_a_tx, hash), esig) in check_bumps(&self.terms, &lock_a_script, &listing, take)?.into_iter().zip(&take.claim_a_bumps) {
            bumps.push(Bump { claim_a_tx, claim_a_esig: esig.clone(), claim_a_sig_s: self.terms.chain_a.sign(&self.ks, &hash)? });
        }

        let refund_b_time = now.checked_add(SELLER_LOCK_SECS).ok_or(Error::TooLate("not a time"))?;
        let lock_b_script = swap2::lock_script(&take.kt, &ks, &ks, refund_b_time);
        let lock_b_tx = wallet::pay(self.terms.chain_b, deposit_key, utxos, lock_b_script.to_p2wsh(), self.terms.amount_b, self.terms.fee_rate_b, self.refund_b.clone())?;
        let (_, _, claim_b_hash) = coin_b(&self.terms, &take.kt, &ks, &take.recv_b, refund_b_time, &lock_b_tx)?;
        let claim_b_esig = Esig(ecdsa_adaptor::encrypt(&self.ks, &take.y, &claim_b_hash, None)?);
        let mut claim_b_bumps = Vec::new();
        for (_, hash) in bumps_b(&self.terms, &lock_b_script, &take.recv_b, &lock_b_tx)? {
            claim_b_bumps.push(Esig(ecdsa_adaptor::encrypt(&self.ks, &take.y, &hash, None)?));
        }

        let mut refund_b_tx = swap2::refund_tx(&lock_b_tx, &lock_b_script, refund_b_time, self.refund_b.clone(), self.terms.fee_rate_b)?;
        let refund_hash = self.terms.chain_b.sighash_p2wsh(&refund_b_tx, &lock_b_script, self.terms.amount_b)?;
        refund_b_tx.input.first_mut().ok_or(Error::Refused("no input"))?.witness = swap2::refund_witness(&self.terms.chain_b.sign(&self.ks, &refund_hash)?, &lock_b_script);

        let finisher = Finisher {
            chain_a: self.terms.chain_a,
            chain_b: self.terms.chain_b,
            y: take.y,
            lock_a_script,
            lock_a_value: self.terms.amount_a,
            kt: take.kt,
            ks,
            claim_a_tx,
            claim_a_esig: take.claim_a_esig.clone(),
            claim_a_sig_s: self.terms.chain_a.sign(&self.ks, &claim_a_hash)?,
            bumps,
            lock_b_tx: lock_b_tx.clone(),
            lock_b_script,
            claim_b_esig: claim_b_esig.clone(),
            claim_b_bumps: claim_b_bumps.clone(),
        };
        self.locked = true;
        Ok(SellerVisit { locked: Locked { refund_b_time, lock_b_tx: lock_b_tx.clone(), claim_b_esig, claim_b_bumps }, lock_b_tx, finisher, refund_b_tx })
    }
}

impl Seller {
    /// Declines a taker that has paid, by signing its payment straight back to it (the 2-of-2
    /// path of lock A, to the refund address the take names). The caller must save the seller
    /// (which now remembers the payment) BEFORE handing the signature out: a seller that signs a
    /// payment back must never lock for it. Refused once this seller has locked.
    pub fn decline(&mut self, take: &Take) -> Result<Vec<u8>, Error> {
        if self.locked {
            return Err(Error::AlreadyLocked);
        }
        let refund_a = take.refund_a.as_ref().ok_or(Error::Refused("the take names no refund address"))?;
        pay_to(refund_a, "the taker's refund address")?;
        sign::check_pubkey(&take.kt).map_err(|_| Error::Refused("the taker's key"))?;
        let (_, _, hash) = cancel_a(&self.terms, &take.kt, &sign::pubkey(&self.ks)?, take.refund_a_time, refund_a, &take.lock_a_tx)?;
        let txid = take.lock_a_tx.compute_txid();
        if !self.declined.contains(&txid) {
            self.declined.push(txid);
        }
        Ok(self.terms.chain_a.sign(&self.ks, &hash)?)
    }
}

impl Finisher {
    /// Takes the taker's claim of lock B as seen on chain or in a mempool. Returns the
    /// transaction that pays lock A to the seller, at the agreed fee.
    pub fn finish(&self, seen_claim_b: &Transaction) -> Result<Transaction, Error> {
        let y = self.secret(seen_claim_b)?;
        self.payout(&y, &self.claim_a_tx, &self.claim_a_esig, &self.claim_a_sig_s)
    }

    /// The same, followed by the payout at each higher fee of the ladder. They spend the same
    /// coin, so at most one confirms; a later one is for replacing an earlier one that is not
    /// confirming. A higher step that does not check out is left out: the agreed payout must
    /// never be held back by a fault in an extra.
    pub fn finish_all(&self, seen_claim_b: &Transaction) -> Result<Vec<Transaction>, Error> {
        let y = self.secret(seen_claim_b)?;
        let mut out = vec![self.payout(&y, &self.claim_a_tx, &self.claim_a_esig, &self.claim_a_sig_s)?];
        out.extend(self.bumps.iter().filter_map(|b| self.payout(&y, &b.claim_a_tx, &b.claim_a_esig, &b.claim_a_sig_s).ok()));
        Ok(out)
    }

    /// The taker's secret, from its claim of lock B.
    fn secret(&self, seen_claim_b: &Transaction) -> Result<[u8; 32], Error> {
        let (outpoint, _) = swap2::locked(&self.lock_b_tx, &self.lock_b_script)?;
        let witness = match seen_claim_b.input.as_slice() {
            [only] if only.previous_output == outpoint => &only.witness,
            _ => return Err(Error::Refused("not a spend of lock B")),
        };
        // The seller's signature is the second of the two, and only a claim carries five items.
        let sig_s = witness.nth(2).filter(|_| witness.len() == 5).ok_or(Error::Refused("not a claim of lock B"))?;
        // The claim seen may be any version of the ladder: the secret comes out of the one
        // encrypted signature this signature is a decryption of.
        for esig in std::iter::once(&self.claim_b_esig).chain(&self.claim_b_bumps) {
            if let Ok(y) = self.chain_b.recover(&self.y, &esig.0, sig_s) {
                return Ok(y);
            }
        }
        Err(Error::Refused("the claim's signature shows no secret"))
    }

    /// One payout, with both signatures checked, so that what comes out is known to be valid.
    fn payout(&self, y: &[u8; 32], claim_a_tx: &Transaction, esig: &Esig, sig_s: &[u8]) -> Result<Transaction, Error> {
        let sig_t = self.chain_a.decrypt(y, &esig.0)?;
        let hash = self.chain_a.sighash_p2wsh(claim_a_tx, &self.lock_a_script, self.lock_a_value)?;
        self.chain_a.verify(&self.kt, &hash, &sig_t).map_err(|_| Error::Refused("the taker's signature on the payout"))?;
        self.chain_a.verify(&self.ks, &hash, sig_s).map_err(|_| Error::Refused("the seller's signature on the payout"))?;
        let mut tx = claim_a_tx.clone();
        tx.input.first_mut().ok_or(Error::Refused("no input"))?.witness = swap2::claim_witness(&sig_t, sig_s, &self.lock_a_script);
        Ok(tx)
    }
}

/// What anyone can check of a take from public data: that the transaction it names pays the
/// lock the listing's seller and this taker share, in the agreed amount, with a refund time in
/// the agreed range, and that the taker's encrypted signature on the seller's payout is real.
/// The server runs this before it lets a take hold a listing; the seller's page runs the same
/// checks again inside [`Seller::lock`]. Returns the lock's output script.
pub fn check_take(terms: &Terms, listing: &Listing, take: &Take, now: u32) -> Result<ScriptBuf, Error> {
    terms.validate()?;
    sign::check_pubkey(&listing.ks).map_err(|_| Error::Refused("the seller's key"))?;
    sign::check_pubkey(&take.kt).map_err(|_| Error::Refused("the taker's key"))?;
    sign::check_pubkey(&take.y).map_err(|_| Error::Refused("the taker's point"))?;
    pay_to(&listing.recv_a, "the seller's address")?;
    pay_to(&take.recv_b, "the taker's address")?;
    if !is_time(now) || !is_time(take.refund_a_time) || take.refund_a_time < now.saturating_add(SELLER_MIN_LEFT_SECS) {
        return Err(Error::TooLate("the taker's lock runs out too soon"));
    }
    if take.refund_a_time > now.saturating_add(TAKER_LOCK_SECS + CLOCK_SLACK_SECS) {
        return Err(Error::Refused("the taker's lock runs longer than agreed"));
    }
    let (script, _, hash) = coin_a(terms, &take.kt, listing, take.refund_a_time, &take.lock_a_tx)?;
    ecdsa_adaptor::verify(&take.claim_a_esig.0, &take.kt, &hash, &take.y).map_err(|_| Error::Refused("the taker's signature"))?;
    check_bumps(terms, &script, listing, take)?;
    Ok(script.to_p2wsh())
}

/// What anyone can check of a seller's decline from public data: that `sig_s` is the seller's
/// signature on lock A paid back to the refund address the take names. The server runs this
/// before it hands the signature to the taker. Returns the cancel's transaction id.
pub fn check_cancel(terms: &Terms, listing: &Listing, take: &Take, sig_s: &[u8]) -> Result<bitcoin::Txid, Error> {
    terms.validate()?;
    let refund_a = take.refund_a.as_ref().ok_or(Error::Refused("the take names no refund address"))?;
    pay_to(refund_a, "the taker's refund address")?;
    sign::check_pubkey(&take.kt).map_err(|_| Error::Refused("the taker's key"))?;
    let (_, tx, hash) = cancel_a(terms, &take.kt, &listing.ks, take.refund_a_time, refund_a, &take.lock_a_tx)?;
    terms.chain_a.verify(&listing.ks, &hash, sig_s).map_err(|_| Error::Refused("the seller's signature"))?;
    Ok(tx.compute_txid())
}

/// What anyone can check of a seller's visit from public data: the lock it names, the
/// encrypted signature for the taker, the refund, and that the finisher it left will work.
/// Returns lock B's output script.
pub fn check_locked(terms: &Terms, listing: &Listing, take: &Take, locked: &Locked, finisher: &Finisher, refund_b_tx: &Transaction) -> Result<ScriptBuf, Error> {
    terms.validate()?;
    if !is_time(locked.refund_b_time) || locked.refund_b_time.saturating_add(SELLER_MIN_LEFT_SECS - SELLER_LOCK_SECS) > take.refund_a_time {
        return Err(Error::Refused("the seller's lock runs out too close to the taker's"));
    }
    let (lock_b_script, _, claim_b_hash) = coin_b(terms, &take.kt, &listing.ks, &take.recv_b, locked.refund_b_time, &locked.lock_b_tx)?;
    ecdsa_adaptor::verify(&locked.claim_b_esig.0, &listing.ks, &claim_b_hash, &take.y).map_err(|_| Error::Refused("the seller's signature"))?;
    check_bumps_b(terms, &lock_b_script, &listing.ks, &take.y, &take.recv_b, locked)?;

    let (lock_a_script, claim_a_tx, claim_a_hash) = coin_a(terms, &take.kt, listing, take.refund_a_time, &take.lock_a_tx)?;
    let same = finisher.chain_a == terms.chain_a
        && finisher.chain_b == terms.chain_b
        && finisher.y == take.y
        && finisher.kt == take.kt
        && finisher.ks == listing.ks
        && finisher.lock_a_script == lock_a_script
        && finisher.lock_a_value == terms.amount_a
        && finisher.claim_a_tx == claim_a_tx
        && finisher.claim_a_esig == take.claim_a_esig
        && finisher.lock_b_tx == locked.lock_b_tx
        && finisher.lock_b_script == lock_b_script
        && finisher.claim_b_esig == locked.claim_b_esig
        && finisher.claim_b_bumps == locked.claim_b_bumps;
    if !same {
        return Err(Error::Refused("the finisher does not match the swap"));
    }
    terms.chain_a.verify(&listing.ks, &claim_a_hash, &finisher.claim_a_sig_s).map_err(|_| Error::Refused("the seller's signature on the payout"))?;
    // The ladder: the same steps the take was checked against, each signed by the seller.
    let ladder = check_bumps(terms, &lock_a_script, listing, take)?;
    if ladder.len() != finisher.bumps.len() {
        return Err(Error::Refused("the finisher does not match the swap"));
    }
    for (((claim, hash), esig), bump) in ladder.iter().zip(&take.claim_a_bumps).zip(&finisher.bumps) {
        if bump.claim_a_tx != *claim || bump.claim_a_esig != *esig {
            return Err(Error::Refused("the finisher does not match the swap"));
        }
        terms.chain_a.verify(&listing.ks, hash, &bump.claim_a_sig_s).map_err(|_| Error::Refused("the seller's signature on the payout"))?;
    }

    // The refund: a spend of lock B alone, by the seller's key, not valid before its time.
    let (outpoint, value) = swap2::locked(&locked.lock_b_tx, &lock_b_script)?;
    let input = match refund_b_tx.input.as_slice() {
        [only] if only.previous_output == outpoint => only,
        _ => return Err(Error::Refused("the refund does not spend the seller's lock")),
    };
    if refund_b_tx.lock_time.to_consensus_u32() != locked.refund_b_time || input.sequence.is_final() {
        return Err(Error::Refused("the refund's time is not the lock's"));
    }
    let mut unsigned = refund_b_tx.clone();
    unsigned.input[0].witness = bitcoin::Witness::new();
    let hash = terms.chain_b.sighash_p2wsh(&unsigned, &lock_b_script, value)?;
    let sig = input.witness.nth(0).ok_or(Error::Refused("the refund is not signed"))?;
    terms.chain_b.verify(&listing.ks, &hash, sig).map_err(|_| Error::Refused("the refund's signature"))?;
    Ok(lock_b_script.to_p2wsh())
}

/// What a transaction that spends a lock is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpendKind {
    /// Both parties' signatures: the lock was paid out.
    Claim,
    /// Its owner's signature alone, after the refund time.
    Refund,
}

/// Tells whether `seen` is a real spend of the lock `script` in `lock_tx`, by its signatures:
/// bytes that merely name the lock's outpoint prove nothing, and an explorer can make them up.
/// A claim carries valid signatures of both `kt` and `ks`; a refund carries the owner's.
pub fn classify_spend(chain: Chain, lock_tx: &Transaction, script: &bitcoin::Script, kt: &[u8; 33], ks: &[u8; 33], owner: &[u8; 33], seen: &Transaction) -> Result<SpendKind, Error> {
    let (outpoint, value) = swap2::locked(lock_tx, script)?;
    let input = match seen.input.as_slice() {
        [only] if only.previous_output == outpoint => only,
        _ => return Err(Error::Refused("not a spend of that lock")),
    };
    let items: Vec<&[u8]> = input.witness.iter().collect();
    if items.last().copied() != Some(script.as_bytes()) {
        return Err(Error::Refused("not a spend of that lock's script"));
    }
    let mut unsigned = seen.clone();
    unsigned.input[0].witness = bitcoin::Witness::new();
    // Each signature is checked as a node checks it, under its own hash type (deep review,
    // 2026-12-05): a claim whose taker signed their own half another way is the same transaction,
    // as valid, and carries the secret all the same.
    match items.len() {
        5 => {
            chain.verify_seen(kt, &unsigned, script, value, items[1]).map_err(|_| Error::Refused("the taker's signature"))?;
            chain.verify_seen(ks, &unsigned, script, value, items[2]).map_err(|_| Error::Refused("the seller's signature"))?;
            Ok(SpendKind::Claim)
        }
        3 => {
            chain.verify_seen(owner, &unsigned, script, value, items[0]).map_err(|_| Error::Refused("the owner's signature"))?;
            Ok(SpendKind::Refund)
        }
        _ => Err(Error::Refused("not a claim or a refund")),
    }
}

fn listing_proof_hash(listing: &Listing, deposit_pubkey: &[u8; 33]) -> [u8; 32] {
    use bitcoin::hashes::{sha256, Hash, HashEngine};
    let mut engine = sha256::Hash::engine();
    engine.input(b"LazSwap/listing/v1");
    engine.input(&listing.ks);
    engine.input(listing.recv_a.as_bytes());
    engine.input(deposit_pubkey);
    sha256::Hash::from_engine(engine).to_byte_array()
}

/// The second form of the proof's message (deep review, 2026-12-05): the same, and the listing's
/// terms as well, so that a proof is good for one price only. With the first form a proof copied
/// from the board could be posted under other terms, and a server could show a buyer amounts the
/// seller never offered. A listing that carries a service fee has no such proof.
fn listing_proof_hash_v2(listing: &Listing, deposit_pubkey: &[u8; 33], terms: &Terms) -> Result<[u8; 32], Error> {
    use bitcoin::hashes::{sha256, Hash, HashEngine};
    if terms.service_fee.is_some() {
        return Err(Error::Refused("a listing with a service fee has no proof of its terms"));
    }
    let chain = |c: Chain| [if c == Chain::Btc { 0u8 } else { 1u8 }];
    let mut engine = sha256::Hash::engine();
    engine.input(b"LazSwap/listing/v2");
    engine.input(&listing.ks);
    engine.input(&(listing.recv_a.len() as u32).to_le_bytes());
    engine.input(listing.recv_a.as_bytes());
    engine.input(deposit_pubkey);
    engine.input(&chain(terms.chain_a));
    engine.input(&chain(terms.chain_b));
    for n in [terms.amount_a, terms.amount_b, terms.fee_rate_a, terms.fee_rate_b] {
        engine.input(&n.to_le_bytes());
    }
    Ok(sha256::Hash::from_engine(engine).to_byte_array())
}

/// [`prove_listing`] over the terms too (the second form).
pub fn prove_listing_terms(listing: &Listing, deposit_key: &[u8; 32], terms: &Terms) -> Result<([u8; 33], Vec<u8>), Error> {
    let pubkey = sign::pubkey(deposit_key)?;
    Ok((pubkey, Chain::Btc.sign(deposit_key, &listing_proof_hash_v2(listing, &pubkey, terms)?)?))
}

/// Checks [`prove_listing_terms`]'s proof: the deposit key signed this listing at these terms.
/// Returns the deposit address's output script.
pub fn check_listing_terms(listing: &Listing, deposit_pubkey: &[u8; 33], proof: &[u8], terms: &Terms) -> Result<ScriptBuf, Error> {
    sign::check_pubkey(&listing.ks).map_err(|_| Error::Refused("the seller's key"))?;
    pay_to(&listing.recv_a, "the seller's address")?;
    Chain::Btc.verify(deposit_pubkey, &listing_proof_hash_v2(listing, deposit_pubkey, terms)?, proof).map_err(|_| Error::Refused("the deposit key's signature on these terms"))?;
    Ok(sign::p2wpkh_script(deposit_pubkey))
}

/// The deposit key's signature over a listing: proof that whoever posted the listing holds the
/// key of the address it calls its deposit. Without it a listing could point at anyone's coins.
pub fn prove_listing(listing: &Listing, deposit_key: &[u8; 32]) -> Result<([u8; 33], Vec<u8>), Error> {
    let pubkey = sign::pubkey(deposit_key)?;
    Ok((pubkey, Chain::Btc.sign(deposit_key, &listing_proof_hash(listing, &pubkey))?))
}

/// Checks [`prove_listing`]'s proof. Returns the deposit address's output script.
pub fn check_listing(listing: &Listing, deposit_pubkey: &[u8; 33], proof: &[u8]) -> Result<ScriptBuf, Error> {
    sign::check_pubkey(&listing.ks).map_err(|_| Error::Refused("the seller's key"))?;
    pay_to(&listing.recv_a, "the seller's address")?;
    Chain::Btc.verify(deposit_pubkey, &listing_proof_hash(listing, deposit_pubkey), proof).map_err(|_| Error::Refused("the deposit key's signature"))?;
    Ok(sign::p2wpkh_script(deposit_pubkey))
}

impl Taker {
    /// Lock A's script (the witness script) and the two keys in it.
    pub fn lock_a(&self) -> Result<(ScriptBuf, [u8; 33], [u8; 33]), Error> {
        Ok((self.lock_a_script()?, sign::pubkey(&self.kt)?, self.listing.ks))
    }

    /// Lock B's script for a given refund time.
    pub fn lock_b_script(&self, refund_b_time: u32) -> Result<ScriptBuf, Error> {
        Ok(swap2::lock_script(&sign::pubkey(&self.kt)?, &self.listing.ks, &self.listing.ks, refund_b_time))
    }
}
