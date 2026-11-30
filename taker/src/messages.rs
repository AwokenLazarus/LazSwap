//! The messages two swap parties exchange, in BasicSwap's wire format.
//!
//! From `basicswap/messages_npb.py`: a subset of protobuf 3 with two wire types, varint (0) and
//! length-delimited (2). Fields are written in ascending field number, and a field holding its
//! default value (0, empty) is left out. On reading, a field that is absent has its default, a
//! field number the message does not have is an error, and a field given twice keeps the last.
//!
//! On the network each message is preceded by one byte, its [`MessageType`].

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    Truncated,
    /// More than nine bytes, or a value over 64 bits.
    BadVarint,
    UnknownField(u64),
    /// The field exists but with the other wire type.
    WrongWireType(u64),
    BadUtf8(u64),
}

/// `MessageTypes` in `basicswap_util.py`. Numbered from 1.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum MessageType {
    Offer = 1,
    Bid,
    BidAccept,
    XmrOffer,
    XmrBidFl,
    XmrBidSplit,
    XmrBidAcceptLf,
    XmrBidTxnSigsFl,
    XmrBidLockSpendTxLf,
    XmrBidLockReleaseLf,
    OfferRevoke,
    AdsBidLf,
    AdsBidAcceptFl,
    ConnectReq,
    PortalOffer,
    PortalSend,
}

impl MessageType {
    pub fn from_byte(b: u8) -> Option<Self> {
        // The enum is dense from 1 to PortalSend.
        (1..=Self::PortalSend as u8).contains(&b).then(|| from_dense(b))
    }
}

fn from_dense(b: u8) -> MessageType {
    use MessageType::*;
    [Offer, Bid, BidAccept, XmrOffer, XmrBidFl, XmrBidSplit, XmrBidAcceptLf, XmrBidTxnSigsFl, XmrBidLockSpendTxLf,
        XmrBidLockReleaseLf, OfferRevoke, AdsBidLf, AdsBidAcceptFl, ConnectReq, PortalOffer, PortalSend][usize::from(b) - 1]
}

