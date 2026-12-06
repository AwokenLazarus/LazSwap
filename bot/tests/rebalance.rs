//! The rebalancer against a fake exchange and wallet: plans, whole batches, every safety rule, and
//! whole batches with a crash or a lost answer at every single action.
use bitcoin::{absolute::LockTime, transaction::Version, Amount, OutPoint, ScriptBuf, Sequence, Transaction, TxIn, TxOut, Witness};
use lazswap_bot::exchange::*;
use lazswap_bot::rebalance::*;
use lazswap_taker::sign::Chain as Coin;
use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::panic::{catch_unwind, AssertUnwindSafe};

const MID: f64 = 0.0028;
const X: u64 = SATS;
const FEE_X: u64 = 610_000;
const FEE_B: u64 = 5_000;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Fault { CrashBefore, CrashAfter, LostDone, LostNotDone, Refused }

struct FakeOrder { cid: String, side: Side, xbt: u64, price: f64, closed: bool, filled: u64 }

/// The exchange, the bot's wallet, the chain and the bot's disk in one.
#[derive(Default)]
struct World {
    bal: RefCell<Balances>,
    orders: RefCell<Vec<FakeOrder>>,
    paid: RefCell<Vec<Withdrawal>>,
    disk: RefCell<State>,
    /// Payments to the exchange that were sent, by txid; each can only count once.
    deposits: RefCell<HashSet<String>>,
    nonce: Cell<u32>,
    /// What left the wallets and what came back.
    out: Cell<(u64, u64)>,
    home: Cell<(u64, u64)>,
    writes: Cell<u32>,
    fault: Cell<Option<(u32, Fault)>>,
    no_fill: Cell<bool>,
    /// Sells fill only at this price or lower (buyers sit at the bid); None: any price fills.
    sell_fills_at_most: Cell<Option<f64>>,
    /// Buys fill only at this price or higher (sellers sit at the ask); None: any price fills.
    buy_fills_at_least: Cell<Option<f64>>,
    /// NonKYC: a cancelled order is reported with `remainQuantity` 0, as if nothing remained.
    cancel_shows_nothing_left: Cell<bool>,
    no_withdraw: Cell<bool>,
    no_credit: Cell<bool>,
    bad_pin: Cell<bool>,
    log: RefCell<Vec<String>>,
}

impl World {
    /// One action that changes something outside: the fault, if it is this one's turn.
    fn act(&self) -> Option<Fault> {
        self.writes.set(self.writes.get() + 1);
        self.fault.get().filter(|(n, _)| *n == self.writes.get()).map(|x| x.1)
    }
    fn wrap<T>(&self, done: impl FnOnce() -> Result<T, ExErr>) -> Result<T, ExErr> {
        match self.act() {
            Some(Fault::CrashBefore) => panic!("crash"),
            Some(Fault::CrashAfter) => { let _ = done(); panic!("crash") }
            Some(Fault::LostDone) => { let _ = done(); Err(ExErr::Unknown("timeout".into())) }
            Some(Fault::LostNotDone) => Err(ExErr::Unknown("timeout".into())),
            Some(Fault::Refused) => Err(ExErr::Refused("no".into())),
            None => done(),
        }
    }
    /// Time passes: orders fill, withdrawals are sent out.
    fn tick(&self) {
        if !self.no_fill.get() {
            let mut b = self.bal.borrow_mut();
            for o in self.orders.borrow_mut().iter_mut().filter(|o| !o.closed) {
                if o.side == Side::Sell && self.sell_fills_at_most.get().is_some_and(|most| o.price > most) {
                    continue;
                }
                if o.side == Side::Buy && self.buy_fills_at_least.get().is_some_and(|least| o.price < least) {
                    continue;
                }
                let btc = (o.xbt as f64 * o.price) as u64;
                match o.side {
                    Side::Sell => { b.xbt.held -= o.xbt; b.btc.available += btc - btc / 400; }
                    Side::Buy => { b.btc.held -= btc; b.xbt.available += o.xbt - o.xbt / 400; }
                }
                o.closed = true;
                o.filled = o.xbt;
            }
        }
        for (n, w) in self.paid.borrow_mut().iter_mut().enumerate().filter(|(_, w)| w.txid.is_none()) {
            w.txid = Some(format!("{:064x}", n + 1));
            let (x, b) = self.home.get();
            self.home.set(if w.coin == Coin::Xbt { (x + w.sats, b) } else { (x, b + w.sats) });
        }
    }
}

impl Exchange for World {
    fn balances(&self) -> Result<Balances, ExErr> { Ok(*self.bal.borrow()) }
    fn deposit_address(&self, c: Coin) -> Result<String, ExErr> { Ok(if self.bad_pin.get() { "attacker".into() } else { format!("dep-{c:?}") }) }
    fn place(&self, cid: &str, side: Side, xbt: u64, price: f64) -> Result<(), ExErr> {
        self.wrap(|| {
            assert!(self.orders.borrow().iter().all(|o| o.cid != cid), "one order twice");
            assert!(self.orders.borrow().iter().all(|o| o.closed), "two orders at once");
            let mut b = self.bal.borrow_mut();
            let btc = (xbt as f64 * price) as u64;
            match side {
                Side::Sell => { if b.xbt.available < xbt { return Err(ExErr::Refused("short".into())); } b.xbt.available -= xbt; b.xbt.held += xbt; }
                Side::Buy => { if b.btc.available < btc { return Err(ExErr::Refused("short".into())); } b.btc.available -= btc; b.btc.held += btc; }
            }
            self.orders.borrow_mut().push(FakeOrder { cid: cid.into(), side, xbt, price, closed: false, filled: 0 });
            Ok(())
        })
    }
    fn find(&self, cid: &str) -> Result<Option<Order>, ExErr> {
        let nothing_left = self.cancel_shows_nothing_left.get();
        Ok(self.orders.borrow().iter().find(|o| o.cid == cid).map(|o| Order { id: o.cid.clone(), executed: o.filled, remaining: if o.closed && nothing_left { 0 } else { o.xbt - o.filled }, closed: o.closed }))
    }
    fn cancel(&self, id: &str) -> Result<(), ExErr> {
        self.wrap(|| {
            let mut os = self.orders.borrow_mut();
            let o = os.iter_mut().find(|o| o.cid == id).unwrap();
            if !o.closed {
                let mut b = self.bal.borrow_mut();
                match o.side {
                    Side::Sell => { b.xbt.held -= o.xbt; b.xbt.available += o.xbt; }
                    Side::Buy => { let btc = (o.xbt as f64 * o.price) as u64; b.btc.held -= btc; b.btc.available += btc; }
                }
                o.closed = true;
            }
            Ok(())
        })
    }
    fn withdraw(&self, c: Coin, sats: u64, address: &str) -> Result<String, ExErr> {
        if self.no_withdraw.get() { return Err(ExErr::Refused("address not allowed".into())); }
        self.wrap(|| {
            assert_eq!(address, format!("my-{c:?}"), "a withdrawal may only go to the bot's wallet of that coin");
            let fee = self.withdraw_fee(c)?;
            let mut b = self.bal.borrow_mut();
            let h = if c == Coin::Xbt { &mut b.xbt } else { &mut b.btc };
            if h.available < sats + fee { return Err(ExErr::Refused("short".into())); }
            h.available -= sats + fee;
            let id = format!("w{}", self.paid.borrow().len());
            self.paid.borrow_mut().push(Withdrawal { id: id.clone(), coin: c, sats, address: address.into(), txid: None });
            Ok(id)
        })
    }
    fn withdrawals(&self) -> Result<Vec<Withdrawal>, ExErr> { Ok(self.paid.borrow().clone()) }
    fn withdraw_fee(&self, c: Coin) -> Result<u64, ExErr> { Ok(if c == Coin::Xbt { FEE_X } else { FEE_B }) }
}

