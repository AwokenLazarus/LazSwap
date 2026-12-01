//! Replay protection, judged by real nodes (`scripts/regtest-nodes.sh start`). It works one
//! way only, and this test pins that down so nobody assumes otherwise.
//!
//! - A signature made the XBT way (hash type 0x21, the unified sighash) is refused by the
//!   SHA-256 fork's node. Everything this code signs on XBT is made that way.
//! - A signature made the SHA-256 fork's way (0x01) is ACCEPTED by the XBT node: the unified
//!   sighash is opt-in there. So a transaction of the SHA-256 fork can be replayed on XBT
//!   whenever the coins it spends also exist on XBT, which is the case for coins older than
//!   the fork and for anything descended only from replayed transactions.
//!
//! Each transaction here spends a coin that really exists on the node it is offered to, so
//! the only thing in question is the signature's kind.

use bitcoin::consensus::{deserialize, serialize};
use bitcoin::{Address, Network, Transaction};
use lazswap_taker::sign::{self, Chain};
use lazswap_taker::wallet::{self, Utxo};
use serde_json::{json, Value};

const AUTH: &str = "Basic bGF6c3dhcDpyZWd0ZXN0";

fn rpc(url: &str, method: &str, params: Value) -> Value {
    let reply = ureq::post(&format!("{url}/wallet/funds")).set("Authorization", AUTH).send_json(json!({"method": method, "params": params, "id": 1}));
    let body: Value = match reply {
        Ok(r) => r.into_json().unwrap(),
        Err(ureq::Error::Status(_, r)) => r.into_json().unwrap(),
        Err(e) => panic!("{method}: {e}"),
    };
    assert!(body["error"].is_null(), "{method}: {}", body["error"]);
    body["result"].clone()
}

#[test]
fn replay_protection_is_one_way() {
    let (Ok(btc), Ok(xbt)) = (std::env::var("LAZSWAP_BTC_RPC"), std::env::var("LAZSWAP_XBT_RPC")) else {
        eprintln!("skipped: LAZSWAP_BTC_RPC and LAZSWAP_XBT_RPC are not set");
        return;
    };
    let key = [0x5a; 32];
    let spk = sign::p2wpkh_script(&sign::pubkey(&key).unwrap());
    let address = Address::from_script(&spk, Network::Regtest).unwrap().to_string();
    let dest = sign::p2wpkh_script(&sign::pubkey(&[0x5b; 32]).unwrap());
    for (node, own, other) in [(&xbt, Chain::Xbt, Chain::Btc), (&btc, Chain::Btc, Chain::Xbt)] {
        // A coin at the key's address on this node's chain.
        let txid = rpc(node, "sendtoaddress", json!([address, 0.01]));
        let to = rpc(node, "getnewaddress", json!([]));
        rpc(node, "generatetoaddress", json!([1, to]));
        let funding: Transaction = deserialize(&hex::decode(rpc(node, "getrawtransaction", json!([txid])).as_str().unwrap()).unwrap()).unwrap();
        let coin = Utxo { txid: funding.compute_txid(), vout: funding.output.iter().position(|o| o.script_pubkey == spk).unwrap() as u32, value: 1_000_000 };
        let verdict = |chain: Chain| {
            let tx = wallet::sweep(chain, &key, &[coin.clone()], dest.clone(), 2000).unwrap();
            let r = rpc(node, "testmempoolaccept", json!([[hex::encode(serialize(&tx))], 0]));
            (r[0]["allowed"] == true, r[0]["reject-reason"].as_str().unwrap_or("").to_string(), tx.input[0].witness.nth(0).unwrap().last().copied().unwrap())
        };
        let (wrong_ok, wrong_why, wrong_type) = verdict(other);
        let (right_ok, right_why, right_type) = verdict(own);
        println!("replay {own:?} node: signed the {other:?} way (hash type {wrong_type:#04x}): {}; signed its own way ({right_type:#04x}): {}",
            if wrong_ok { "ACCEPTED".to_string() } else { format!("refused ({wrong_why})") }, if right_ok { "accepted".to_string() } else { format!("refused ({right_why})") });
        assert!(right_ok, "{right_why}");
        if own == Chain::Btc {
            assert!(!wrong_ok, "the SHA-256 fork's node accepted an XBT signature");
        } else {
            // Not a wish: a fact to be told the day it changes.
            assert!(wrong_ok, "the XBT node now refuses plain signatures ({wrong_why}): replay protection has become two-way; update docs/protocol.md");
        }
    }
}
