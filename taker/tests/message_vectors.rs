//! The messages against BasicSwap's own classes (`scripts/message_vectors.py`).

use lazswap_taker::messages::*;
use serde_json::Value;

fn vectors() -> Value {
    serde_json::from_str(include_str!("data/message_vectors.json")).unwrap()
}

macro_rules! check {
    ($all:expr, $seen:expr, $($name:ident),*) => {$({
        let class = &$all["classes"][stringify!($name)];
        let fields: Vec<(u64, String, String)> = serde_json::from_value(class["fields"].clone()).expect(stringify!($name));
        let ours: Vec<(u64, String, String)> = $name::FIELDS.iter().map(|(n, f, k)| (*n, f.to_string(), k.to_string())).collect();
        assert_eq!(ours, fields, "{}: the same fields, in the same order", stringify!($name));
        let cases = class["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 12);
        for case in cases {
            let bytes = hex::decode(case.as_str().unwrap()).unwrap();
            let msg = $name::from_bytes(&bytes).unwrap_or_else(|e| panic!("{}: {e:?}", stringify!($name)));
            assert_eq!(msg.to_bytes(), bytes, "{}: written as BasicSwap writes it", stringify!($name));
        }
        // The first case has every field set, so nothing read came out as its default.
        let full = $name::from_bytes(&hex::decode(cases[0].as_str().unwrap()).unwrap()).unwrap();
        assert_ne!(full, $name::default());
        $seen.push(stringify!($name));
    })*};
}

#[test]
fn every_message_reads_and_writes_as_basicswap_does() {
    let all = vectors();
    let mut seen = Vec::new();
    check!(all, seen, OfferMessage, BidMessage, BidAcceptMessage, OfferRevokeMessage, BidRejectMessage, XmrBidMessage,
        XmrSplitMessage, XmrBidAcceptMessage, XmrBidLockTxSigsMessage, XmrBidLockSpendTxMessage,
        XmrBidLockReleaseMessage, ADSBidIntentMessage, ADSBidIntentAcceptMessage, ConnectReqMessage,
        MessagePortalOffer, MessagePortalSend);
    let mut theirs: Vec<&str> = all["classes"].as_object().unwrap().keys().map(String::as_str).collect();
    theirs.sort();
    seen.sort();
    assert_eq!(seen, theirs, "no class of theirs is missing here");
}

#[test]
fn message_types_have_basicswaps_numbers() {
    let all = vectors();
    let types = all["types"].as_object().unwrap();
    assert_eq!(types.len(), 16);
    for (name, number) in types {
        let ours = MessageType::from_byte(number.as_u64().unwrap() as u8).unwrap();
        assert_eq!(format!("{ours:?}").to_uppercase(), name.replace('_', ""), "{number}");
        assert_eq!(ours as u64, number.as_u64().unwrap());
    }
    assert_eq!(MessageType::from_byte(0), None);
    assert_eq!(MessageType::from_byte(17), None);
}

#[test]
fn malformed_messages_are_errors() {
    assert_eq!(BidRejectMessage::from_bytes(&[0x0a]), Err(Error::Truncated));
    assert_eq!(BidRejectMessage::from_bytes(&[0x0a, 5, 1, 2]), Err(Error::Truncated));
    assert_eq!(BidRejectMessage::from_bytes(&[0x18, 1]), Err(Error::UnknownField(3)));
    assert_eq!(BidRejectMessage::from_bytes(&[0x08, 1]), Err(Error::WrongWireType(1)));
    assert_eq!(BidRejectMessage::from_bytes(&[0x10, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 1]), Err(Error::BadVarint));
    let mut offer = vec![0x5a, 2, 0xff, 0xfe];
    assert_eq!(OfferMessage::from_bytes(&offer), Err(Error::BadUtf8(11)));
    offer.truncate(1);
    assert_eq!(OfferMessage::from_bytes(&offer), Err(Error::Truncated));
}