impl Host for World {
    fn save(&self, s: &State) -> Result<(), String> {
        match self.act() {
            Some(Fault::CrashBefore) => panic!("crash"),
            Some(Fault::CrashAfter) => { *self.disk.borrow_mut() = s.clone(); panic!("crash") }
            Some(_) => return Err("disk full".into()),
            None => {}
        }
        // As the disk would give it back.
        *self.disk.borrow_mut() = serde_json::from_str(&serde_json::to_string(s).unwrap()).unwrap();
        Ok(())
    }
    fn pay(&self, c: Coin, address: &str, sats: u64) -> Result<(Transaction, u64), String> {
        assert_eq!(address, format!("dep-{c:?}"));
        self.nonce.set(self.nonce.get() + 1);
        Ok((Transaction { version: Version::TWO, lock_time: LockTime::ZERO, output: vec![TxOut { value: Amount::from_sat(sats), script_pubkey: ScriptBuf::new() }],
            input: vec![TxIn { previous_output: OutPoint { txid: "11".repeat(32).parse().unwrap(), vout: self.nonce.get() }, script_sig: ScriptBuf::new(), sequence: Sequence::MAX, witness: Witness::new() }] }, 300))
    }
    fn send(&self, c: Coin, tx: &Transaction) {
        let f = self.act();
        if f == Some(Fault::CrashBefore) { panic!("crash") }
        let sats = tx.output[0].value.to_sat();
        if !matches!(f, Some(Fault::LostNotDone) | Some(Fault::Refused)) && self.deposits.borrow_mut().insert(tx.compute_txid().to_string()) {
            let (x, b) = self.out.get();
            self.out.set(if c == Coin::Xbt { (x + sats, b) } else { (x, b + sats) });
            if !self.no_credit.get() {
                let mut bal = self.bal.borrow_mut();
                if c == Coin::Xbt { bal.xbt.available += sats } else { bal.btc.available += sats }
            }
        }
        if f == Some(Fault::CrashAfter) { panic!("crash") }
    }
    fn received(&self, c: Coin, txid: &str) -> Option<u64> {
        // As Hands::received: only once in a block (the fake's withdrawals are, once they have a txid).
        self.paid.borrow().iter().find(|w| w.coin == c && w.txid.as_deref() == Some(txid)).map(|w| w.sats) }
    fn wallet(&self, c: Coin) -> String { format!("my-{c:?}") }
    fn deposit_pin(&self, c: Coin) -> String { format!("dep-{c:?}") }
    fn log(&self, line: String) { self.log.borrow_mut().push(line) }
}

fn market(mid: f64) -> Option<Market> { Some(Market { bid: mid * 0.997, ask: mid * 1.003, mid, takes: 99 * X, gives: 99 * X, floor: mid * 0.985, cap: mid * 1.015, buy_most: u64::MAX, sell_most: u64::MAX }) }
fn heavy(dir: Dir) -> Wallets {
    match dir {
        Dir::XbtToBtc => Wallets { xbt: 6 * X, xbt_free: 6 * X, btc: 0, btc_free: 0 },
        Dir::BtcToXbt => Wallets { xbt: 0, xbt_free: 0, btc: 1_680_000, btc_free: 1_680_000 },
    }
}

/// One round of the service: the state from disk, a step, and the state back to disk. A crash
/// anywhere leaves what was on disk. Returns a finished batch.
fn round(w: &World, wal: Wallets, m: Option<Market>, go: bool, now: u64) -> Option<Done> {
    let s = w.disk.borrow().clone();
    catch_unwind(AssertUnwindSafe(|| {
        // Past the first small trial batches (tested on their own): full-size batches.
        let cfg = Cfg { first_xbt_to_btc: false, first_btc_to_xbt: false, ..Cfg::default() };
        let (next, done) = step(s, w, w, wal, m, 0, go, now, &cfg);
        w.save(&next).ok()?;
        done
    })).unwrap_or(None)
}

/// Rounds until a batch that began is over (or on hold, or 400 rounds have passed).
fn run(w: &World, dir: Dir) -> (Vec<Done>, u64) {
    let (mut done, mut now) = (Vec::new(), 1_000);
    for _ in 0..400 {
        now += 90;
        done.extend(round(w, heavy(dir), market(MID), true, now));
        w.tick();
        let idle = *w.disk.borrow() == State::Idle;
        if idle && !w.deposits.borrow().is_empty() || matches!(*w.disk.borrow(), State::Hold { .. }) { break; }
    }
    (done, now)
}

#[test]
fn the_plan_moves_the_heavy_side_back_to_half_within_its_limits() {
    let cfg = Cfg { first_xbt_to_btc: false, first_btc_to_xbt: false, ..Cfg::default() };
    let all_xbt = Wallets { xbt: 6 * X, xbt_free: 6 * X, btc: 0, btc_free: 0 };
    // All in XBT: half of it (3 XBT) should go; that is also the batch cap.
    assert_eq!(plan(all_xbt, MID, 0, &cfg), Some((Dir::XbtToBtc, 3 * X)));
    // Balanced, or only a little off: nothing.
    let even = Wallets { xbt: 3 * X, xbt_free: 3 * X, btc: 840_000, btc_free: 840_000 };
    assert_eq!(plan(even, MID, 0, &cfg), None);
    // 63/37 is inside the band (35% to 65%): nothing.
    let a_bit = Wallets { xbt: 38 * X / 10, xbt_free: 38 * X / 10, btc: 616_000, btc_free: 616_000 };
    assert_eq!(plan(a_bit, MID, 0, &cfg), None);
    // 67/33 is outside it: back to half, which is 1 XBT.
    let more = Wallets { xbt: 4 * X, xbt_free: 4 * X, btc: 560_000, btc_free: 560_000 };
    assert_eq!(plan(more, MID, 0, &cfg), Some((Dir::XbtToBtc, X)));
}

#[test]
fn the_plan_respects_free_coins_the_day_and_the_smallest_batch() {
    let cfg = Cfg { first_xbt_to_btc: false, first_btc_to_xbt: false, ..Cfg::default() };
    // BTC-heavy: 0.0168 BTC (= 6 XBT) and no XBT -> buy XBT with 3 XBT worth of BTC.
    let all_btc = Wallets { xbt: 0, xbt_free: 0, btc: 1_680_000, btc_free: 1_680_000 };
    assert_eq!(plan(all_btc, MID, 0, &cfg), Some((Dir::BtcToXbt, 840_000)));
    // Only what is free (not backing listings) may go; under the smallest batch: nothing.
    let tied = Wallets { xbt: 6 * X, xbt_free: 2 * X, btc: 0, btc_free: 0 };
    assert_eq!(plan(tied, MID, 0, &cfg), Some((Dir::XbtToBtc, 2 * X)));
    let tied = Wallets { xbt: 6 * X, xbt_free: X / 2, btc: 0, btc_free: 0 };
    assert_eq!(plan(tied, MID, 0, &cfg), None);
    // The day's cap.
    let w = Wallets { xbt: 6 * X, xbt_free: 6 * X, btc: 0, btc_free: 0 };
    assert_eq!(plan(w, MID, 8 * X, &cfg), Some((Dir::XbtToBtc, X)));
    assert_eq!(plan(w, MID, 9 * X, &cfg), None);
    assert_eq!(plan(w, f64::NAN, 0, &cfg), None);
}

#[test]
fn a_whole_batch_each_way_ends_with_everything_back_in_the_two_wallets() {
    for dir in [Dir::XbtToBtc, Dir::BtcToXbt] {
        let w = World::default();
        let (done, _) = run(&w, dir);
        assert_eq!(*w.disk.borrow(), State::Idle, "{:?}", w.log.borrow());
        assert_eq!(done.len(), 1);
        let (cost, value) = (done[0].cost_xbt(), done[0].b.xbt_value as i64);
        assert!(cost > 0 && cost < value / 30, "{dir:?}: cost {cost} of {value}");
        let left = *w.bal.borrow();
        assert!(left.xbt.available <= FEE_X * 2 && left.btc.available <= FEE_B * 2, "{left:?}");
    }
}

#[test]
fn a_crash_or_a_lost_answer_at_any_action_never_pays_twice_nor_loses_coins() {
    std::panic::set_hook(Box::new(|_| {})); // the crashes are the point
    let mut tried = 0;
    // Also in a market that never fills: there a forgotten order would stay on the book for good.
    for (dir, no_fill) in [(Dir::XbtToBtc, false), (Dir::BtcToXbt, false), (Dir::XbtToBtc, true), (Dir::BtcToXbt, true)] {
        let clean = World::default();
        clean.no_fill.set(no_fill);
        run(&clean, dir);
        for n in 1..=clean.writes.get() + 4 {
            for f in [Fault::CrashBefore, Fault::CrashAfter, Fault::LostDone, Fault::LostNotDone, Fault::Refused] {
                let w = World::default();
                w.no_fill.set(no_fill);
                w.fault.set(Some((n, f)));
                run(&w, dir);
                tried += 1;
                let at = format!("{dir:?}, never fills {no_fill}, action {n}, {f:?}: {:?}\n{}", w.disk.borrow(), w.log.borrow().join("\n"));
                if w.deposits.borrow().is_empty() { panic!("never started: {at}") }
                assert_eq!(w.deposits.borrow().len(), 1, "paid the exchange twice: {at}");
                assert_eq!(*w.disk.borrow(), State::Idle, "did not finish: {at}");
                // Every coin sent came home, but for fees and the spread.
                let value = |(x, b): (u64, u64)| x as f64 + b as f64 / MID;
                let (sent, back) = (value(w.out.get()), value(w.home.get()));
                assert!(back > sent * 0.96 && back < sent * 1.01, "sent {sent}, back {back}: {at}");
                let left = *w.bal.borrow();
                assert!(left.xbt.held + left.btc.held == 0 && left.xbt.available <= FEE_X * 2 && left.btc.available <= FEE_B * 2, "left there {left:?}: {at}");
            }
        }
    }
    let _ = std::panic::take_hook();
    assert!(tried > 60, "{tried}");
}