fn put_varint(out: &mut Vec<u8>, mut v: u64) {
    while v > 0x7f {
        out.push((v as u8 & 0x7f) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

fn get_varint(b: &[u8], at: &mut usize) -> Result<u64, Error> {
    let mut v: u64 = 0;
    for n in 0..9 {
        let c = *b.get(*at).ok_or(Error::Truncated)?;
        *at += 1;
        v |= u64::from(c & 0x7f) << (n * 7);
        if c & 0x80 == 0 {
            return Ok(v);
        }
    }
    Err(Error::BadVarint)
}

/// One field's value on the wire.
enum Wire<'a> {
    Int(u64),
    Bytes(&'a [u8]),
}

trait Field: Default {
    const WIRE: u64;
    fn put(&self, tag: u64, out: &mut Vec<u8>);
    fn set(&mut self, field: u64, v: Wire) -> Result<(), Error>;
}

impl Field for u64 {
    const WIRE: u64 = 0;
    fn put(&self, tag: u64, out: &mut Vec<u8>) {
        if *self != 0 {
            put_varint(out, tag);
            put_varint(out, *self);
        }
    }
    fn set(&mut self, field: u64, v: Wire) -> Result<(), Error> {
        match v {
            Wire::Int(i) => Ok(*self = i),
            Wire::Bytes(_) => Err(Error::WrongWireType(field)),
        }
    }
}

fn put_bytes(b: &[u8], tag: u64, out: &mut Vec<u8>) {
    if !b.is_empty() {
        put_varint(out, tag);
        put_varint(out, b.len() as u64);
        out.extend_from_slice(b);
    }
}

impl Field for Vec<u8> {
    const WIRE: u64 = 2;
    fn put(&self, tag: u64, out: &mut Vec<u8>) {
        put_bytes(self, tag, out)
    }
    fn set(&mut self, field: u64, v: Wire) -> Result<(), Error> {
        match v {
            Wire::Bytes(b) => Ok(*self = b.to_vec()),
            Wire::Int(_) => Err(Error::WrongWireType(field)),
        }
    }
}

impl Field for String {
    const WIRE: u64 = 2;
    fn put(&self, tag: u64, out: &mut Vec<u8>) {
        put_bytes(self.as_bytes(), tag, out)
    }
    fn set(&mut self, field: u64, v: Wire) -> Result<(), Error> {
        match v {
            Wire::Bytes(b) => Ok(*self = String::from_utf8(b.to_vec()).map_err(|_| Error::BadUtf8(field))?),
            Wire::Int(_) => Err(Error::WrongWireType(field)),
        }
    }
}

fn read_fields(b: &[u8], mut set: impl FnMut(u64, Wire) -> Result<(), Error>) -> Result<(), Error> {
    let mut at = 0;
    while at < b.len() {
        let tag = get_varint(b, &mut at)?;
        let field = tag >> 3;
        let value = match tag & 7 {
            0 => Wire::Int(get_varint(b, &mut at)?),
            2 => {
                let len = usize::try_from(get_varint(b, &mut at)?).map_err(|_| Error::Truncated)?;
                let end = at.checked_add(len).filter(|e| *e <= b.len()).ok_or(Error::Truncated)?;
                let v = &b[at..end];
                at = end;
                Wire::Bytes(v)
            }
            _ => return Err(Error::WrongWireType(field)),
        };
        set(field, value)?;
    }
    Ok(())
}

macro_rules! messages {
    ($($(#[$doc:meta])* $name:ident { $($num:literal $field:ident: $ty:ty,)* })*) => {$(
        $(#[$doc])*
        #[derive(Clone, Debug, Default, PartialEq, Eq)]
        pub struct $name { $(pub $field: $ty,)* }

        impl $name {
            pub fn to_bytes(&self) -> Vec<u8> {
                let mut out = Vec::new();
                $(self.$field.put(($num << 3) | <$ty as Field>::WIRE, &mut out);)*
                out
            }

            pub fn from_bytes(b: &[u8]) -> Result<Self, Error> {
                let mut m = Self::default();
                read_fields(b, |field, v| match field {
                    $($num => m.$field.set(field, v),)*
                    other => Err(Error::UnknownField(other)),
                })?;
                Ok(m)
            }

            /// Field numbers, names and kinds (`Int`, `Bytes`, `String`), as `messages_npb.py` has them.
            pub const FIELDS: &'static [(u64, &'static str, &'static str)] = &[$(($num, stringify!($field), stringify!($ty)),)*];
        }
    )*};
}

type Int = u64;
type Bytes = Vec<u8>;

messages! {
    OfferMessage {
        1 protocol_version: Int,
        2 coin_from: Int,
        3 coin_to: Int,
        4 amount_from: Int,
        5 amount_to: Int,
        6 min_bid_amount: Int,
        7 time_valid: Int,
        8 lock_type: Int,
        9 lock_value: Int,
        10 swap_type: Int,
        11 proof_address: String,
        12 proof_signature: String,
        13 pkhash_seller: Bytes,
        14 secret_hash: Bytes,
        15 fee_rate_from: Int,
        16 fee_rate_to: Int,
        17 amount_negotiable: Int,
        18 rate_negotiable: Int,
        19 proof_utxos: Bytes,
        20 auto_accept_type: Int,
        21 message_nets: String,
    }
    BidMessage {
        1 protocol_version: Int,
        2 offer_msg_id: Bytes,
        3 time_valid: Int,
        4 amount: Int,
        5 amount_to: Int,
        6 pkhash_buyer: Bytes,
        7 proof_address: String,
        8 proof_signature: String,
        9 proof_utxos: Bytes,
        10 pkhash_buyer_to: Bytes,
        11 message_nets: String,
    }
    /// Step 3, seller to buyer.
    BidAcceptMessage {
        1 bid_msg_id: Bytes,
        2 initiate_txid: Bytes,
        3 contract_script: Bytes,
        4 pkhash_seller: Bytes,
    }
    OfferRevokeMessage {
        1 offer_msg_id: Bytes,
        2 signature: Bytes,
    }
    BidRejectMessage {
        1 bid_msg_id: Bytes,
        2 reject_code: Int,
    }
    /// MSG1L, follower to leader.
    XmrBidMessage {
        1 protocol_version: Int,
        2 offer_msg_id: Bytes,
        3 time_valid: Int,
        4 amount: Int,
        5 amount_to: Int,
        6 pkaf: Bytes,
        7 kbvf: Bytes,
        8 kbsf_dleag: Bytes,
        9 dest_af: Bytes,
        10 message_nets: String,
    }
    XmrSplitMessage {
        1 msg_id: Bytes,
        2 msg_type: Int,
        3 sequence: Int,
        4 dleag: Bytes,
        5 parent_msg_id: Bytes,
    }
    /// Fields 5 to 10 are MSG2F.
    XmrBidAcceptMessage {
        1 bid_msg_id: Bytes,
        2 pkal: Bytes,
        3 kbvl: Bytes,
        4 kbsl_dleag: Bytes,
        5 a_lock_tx: Bytes,
        6 a_lock_tx_script: Bytes,
        7 a_lock_refund_tx: Bytes,
        8 a_lock_refund_tx_script: Bytes,
        9 a_lock_refund_spend_tx: Bytes,
        10 al_lock_refund_tx_sig: Bytes,
    }
    /// MSG3L.
    XmrBidLockTxSigsMessage {
        1 bid_msg_id: Bytes,
        2 af_lock_refund_spend_tx_esig: Bytes,
        3 af_lock_refund_tx_sig: Bytes,
    }
    /// MSG4F.
    XmrBidLockSpendTxMessage {
        1 bid_msg_id: Bytes,
        2 a_lock_spend_tx: Bytes,
        3 kal_sig: Bytes,
    }
    /// MSG5F.
    XmrBidLockReleaseMessage {
        1 bid_msg_id: Bytes,
        2 al_lock_spend_tx_esig: Bytes,
    }
    /// Leader to follower: sent by the bidder to have a reverse bid built.
    ADSBidIntentMessage {
        1 protocol_version: Int,
        2 offer_msg_id: Bytes,
        3 time_valid: Int,
        4 amount_from: Int,
        5 amount_to: Int,
        6 message_nets: String,
    }
    /// Follower to leader: sent by the offerer, building the reverse bid.
    ADSBidIntentAcceptMessage {
        1 bid_msg_id: Bytes,
        2 pkaf: Bytes,
        3 kbvf: Bytes,
        4 kbsf_dleag: Bytes,
        5 dest_af: Bytes,
    }
    ConnectReqMessage {
        1 network_type: Int,
        2 network_data: Bytes,
        3 request_type: Int,
        4 request_data: Bytes,
    }
    MessagePortalOffer {
        1 network_type_from: Int,
        2 network_type_to: Int,
        3 portal_address_from: Bytes,
        4 portal_address_to: Bytes,
        5 time_valid: Int,
        6 smsg_difficulty: Int,
    }
    MessagePortalSend {
        1 forward_address: Bytes,
        2 message_bytes: Bytes,
    }

    // LazSwap's own: the four messages of a swap between two pages. See `protocol`.

    /// Follower to leader: the follower's keys and where it is paid coin A.
    SwapInit {
        1 kaf: Bytes,
        2 kbsf: Bytes,
        3 kbsf_proof: Bytes,
        4 dest_a: Bytes,
    }
    /// Leader to follower: the leader's keys, coin A's lock (not yet published) and the
    /// leader's signature on its refund.
    SwapAccept {
        1 kal: Bytes,
        2 kbsl: Bytes,
        3 kbsl_proof: Bytes,
        4 lock_tx: Bytes,
        5 refund_to: Bytes,
        6 refund_sig: Bytes,
    }
    /// Follower to leader: the follower's signatures on the refund path. With these the
    /// leader can publish coin A's lock.
    SwapSigs {
        1 refund_sig: Bytes,
        2 refund_spend_esig: Bytes,
    }
    /// Leader to follower, once coin B is locked: the leader's encrypted signature on coin A's
    /// payout.
    SwapRelease {
        1 spend_esig: Bytes,
    }
}