#[test]
fn coins_already_in_the_shared_account_are_never_touched() {
    for dir in [Dir::XbtToBtc, Dir::BtcToXbt] {
        let w = World::default();
        // His idle coins (with an open order of his, no batch starts at all: see below).
        let mikes = Balances { xbt: Holding { available: 7 * X, held: 0 }, btc: Holding { available: 5_000_000, held: 0 } };
        *w.bal.borrow_mut() = mikes;
        run(&w, dir);
        assert_eq!(*w.disk.borrow(), State::Idle);
        assert_eq!(w.deposits.borrow().len(), 1, "a batch ran");
        let b = *w.bal.borrow();
        assert!(b.xbt.available >= mikes.xbt.available && b.btc.available >= mikes.btc.available, "{dir:?}: {b:?}");
        assert_eq!((b.xbt.held, b.btc.held), (mikes.xbt.held, mikes.btc.held));
    }
}

#[test]
fn a_withdrawal_that_keeps_being_refused_ends_on_hold_and_goes_on_after_resume() {
    let w = World::default();
    w.no_withdraw.set(true);
    let (_, now) = run(&w, Dir::XbtToBtc);
    let s = w.disk.borrow().clone();
    assert!(matches!(&s, State::Hold { why, .. } if why.contains("address not allowed")), "{s:?}");
    assert!(now < 1_000 + 12 * 3600, "within hours: {now}");
    // It stays there by itself; once a person has put it right, it finishes.
    round(&w, heavy(Dir::XbtToBtc), market(MID), true, now + 90);
    assert!(matches!(*w.disk.borrow(), State::Hold { .. }));
    w.no_withdraw.set(false);
    let resumed = w.disk.borrow().clone().resume(now);
    *w.disk.borrow_mut() = resumed;
    run(&w, Dir::XbtToBtc);
    assert_eq!(*w.disk.borrow(), State::Idle, "{:?}", w.log.borrow());
    assert_eq!(w.deposits.borrow().len(), 1);
}

#[test]
fn pausing_or_losing_the_price_brings_the_coins_home() {
    for (go, m) in [(false, market(MID)), (false, None), (true, None)] {
        let w = World::default();
        w.no_fill.set(true);
        let wal = heavy(Dir::XbtToBtc);
        let mut now = 1_000;
        for _ in 0..4 { now += 90; round(&w, wal, market(MID), true, now); w.tick(); }
        assert!(matches!(*w.disk.borrow(), State::Trading { order: Some(_), .. }), "{:?}", w.disk.borrow());
        let placed = w.orders.borrow().len();
        for _ in 0..300 {
            now += 90;
            round(&w, wal, m, go, now);
            w.tick();
            if *w.disk.borrow() == State::Idle { break; }
        }
        assert_eq!(*w.disk.borrow(), State::Idle, "go {go}, price {}: {:?}", m.is_some(), w.log.borrow());
        assert_eq!(w.orders.borrow().len(), placed, "no new order");
        assert!(w.home.get().0 > 29 * X / 10, "the unsold XBT came home");
    }
}

#[test]
fn orders_step_towards_the_market_but_never_past_the_floor_and_a_runaway_ends_the_batch() {
    let w = World::default();
    w.no_fill.set(true);
    let (mut now, mut mid) = (1_000, MID);
    for n in 0..60 {
        now += 300;
        round(&w, heavy(Dir::XbtToBtc), market(mid), true, now);
        w.tick();
        if n > 4 { mid *= 0.998; }
        if *w.disk.borrow() == State::Idle { break; }
    }
    assert_eq!(*w.disk.borrow(), State::Idle);
    let prices: Vec<f64> = w.orders.borrow().iter().map(|o| o.price).collect();
    assert!(prices.len() >= 3 && prices.windows(2).all(|p| p[1] <= p[0]), "{prices:?}");
    assert!(prices.iter().all(|p| *p >= MID * 0.985 - 1e-12), "{prices:?}");
    assert!(w.home.get().0 > 29 * X / 10);
}

#[test]
fn a_wrong_deposit_address_or_a_deposit_never_credited_stops_for_a_person() {
    let w = World::default();
    w.bad_pin.set(true);
    run(&w, Dir::XbtToBtc);
    assert!(matches!(&*w.disk.borrow(), State::Hold { why, .. } if why.contains("attacker")));
    assert!(w.deposits.borrow().is_empty(), "nothing was paid");
    let w = World::default();
    w.no_credit.set(true);
    run(&w, Dir::XbtToBtc);
    let s = w.disk.borrow().clone();
    assert!(matches!(&s, State::Hold { why, .. } if why.contains("not credited")), "{s:?}");
    assert_eq!(s.coins().len(), 1, "the payment's coins stay spoken for");
    assert_eq!(w.deposits.borrow().len(), 1);
}

#[test]
fn nothing_is_sent_that_the_book_could_not_trade_near_the_market() {
    for (dir, takes, gives, sent) in [(Dir::BtcToXbt, 99 * X, X / 100, None), (Dir::XbtToBtc, X / 100, 99 * X, None), (Dir::XbtToBtc, 2 * X, 0, Some((2 * X, 0))), (Dir::BtcToXbt, 0, 2 * X, Some((0, 560_000)))] {
        let w = World::default();
        let m = Some(Market { takes, gives, ..market(MID).unwrap() });
        round(&w, heavy(dir), m, true, 1_000);
        assert_eq!(w.out.get(), sent.unwrap_or((0, 0)), "{dir:?} {takes} {gives}");
    }
}

#[test]
fn a_position_is_undone_only_as_far_as_its_own_price_covers_against_the_real_book() {
    use lazswap_bot::price::Level;
    let cfg = Cfg::default();
    let near_buy = (MID * 1.015, u64::MAX);
    // The reviewer's book: 0.1 XBT near the mid, the rest at +1.8% and +5.4%.
    let asks = vec![Level { price: MID * 1.001, qty: X / 10 }, Level { price: MID * 1.018, qty: X }, Level { price: MID * 1.054, qty: 3 * X }];
    // Nothing sold: near the market, any amount.
    assert_eq!(undo(MID, &[], 0, &asks, true, 0.01, 0.06, &cfg), near_buy);
    // 2 XBT sold at +8%: bought back across the book, as far as the average stays under +8% less 1%.
    let sold = [(2 * X, (2.0 * X as f64 * MID * 1.08) as u64)];
    let (cap, most) = undo(MID, &sold, 2 * X, &asks, true, 0.01, 0.06, &cfg);
    assert_eq!(cap, MID * 1.054, "the limit reaches the level the refill needs");
    assert_eq!(most, 2 * X, "all of it: average (0.1 x 0.1% + 1 x 1.8% + 0.9 x 5.4%) is under 6.9%");
    // Sold at +4%: only the levels that are themselves under +3% (deep review, 2026-12-05). The
    // limit is the worst of them, so a book that has thinned by the time the deposit is credited
    // cannot fill the batch above its own break-even.
    let sold = [(2 * X, (2.0 * X as f64 * MID * 1.04) as u64)];
    let (cap, most) = undo(MID, &sold, 2 * X, &asks, true, 0.01, 0.06, &cfg);
    assert_eq!((cap, most), (MID * 1.018, X + X / 10), "the +5.4% level is left alone");
    assert!(cap <= MID * 1.04 * 0.99, "the limit itself is within break-even");
    // Never past the band, and nothing beyond what is open.
    assert_eq!(undo(MID, &[(2 * X, (2.0 * X as f64 * MID * 1.20) as u64)], 2 * X, &asks, true, 0.01, 0.05, &cfg).0, MID * 1.018);
    assert_eq!(undo(MID, &[(2 * X, (2.0 * X as f64 * MID * 1.20) as u64)], X / 2, &asks, true, 0.01, 0.06, &cfg), (MID * 1.015, 0), "a position under a batch waits; it is never undone at today's price");
    // The other way: XBT bought at -8% is sold back down the bids no lower than that covers.
    let bids = vec![Level { price: MID * 0.999, qty: X / 10 }, Level { price: MID * 0.95, qty: 5 * X }];
    let bought = [(2 * X, (2.0 * X as f64 * MID * 0.92) as u64)];
    assert_eq!(undo(MID, &bought, 2 * X, &bids, false, 0.01, 0.06, &cfg), (MID * 0.95, 2 * X));
}

#[test]
fn a_market_that_has_moved_past_the_sales_is_not_refilled_and_its_loss_counts() {
    use lazswap_bot::price::Level;
    let cfg = Cfg::default();
    // The reviewer's case: 2 XBT sold at +8%, then the book is at +20%.
    let sold = [(2 * X, (2.0 * X as f64 * MID * 1.08) as u64)];
    let moved = MID * 1.20;
    let asks = vec![Level { price: moved * 1.001, qty: 10 * X }];
    assert_eq!(undo(moved, &sold, 2 * X, &asks, true, 0.01, 0.06, &cfg).1, 0, "no batch at the new mid");
    // A batch with that size does not start.
    let w = World::default();
    let mut m = market(moved).unwrap();
    m.buy_most = 0;
    round(&w, heavy(Dir::BtcToXbt), Some(m), true, 1_000);
    assert!(w.deposits.borrow().is_empty());
    // The loss is counted now: 2 XBT bought back at +20% for what was sold at +8%.
    let loss = open_loss(&sold, 2 * X, true, moved);
    let want = 2.0 * X as f64 * (1.0 - 1.08 / 1.20);
    assert!((loss as f64 - want).abs() < 2.0, "{loss} vs {want}");
    // Enough of it pauses: 0.5 XBT.
    use lazswap_bot::limits::{allowed, Limits, Trade, Verdict};
    let paused = |l: u64| matches!(allowed(0, &[Trade { time: 10, xbt: 0, pnl_xbt: -(l as i64) }], u64::MAX, 0, &[], 10, &Limits::default()), Verdict::Pause(_));
    assert!(!paused(loss));
    let big = [(6 * X, (6.0 * X as f64 * MID * 1.08) as u64)];
    assert!(paused(open_loss(&big, 6 * X, true, moved)), "6 XBT sold into a 20% move pauses the bot");
    // A move the bot's way is no loss; nothing open, nothing to count.
    assert_eq!(open_loss(&sold, 2 * X, true, MID), 0);
    assert_eq!(open_loss(&[], 0, true, moved), 0);
    // Bought XBT the other way.
    let bought = [(2 * X, (2.0 * X as f64 * MID * 0.92) as u64)];
    assert!(open_loss(&bought, 2 * X, false, MID * 0.80) > 0);
    assert_eq!(open_loss(&bought, 2 * X, false, MID), 0);
}

#[test]
fn a_batch_reaches_the_dear_levels_only_when_undoing_and_pays_the_listed_price_at_most() {
    // After the bot sold XBT dear, a batch may take the asks up to the cap, as a taker at the end.
    let w = World::default();
    let mut m = market(MID).unwrap();
    m.cap = MID * 1.054;
    m.buy_most = 2 * X;
    m.gives = 3 * X;
    w.no_fill.set(true);
    let mut now = 1_000;
    for _ in 0..12 { now += 700; round(&w, heavy(Dir::BtcToXbt), Some(m), true, now); w.tick(); }
    let prices: Vec<f64> = w.orders.borrow().iter().map(|o| o.price).collect();
    assert!(prices.iter().any(|p| (*p - MID * 1.054).abs() < 1e-12), "reaches the cap: {prices:?}");
    assert!(prices.iter().all(|p| *p <= MID * 1.054 + 1e-12));
    assert!(w.out.get().1 <= (2.0 * X as f64 * MID) as u64 + 1, "no more BTC sent than buys back what was sold: {:?}", w.out.get());
}

#[test]
fn no_batch_starts_while_the_account_has_open_orders_and_its_payment_fee_is_booked() {
    let w = World::default();
    w.bal.borrow_mut().btc.held = 1;
    round(&w, heavy(Dir::XbtToBtc), market(MID), true, 1_000);
    assert!(w.deposits.borrow().is_empty(), "Mike's order could fill and look like the batch's proceeds");
    let w = World::default();
    let (done, _) = run(&w, Dir::XbtToBtc);
    assert_eq!(done[0].b.fee, 300);
    let without = Done { b: Batch { fee: 0, ..done[0].b.clone() }, ..done[0].clone() };
    assert_eq!(done[0].cost_xbt() - without.cost_xbt(), 300, "the payment's fee is part of the cost");
}

#[test]
fn the_first_batch_each_way_is_a_small_trial() {
    let cfg = Cfg::default();
    let all_xbt = Wallets { xbt: 6 * X, xbt_free: 6 * X, btc: 0, btc_free: 0 };
    let all_btc = Wallets { xbt: 0, xbt_free: 0, btc: 1_680_000, btc_free: 1_680_000 };
    assert_eq!(plan(all_xbt, MID, 0, &cfg), Some((Dir::XbtToBtc, X)));
    assert_eq!(plan(all_btc, MID, 0, &cfg), Some((Dir::BtcToXbt, 280_000)));
    // Once one has finished that way, full batches that way; the other way still a trial.
    let cfg = Cfg { first_xbt_to_btc: false, ..cfg };
    assert_eq!(plan(all_xbt, MID, 0, &cfg), Some((Dir::XbtToBtc, 3 * X)));
    assert_eq!(plan(all_btc, MID, 0, &cfg), Some((Dir::BtcToXbt, 280_000)));
}

#[test]
fn nothing_starts_while_paused_or_without_a_price() {
    let w = World::default();
    round(&w, heavy(Dir::XbtToBtc), market(MID), false, 1_000);
    round(&w, heavy(Dir::XbtToBtc), None, true, 1_000);
    assert_eq!(*w.disk.borrow(), State::Idle);
    assert!(w.deposits.borrow().is_empty());
}

#[test]
fn amounts_are_parsed_and_written_exactly() {
    assert_eq!(parse_sats("0.00123400"), Some(123_400));
    assert_eq!(parse_sats("3"), Some(3 * SATS));
    assert_eq!(parse_sats("0.1"), Some(10_000_000));
    assert_eq!(parse_sats("1.123456789"), None, "finer than a satoshi");
    assert_eq!(parse_sats("1.1234567800"), Some(112_345_678));
    assert_eq!(parse_sats("-1"), None);
    assert_eq!(parse_sats("1e-5"), None);
    assert_eq!(coins_text(299_999_999, 4), "2.9999");
    assert_eq!(coins_text(123_400, 8), "0.00123400");
    assert_eq!(coins_text(3 * SATS, 4), "3.0000");
}

#[test]
fn listings_of_one_side_draw_on_the_same_book_in_turn() {
    use lazswap_bot::price::{after, depth, walk, Level};
    // Asks: 1 XBT at 0.00281, 1 at 0.00283, 2 at 0.00285 (all within 2% of mid 0.0028).
    let asks = vec![Level { price: 0.00281, qty: X }, Level { price: 0.00283, qty: X }, Level { price: 0.00285, qty: 2 * X }];
    // The first listing (0.5 XBT) is priced off the best level.
    assert_eq!(walk(&asks, X / 2, MID, 0.02, false).unwrap(), X as f64 / 2.0 * 0.00281);
    // The second (1 XBT) off what the first leaves: half at 0.00281, half at 0.00283.
    let left = after(&asks, X / 2);
    assert_eq!(walk(&left, X, MID, 0.02, false).unwrap(), X as f64 / 2.0 * 0.00281 + X as f64 / 2.0 * 0.00283);
    // The third (1.5 XBT) off what both leave.
    let left = after(&asks, X / 2 + X);
    assert_eq!(depth(&left, MID, 0.02, false), 5 * X / 2);
    assert!(walk(&left, 3 * X / 2, MID, 0.02, false).is_ok());
    // A fourth of 2 XBT would need 5 XBT of depth in all; the book holds 4: it is not listed.
    let left = after(&asks, 3 * X);
    assert!(walk(&left, 2 * X, MID, 0.02, false).is_err());
    assert!(after(&asks, 10 * X).is_empty());
}


#[test]
fn a_cancelled_unfilled_order_steps_the_price_even_when_the_exchange_says_nothing_remains() {
    // Live, 2026-12-04: NonKYC reported three cancelled, unfilled 3 XBT sells with
    // remainQuantity 0; the batch stayed at stage 0, above the asks, and never sold.
    let w = World::default();
    w.cancel_shows_nothing_left.set(true);
    w.sell_fills_at_most.set(Some(MID * 0.997)); // buyers only at the bid
    let (done, _) = run(&w, Dir::XbtToBtc);
    let stages: Vec<String> = w.log.borrow().iter().filter(|l| l.contains("(stage ")).cloned().collect();
    assert!(stages.iter().any(|l| l.contains("(stage 2")), "reaches the bid: {stages:?}");
    assert!(done.iter().any(|d| d.got_btc > 0), "and sells: {:?}", w.log.borrow());
}

#[test]
fn a_batch_that_traded_nothing_holds_the_next_for_six_hours_either_way() {
    use lazswap_bot::rebalance::{traded, waits_until, Dir, PAUSE_AFTER_NOTHING};
    // Selling XBT, came home untraded: its own XBT back less the withdrawal fee, no BTC (review 48).
    assert!(!traded(Dir::XbtToBtc, 299_250_000, 0));
    assert!(traded(Dir::XbtToBtc, 0, 900_000));
    assert!(traded(Dir::XbtToBtc, 100_000_000, 400_000), "partly traded is traded");
    // Buying XBT, came home untraded: its own BTC back, no XBT.
    assert!(!traded(Dir::BtcToXbt, 0, 2_990_000));
    assert!(traded(Dir::BtcToXbt, 100_000_000, 0));
    // The pause: six hours from the end of a batch less than half traded, in either direction;
    // none after one that mostly traded, an old record without the share, or no batch at all.
    let start = 1_000_000;
    assert_eq!(waits_until(Some((Some(0.0), start)), start + 60), Some(start + PAUSE_AFTER_NOTHING));
    assert_eq!(waits_until(Some((Some(0.0), start)), start + PAUSE_AFTER_NOTHING - 1), Some(start + PAUSE_AFTER_NOTHING));
    assert_eq!(waits_until(Some((Some(0.0), start)), start + PAUSE_AFTER_NOTHING), None);
    assert_eq!(waits_until(Some((Some(0.3), start)), start + 60), Some(start + PAUSE_AFTER_NOTHING), "a tenth or a third traded is still followed by the pause");
    assert_eq!(waits_until(Some((Some(0.5), start)), start + 60), None);
    assert_eq!(waits_until(Some((Some(1.0), start)), start + 60), None);
    assert_eq!(waits_until(Some((None, start)), start + 60), None);
    // The share: of the coin sent, what did not come back.
    use lazswap_bot::rebalance::traded_share;
    assert_eq!(traded_share(Dir::XbtToBtc, 300_000_000, 299_250_000, 0), 0.0, "home untraded");
    assert!((traded_share(Dir::XbtToBtc, 300_000_000, 200_000_000, 300_000) - 1.0 / 3.0).abs() < 1e-9);
    assert_eq!(traded_share(Dir::XbtToBtc, 300_000_000, 0, 900_000), 1.0);
    assert!((traded_share(Dir::BtcToXbt, 1_000_000, 80_000_000, 750_000) - 0.25).abs() < 1e-9);
    assert_eq!(waits_until(None, start), None);
}

#[test]
fn only_an_idle_rebalancer_lets_the_loss_pause_count_by_inventory() {
    use lazswap_bot::rebalance::{Ask, Base, Batch, Dir, State};
    let b = |dir: Dir| Batch { kind: Kind::Deposit, want_xbt: None, id: "b".into(), dir, sats: 300_000_000, xbt_value: 300_000_000, mid: 0.003, limit: 0.0, fee: 0, base: Base::default(), started: 1 };
    let ask = |xbt: bool| Ask { xbt, sats: 1, at: 2, id: None, before: vec![], got: None, txid: None };
    let tx = bitcoin::Transaction { version: bitcoin::transaction::Version::TWO, lock_time: bitcoin::absolute::LockTime::ZERO, input: vec![], output: vec![] };
    assert!(State::Idle.all_home());
    for dir in [Dir::XbtToBtc, Dir::BtcToXbt] {
        assert!(!State::Depositing { b: b(dir), tx: tx.clone() }.all_home());
        assert!(!State::Trading { b: b(dir), at: 3, stage: 1, seq: 0, order: None, ending: false }.all_home());
        assert!(!State::Settling { b: b(dir), at: 3, asks: vec![] }.all_home());
        assert!(!State::Settling { b: b(dir), at: 3, asks: vec![ask(true)] }.all_home(), "one withdrawal asked for, the rest perhaps still at the exchange");
        assert!(!State::Settling { b: b(dir), at: 3, asks: vec![ask(true), ask(false)] }.all_home());
    }
    assert!(!State::Hold { why: "x".into(), at: 3, was: Box::new(State::Idle) }.all_home());
    // The scoreboard reads a batch's withdrawals and their transactions, held or not (review 69).
    let named = Ask { txid: Some("ab".into()), sats: 7, ..ask(true) };
    let coming = State::Settling { b: b(Dir::BtcToXbt), at: 3, asks: vec![named, ask(false)] };
    assert_eq!(coming.withdrawals(), vec![(true, 7, Some("ab"), false), (false, 1, None, false)]);
    assert_eq!(State::Hold { why: "x".into(), at: 3, was: Box::new(coming) }.withdrawals().len(), 2);
    assert!(State::Trading { b: b(Dir::BtcToXbt), at: 3, stage: 1, seq: 0, order: None, ending: false }.withdrawals().is_empty());
    // One the chain showed paid before its transaction was kept (an older record) says so.
    let legacy = State::Settling { b: b(Dir::BtcToXbt), at: 3, asks: vec![Ask { got: Some(5), ..ask(true) }] };
    assert_eq!(legacy.withdrawals(), vec![(true, 1, None, true)]);
    // And the payment on its way to the exchange, held or not; no other state has one.
    let going = State::Depositing { b: b(Dir::XbtToBtc), tx: tx.clone() };
    assert!(going.deposit().is_some() && legacy.deposit().is_none() && State::Idle.deposit().is_none());
    assert!(State::Hold { why: "x".into(), at: 3, was: Box::new(going) }.deposit().is_some());
    // A record written before the transaction was kept still reads.
    let old: Ask = serde_json::from_str(r#"{"xbt":true,"sats":1,"at":2,"id":null,"before":[],"got":null}"#).unwrap();
    assert_eq!(old.txid, None);
}

#[test]
fn coins_the_batch_did_not_send_are_never_traded_or_withdrawn() {
    // Deep review, 2026-12-05: the account is the owner's too. A deposit of theirs while the batch's
    // own is still on its way must not be taken for it and sold.
    let w = World::default();
    w.no_credit.set(true);
    let wal = heavy(Dir::XbtToBtc);
    let mut now = 1_000;
    now += 90;
    round(&w, wal, market(MID), true, now);
    let State::Depositing { b, .. } = w.disk.borrow().clone() else { panic!("{:?}", w.disk.borrow()) };
    // The owner's 5 XBT arrive; the batch sent less.
    assert!(b.sats < 5 * X);
    w.bal.borrow_mut().xbt.available += 5 * X;
    now += 90;
    round(&w, wal, market(MID), true, now);
    assert!(matches!(*w.disk.borrow(), State::Hold { .. }), "{:?}", w.disk.borrow());
    assert!(w.orders.borrow().is_empty() && w.paid.borrow().is_empty(), "nothing sold, nothing withdrawn");

    // The same while trading: the batch's deposit is in, an order rests, then more XBT appears.
    let w = World::default();
    w.no_fill.set(true);
    let mut now = 1_000;
    for _ in 0..4 { now += 90; round(&w, wal, market(MID), true, now); w.tick(); }
    assert!(matches!(*w.disk.borrow(), State::Trading { order: Some(_), .. }));
    let placed = w.orders.borrow().len();
    w.bal.borrow_mut().xbt.available += 5 * X;
    for _ in 0..12 { now += 90; round(&w, wal, market(MID), true, now); w.tick(); }
    assert!(matches!(*w.disk.borrow(), State::Hold { .. }), "{:?}", w.log.borrow());
    assert!(w.orders.borrow().len() <= placed + 1 && w.paid.borrow().is_empty());
    assert!(w.orders.borrow().iter().all(|o| o.xbt <= b.sats), "no order is ever larger than the batch");

    // Proceeds no trade of the batch could explain (an order of the owner's filled): held too.
    let b = Batch { sats: 3 * X, mid: MID, dir: Dir::XbtToBtc, ..b };
    let mut bal = Balances::default();
    bal.btc.available = (3.0 * X as f64 * MID * 1.2) as u64;
    assert!(stranger(&b, &bal).is_none(), "its own proceeds, even at a good price");
    bal.btc.available = (3.0 * X as f64 * MID * 1.3) as u64;
    assert!(stranger(&b, &bal).is_some());
}

#[test]
fn an_order_does_not_rest_on_the_book_while_the_batch_is_on_hold() {
    // Deep review: after a long outage the batch went to hold with its order still live.
    let w = World::default();
    w.no_fill.set(true);
    let wal = heavy(Dir::XbtToBtc);
    let mut now = 1_000;
    for _ in 0..4 { now += 90; round(&w, wal, market(MID), true, now); w.tick(); }
    assert!(w.orders.borrow().iter().any(|o| !o.closed), "an order rests");
    // Eleven hours with the bot off.
    now += 11 * 3600;
    round(&w, wal, market(MID * 1.2), true, now);
    assert!(matches!(*w.disk.borrow(), State::Hold { .. }), "{:?}", w.disk.borrow());
    assert!(w.orders.borrow().iter().all(|o| o.closed), "cancelled on the way to hold");
}

#[test]
fn with_a_btc_float_the_rebalancer_brings_btc_back_to_it() {
    use lazswap_bot::rebalance::{plan, Cfg, Dir, Wallets};
    let cfg = Cfg { btc_float: Some(2_000_000), first_xbt_to_btc: false, first_btc_to_xbt: false, ..Cfg::default() };
    let w = |xbt: u64, btc: u64| Wallets { xbt, xbt_free: xbt, btc, btc_free: btc };
    let mid = 0.003;
    // 0.0488 BTC, well over 1.5x the float: buy XBT with the excess, a batch at most.
    let (dir, sats) = plan(w(14 * SATS, 4_880_000), mid, 0, &cfg).unwrap();
    assert_eq!(dir, Dir::BtcToXbt);
    assert!(sats > 0 && sats <= 2_880_000, "{sats}");
    // Within half to 1.5x the float: nothing, whatever the XBT side holds.
    assert!(plan(w(30 * SATS, 2_900_000), mid, 0, &cfg).is_none());
    assert!(plan(w(30 * SATS, 1_100_000), mid, 0, &cfg).is_none());
    // Under half the float: sell XBT for the shortfall.
    let (dir, sats) = plan(w(30 * SATS, 400_000), mid, 0, &cfg).unwrap();
    assert_eq!(dir, Dir::XbtToBtc);
    assert!(sats >= SATS && sats <= ((1_600_000.0 / mid) as u64).max(SATS) + 1, "{sats}");
}

#[test]
fn a_batch_on_the_exchange_is_a_deal_at_its_own_price_and_the_open_amount_is_priced_from_one_list() {
    use lazswap_bot::rebalance::{batch_deal, open_price};
    // Review 62 (Kimi, 2026-12-06). A recorded batch: what it brought in or took.
    assert_eq!(batch_deal(100_000_000, 0, Some(300_000), None), Some((true, 100_000_000, 300_000)));
    assert_eq!(batch_deal(0, 99_880_000, Some(340_000), Some((1, 0.5))), Some((false, 99_880_000, 340_000)));
    // An older one, from its ledger entry: a sale brought (sold - cost) at the mid, a purchase took
    // (bought + cost) at the mid.
    assert_eq!(batch_deal(100_000_000, 0, None, Some((2_000_000, 0.003))), Some((true, 100_000_000, 294_000)));
    assert_eq!(batch_deal(0, 100_000_000, None, Some((2_000_000, 0.003))), Some((false, 100_000_000, 306_000)));
    // A cost above the sale (a batch that came home mostly untraded): a sale for nothing, never a negative.
    assert_eq!(batch_deal(750_000, 0, None, Some((900_000, 0.003))), Some((true, 750_000, 0)));
    // Nothing traded, or nothing known of its price: no deal.
    assert_eq!(batch_deal(0, 0, Some(5), None), None);
    assert_eq!(batch_deal(100_000_000, 0, None, None), None);
    assert_eq!(batch_deal(100_000_000, 0, None, Some((0, f64::NAN))), None);

    // A swap sale at 0.0035 fully bought back, then a sale on the exchange at 0.0030, newest first:
    // the open 1 XBT is the exchange's, at its price, not the swap's.
    let sales = [(100_000_000u64, 300_000u64), (100_000_000, 350_000)];
    let (xbt, btc) = open_price(&sales, 100_000_000).unwrap();
    assert_eq!((xbt, btc), (100_000_000, 300_000.0));
    // More open than the deals account for: only what they cover is priced, and the caller sees
    // that it is less than the open amount (no wrap, no panic).
    let (xbt, btc) = open_price(&sales, 500_000_000).unwrap();
    assert_eq!((xbt, btc), (200_000_000, 650_000.0));
    assert!(open_price(&[], 100_000_000).is_none());
}

#[test]
fn an_open_position_with_no_priced_deal_undoes_nothing_and_a_sale_counts_its_payment_fee() {
    use lazswap_bot::price::Level;
    use lazswap_bot::rebalance::{batch_deal, batch_sold, open_price};
    // Review 66 (Kimi, 2026-12-06). Open, and no deal of known price: size 0 on either side.
    let asks = [Level { price: MID * 1.001, qty: 10 * X }];
    let bids = [Level { price: MID * 0.999, qty: 10 * X }];
    assert_eq!(undo(MID, &[], X, &asks, true, 0.01, 0.03, &Cfg::default()).1, 0);
    assert_eq!(undo(MID, &[], X, &bids, false, 0.01, 0.03, &Cfg::default()).1, 0);
    // Nothing open: "any amount", which the caller turns into none on the exchange.
    assert_eq!(undo(MID, &[], 0, &asks, true, 0.01, 0.03, &Cfg::default()).1, u64::MAX);
    // A sale that traded in part: 1 XBT sent with a 2,000 sat fee, 0.4 came back, 0.0017 BTC came.
    let sold = batch_sold(X, 2_000, 40_000_000, true);
    assert_eq!(sold, 60_002_000, "the payment's fee is XBT given too");
    assert_eq!(batch_sold(X, 2_000, 99_990_000, false), 0);
    let (is_sale, x, b) = batch_deal(sold, 0, Some(170_000), None).unwrap();
    assert!(is_sale);
    // Its price as a deal is what came over all that left, fee included: a little lower, so a
    // buy-back has the fee to recover too.
    let (xbt, btc) = open_price(&[(x, b)], x).unwrap();
    assert!(btc / (xbt as f64) < 170_000.0 / 60_000_000.0);
}

// ---- The float at the exchange: hedges, top-ups and drains (Mike, 2026-12-06) ----

const OWNER_BTC: u64 = 500_000;
const OWNER_XBT: u64 = 2 * X;
const TARGET: (u64, u64) = (X, 1_200_000);

/// A round as `rebalance_round` runs it: the float's books move once per batch, by name, around
/// the step. The books are a second file on the bot's disk: a crash in the step leaves them as
/// they were written.
#[allow(clippy::too_many_arguments)]
fn hround(w: &World, float: &RefCell<Float>, target: (u64, u64), buy: u64, sell: u64, wal: Wallets, go: bool, now: u64) -> Option<Done> {
    let s = w.disk.borrow().clone();
    if let Some(b) = s.batch() {
        float.borrow_mut().take(b);
    }
    let pair = float.borrow().pair();
    // What was booked before the state was saved stays booked through a crash at the save, as the
    // bot's own records do (they are written under the batch's name first).
    let booked: RefCell<Option<Done>> = RefCell::new(None);
    let _ = catch_unwind(AssertUnwindSafe(|| {
        let cfg = Cfg { first_xbt_to_btc: false, first_btc_to_xbt: false, btc_float: Some(2_000_000), hedge: Some(Hedge { float: pair, target, buy, sell }), ..Cfg::default() };
        let (next, done) = step(s, w, w, wal, market(MID), 0, go, now, &cfg);
        if let Some(b) = next.batch() {
            float.borrow_mut().take(b);
        }
        if let Some(d) = &done {
            float.borrow_mut().give(d);
        }
        *booked.borrow_mut() = done;
        let _ = w.save(&next);
    }));
    booked.into_inner()
}

/// The account as it stands with the owner's own coins and the bot's float on it.
fn with_float(float: (u64, u64)) -> (World, RefCell<Float>) {
    let w = World::default();
    {
        let mut b = w.bal.borrow_mut();
        b.xbt.available = OWNER_XBT + float.0;
        b.btc.available = OWNER_BTC + float.1;
    }
    (w, RefCell::new(Float { xbt: float.0, btc: float.1, applied: Vec::new() }))
}

/// The wallets of a bot that keeps its BTC float at home and has some to spare.
fn wallets() -> Wallets {
    Wallets { xbt: 10 * X, xbt_free: 10 * X, btc: 3_000_000, btc_free: 3_000_000 }
}

/// What the account holds beyond the owner's coins and the float's books: (XBT, BTC), signed.
fn beyond(w: &World, float: &RefCell<Float>) -> (i64, i64) {
    let (b, f) = (*w.bal.borrow(), float.borrow().pair());
    ((b.xbt.available + b.xbt.held) as i64 - (OWNER_XBT + f.0) as i64, (b.btc.available + b.btc.held) as i64 - (OWNER_BTC + f.1) as i64)
}

/// A sale of 1 XBT to buy back (`sale` true) or a purchase of 1 XBT to sell: rounds until the
/// hedge is done and the float is whole again, or 300 have passed. The position is hedged once.
fn hedge_run(w: &World, float: &RefCell<Float>, sale: bool) -> Vec<Done> {
    let (mut done, mut now) = (Vec::new(), 1_000);
    for _ in 0..300 {
        now += 90;
        let hedged = done.iter().any(|d: &Done| d.b.kind == Kind::Hedge && (d.got_xbt > 0 || d.got_btc > 0));
        let open = if hedged { 0 } else { X };
        if let Some(d) = hround(w, float, TARGET, if sale { open } else { 0 }, if sale { 0 } else { open }, wallets(), true, now) {
            // Booked under the batch's name: a second booking of the same batch replaces the first.
            done.retain(|x: &Done| x.b.id != d.b.id);
            done.push(d);
        }
        w.tick();
        let whole = float.borrow().xbt * 10 >= TARGET.0 * 9 && float.borrow().btc * 10 >= TARGET.1 * 9;
        if hedged && whole && *w.disk.borrow() == State::Idle || matches!(*w.disk.borrow(), State::Hold { .. }) {
            break;
        }
    }
    done
}

#[test]
fn a_finished_sale_is_bought_back_at_once_out_of_the_float_and_the_float_is_refilled_from_the_wallet() {
    let (w, float) = with_float(TARGET);
    // The first round: an order at once, with nothing sent to the exchange first.
    hround(&w, &float, TARGET, X, 0, wallets(), true, 1_000);
    assert!(matches!(*w.disk.borrow(), State::Trading { .. }), "{:?}", w.log.borrow());
    hround(&w, &float, TARGET, X, 0, wallets(), true, 1_001);
    assert_eq!(w.orders.borrow().len(), 1, "{:?}", w.log.borrow());
    assert!(w.deposits.borrow().is_empty());
    let (side, price, xbt) = { let o = &w.orders.borrow()[0]; (o.side, o.price, o.xbt) };
    assert_eq!(side, Side::Buy);
    // Its first order rests just inside the spread, under the mid, for exactly the XBT it set out
    // to buy: at that price its coins would buy more.
    assert!(price > MID * 0.997 && price < MID, "{price}");
    assert_eq!(xbt, X);
    // While it trades, its amount is out of the float's books.
    assert!(float.borrow().btc < TARGET.1 - 250_000);
    let done = hedge_run(&w, &float, true);
    assert_eq!(*w.disk.borrow(), State::Idle, "{:?}", w.log.borrow());
    let hedge = done.iter().find(|d| d.b.kind == Kind::Hedge).expect("a hedge");
    // The XBT came home; no BTC was withdrawn (what was not spent stays).
    assert!(hedge.got_xbt > 98 * X / 100 && hedge.got_btc == 0, "{hedge:?}");
    assert!(hedge.cost_xbt() > 0 && hedge.cost_xbt() < X as i64 / 30, "cost {}", hedge.cost_xbt());
    // Then the float was refilled by one payment from the wallet, which stays there.
    let top = done.iter().find(|d| d.b.kind == Kind::Topup).expect("a top-up");
    assert_eq!((top.got_xbt, top.got_btc, top.kept), (0, 0, top.b.sats));
    assert!((top.cost_xbt() - (top.b.fee as f64 / MID).round() as i64).abs() <= 1, "a top-up costs its mining fee only: {}", top.cost_xbt());
    assert_eq!(w.deposits.borrow().len(), 1);
    assert_eq!(float.borrow().pair(), TARGET, "whole again");
    // The account: the owner's coins and the float, to the sat in BTC; no XBT of the bot's left
    // but dust under a withdrawal's fee.
    let (x, b) = beyond(&w, &float);
    assert_eq!(b, 0);
    assert!((0..=2 * FEE_X as i64).contains(&x), "{x}");
}

#[test]
fn a_finished_purchase_is_sold_at_once_out_of_the_float() {
    let (w, float) = with_float(TARGET);
    let done = hedge_run(&w, &float, false);
    assert_eq!(*w.disk.borrow(), State::Idle, "{:?}", w.log.borrow());
    let hedge = done.iter().find(|d| d.b.kind == Kind::Hedge).expect("a hedge");
    assert_eq!(w.orders.borrow()[0].side, Side::Sell);
    assert!(w.orders.borrow()[0].price >= MID * 0.985 - 1e-12);
    assert!(hedge.got_btc > 270_000 && hedge.got_xbt == 0, "{hedge:?}");
    assert!(done.iter().any(|d| d.b.kind == Kind::Topup && d.b.dir == Dir::XbtToBtc));
    assert_eq!(float.borrow().pair(), TARGET);
    let (x, b) = beyond(&w, &float);
    assert_eq!(x, 0);
    assert!((0..=2 * FEE_B as i64).contains(&b), "{b}");
}

#[test]
fn nothing_is_hedged_that_is_too_small_unpriced_or_beyond_the_float_and_the_owners_coins_are_never_used() {
    // Too small a position: no order, nothing moves.
    let (w, float) = with_float(TARGET);
    hround(&w, &float, TARGET, X / 2, 0, wallets(), true, 1_000);
    assert_eq!(*w.disk.borrow(), State::Idle);
    assert!(w.orders.borrow().is_empty());
    // A position the bot's own prices do not cover (`undo` gives 0): nothing.
    let m = Market { buy_most: 0, sell_most: 0, ..market(MID).unwrap() };
    let cfg = Cfg { btc_float: Some(2_000_000), hedge: Some(Hedge { float: TARGET, target: TARGET, buy: X, sell: X }), ..Cfg::default() };
    let balanced = Wallets { xbt: 10 * X, xbt_free: 10 * X, btc: 2_000_000, btc_free: 2_000_000 };
    assert_eq!(step(State::Idle, &w, &w, balanced, Some(m), 0, true, 1_000, &cfg).0, State::Idle);
    // A sale larger than the float buys back only what the float pays for: with 0.004 BTC there
    // that is about 1.4 XBT at this price, and the owner's 0.005 BTC beside it is untouched.
    let small = (0, 400_000);
    let (w, float) = with_float(small);
    hround(&w, &float, small, 3 * X, 0, wallets(), true, 1_000);
    hround(&w, &float, small, 3 * X, 0, wallets(), true, 1_001);
    let b = *w.bal.borrow();
    assert_eq!(b.btc.available + b.btc.held, OWNER_BTC + 400_000);
    assert!(b.btc.available >= OWNER_BTC, "the owner's BTC is not in the order: {b:?}");
    assert!(w.orders.borrow()[0].xbt < 3 * X / 2);
    // A float too small for a whole batch (the fixed fees are priced over 1 XBT): no hedge.
    let (w, float) = with_float((0, 120_000));
    hround(&w, &float, (0, 120_000), 3 * X, 0, Wallets { btc: 2_000_000, btc_free: 2_000_000, ..wallets() }, true, 1_000);
    assert_eq!(*w.disk.borrow(), State::Idle);
    // Paused: no hedge starts.
    let (w, float) = with_float(TARGET);
    hround(&w, &float, TARGET, X, 0, wallets(), false, 1_000);
    assert_eq!(*w.disk.borrow(), State::Idle);
    // The books say more than the account holds: nothing starts, and a person is told.
    let (w, float) = with_float(TARGET);
    w.bal.borrow_mut().btc.available = 100_000;
    hround(&w, &float, TARGET, X, 0, wallets(), true, 1_000);
    assert!(matches!(&*w.disk.borrow(), State::Hold { why, .. } if why.contains("less than")), "{:?}", w.disk.borrow());
    assert_eq!(float.borrow().pair(), TARGET, "the books are as they were");
}

#[test]
fn a_hedge_that_does_not_fill_ends_with_the_float_whole_and_nothing_booked() {
    let (w, float) = with_float(TARGET);
    w.no_fill.set(true);
    let (mut done, mut now) = (Vec::new(), 1_000);
    for _ in 0..40 {
        now += 90;
        done.extend(hround(&w, &float, TARGET, X, 0, wallets(), true, now));
        w.tick();
        if !done.is_empty() { break; }
    }
    assert_eq!(done.len(), 1, "{:?}", w.log.borrow());
    assert!(now - 1_000 >= 1800 && now - 1_000 < 1800 + 900, "over after half an hour: {}", now - 1_000);
    assert_eq!((done[0].got_xbt, done[0].got_btc, done[0].kept), (0, 0, done[0].b.sats));
    assert_eq!(done[0].cost_xbt(), 0);
    assert_eq!(float.borrow().pair(), TARGET);
    assert_eq!(beyond(&w, &float), (0, 0));
    assert!(w.orders.borrow().iter().all(|o| o.closed), "no order left on the book");
    assert!(w.paid.borrow().is_empty() && w.deposits.borrow().is_empty());
}

#[test]
fn with_its_target_taken_away_the_float_comes_home_also_while_paused() {
    let (w, float) = with_float(TARGET);
    let (mut done, mut now) = (Vec::new(), 1_000);
    for _ in 0..80 {
        now += 90;
        done.extend(hround(&w, &float, (0, 0), 0, 0, wallets(), false, now));
        w.tick();
    }
    assert_eq!(*w.disk.borrow(), State::Idle, "{:?}", w.log.borrow());
    assert_eq!(done.len(), 2, "one drain of each coin: {done:?}");
    assert!(done.iter().all(|d| d.b.kind == Kind::Drain && d.kept == 0));
    assert_eq!(float.borrow().pair(), (0, 0));
    assert_eq!(w.home.get(), (TARGET.0 - FEE_X, TARGET.1 - FEE_B), "all of it, less the exchange's withdrawal fees");
    assert_eq!(beyond(&w, &float), (0, 0));
    assert!(w.orders.borrow().is_empty() && w.deposits.borrow().is_empty());
    // A top-up: none while paused; and never more than the target, from what the wallet has
    // beyond its own 0.02 BTC float.
    let (w, float) = with_float((0, 0));
    hround(&w, &float, TARGET, 0, 0, wallets(), false, 1_000);
    assert_eq!(*w.disk.borrow(), State::Idle);
    hround(&w, &float, TARGET, 0, 0, wallets(), true, 1_000);
    let now = w.disk.borrow().clone();
    match now {
        State::Depositing { b, .. } => assert_eq!((b.kind, b.dir, b.sats), (Kind::Topup, Dir::BtcToXbt, 1_000_000)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_crash_or_a_lost_answer_at_any_action_of_a_hedge_keeps_the_books_and_the_account_in_step() {
    std::panic::set_hook(Box::new(|i| { if std::env::var("SHOW").is_ok() && !i.to_string().contains("crash") { eprintln!("{i}") } }));
    let mut tried = 0;
    for sale in [true, false] {
        let (clean, float) = with_float(TARGET);
        hedge_run(&clean, &float, sale);
        assert!(clean.writes.get() > 5);
        for n in 1..=clean.writes.get() + 3 {
            for f in [Fault::CrashBefore, Fault::CrashAfter, Fault::LostDone, Fault::LostNotDone, Fault::Refused] {
                let (w, float) = with_float(TARGET);
                w.fault.set(Some((n, f)));
                let done = hedge_run(&w, &float, sale);
                tried += 1;
                let at = format!("sale {sale}, action {n}, {f:?}: {:?} float {:?}\n{}", w.disk.borrow(), float.borrow(), w.log.borrow().join("\n"));
                assert_eq!(*w.disk.borrow(), State::Idle, "did not finish: {at}");
                // Each batch is booked once.
                let mut ids: Vec<&str> = done.iter().map(|d| d.b.id.as_str()).collect();
                ids.sort();
                ids.dedup();
                assert_eq!(ids.len(), done.len(), "a batch finished twice: {at}");
                // The account holds the owner's coins, the float by its books, and at most dust.
                let (x, b) = beyond(&w, &float);
                assert!((0..=2 * FEE_X as i64).contains(&x) && (0..=2 * FEE_B as i64).contains(&b), "beyond the books: {x} XBT sats, {b} BTC sats: {at}");
                let left = *w.bal.borrow();
                assert_eq!(left.xbt.held + left.btc.held, 0, "{at}");
                assert!(float.borrow().xbt <= TARGET.0 && float.borrow().btc <= TARGET.1, "never more than the target: {at}");
                // Nothing lost: wallets, float and what is on its way add up, but for fees and spread.
                let value = |(x, b): (u64, u64)| x as f64 + b as f64 / MID;
                let before = value(TARGET);
                let after = value(float.borrow().pair()) + value(w.home.get()) - value(w.out.get());
                assert!(after > before - 0.04 * X as f64 && after < before + 0.01 * X as f64, "before {before}, after {after}: {at}");
            }
        }
    }
    let _ = std::panic::take_hook();
    assert!(tried > 80, "{tried}");
}

#[test]
fn while_a_batch_fetches_a_coin_no_listing_is_taken_to_rebalance_that_coin() {
    // Review 67 (Kimi): a finished sale leaves the XBT wallet short; a hedge is buying it back.
    let short = (3 * X, 500_000);
    assert_eq!(State::Idle.need_less_incoming(short), short);
    let (w, float) = with_float(TARGET);
    hround(&w, &float, TARGET, X, 0, wallets(), true, 1_000);
    let hedging = w.disk.borrow().clone();
    assert!(matches!(hedging.batch(), Some(b) if b.kind == Kind::Hedge && b.dir == Dir::BtcToXbt));
    assert_eq!(hedging.need_less_incoming(short), (0, 500_000), "no XBT is bought on the board for it as well");
    // Held, it is the same: its coins are still on their way.
    let held = State::Hold { why: "x".into(), at: 1, was: Box::new(hedging.clone()) };
    assert_eq!(held.need_less_incoming(short), (0, 500_000));
    // A batch selling XBT answers the BTC side; a top-up and a drain fetch nothing.
    let b = hedging.batch().unwrap().clone();
    let selling = State::Settling { b: Batch { dir: Dir::XbtToBtc, kind: Kind::Deposit, ..b.clone() }, at: 1, asks: Vec::new() };
    assert_eq!(selling.need_less_incoming(short), (3 * X, 0));
    for kind in [Kind::Topup, Kind::Drain] {
        let s = State::Settling { b: Batch { kind, ..b.clone() }, at: 1, asks: Vec::new() };
        assert_eq!(s.need_less_incoming(short), short);
    }
}

#[test]
fn a_hedge_rests_inside_the_spread_first_and_takes_at_its_limit_only_what_that_left() {
    // Mike, 2026-12-06: "Resting order first".
    let (w, float) = with_float(TARGET);
    // Sellers sit at the ask: a bid under the mid is not filled.
    w.buy_fills_at_least.set(Some(MID));
    let (mut done, mut now) = (Vec::new(), 1_000);
    for _ in 0..60 {
        now += 60;
        done.extend(hround(&w, &float, TARGET, if done.is_empty() { X } else { 0 }, 0, wallets(), true, now));
        w.tick();
        if done.iter().any(|d: &Done| d.b.kind == Kind::Hedge) { break; }
    }
    let hedge = done.iter().find(|d| d.b.kind == Kind::Hedge).expect("a hedge");
    let orders = w.orders.borrow();
    assert_eq!(orders.len(), 2, "{:?}", w.log.borrow());
    // The resting order: under the mid, not filled, off the book after five minutes.
    assert!(orders[0].price < MID && orders[0].closed && orders[0].filled == 0);
    // Then the limit: the bot's own price for the sale, never past it, and filled.
    assert!((orders[1].price - MID * 1.015).abs() < 1e-9, "{}", orders[1].price);
    assert_eq!(orders[1].filled, orders[1].xbt);
    assert!(orders[1].xbt <= X, "no more than it set out to buy");
    let log = w.log.borrow().join("\n");
    assert!(log.contains("stage 0") && log.contains("stage 3") && !log.contains("stage 1") && !log.contains("stage 2"), "{log}");
    assert!(hedge.got_xbt > 98 * X / 100, "{hedge:?}");
    // Six to eleven minutes in all at these one-minute rounds: five resting, then taken.
    assert!(now - 1_000 <= 16 * 60 + 40 * 60, "{}", now - 1_000);
    drop(orders);
    assert_eq!(beyond(&w, &float).1, 0);
}
