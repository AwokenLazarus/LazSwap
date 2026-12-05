// Chinese for the LazSwap page (Mike, 2026-12-04: "same as the Lazarus pool site").
//
// Chosen as the pool site chooses, plus the visitor's country: ?lang=zh|en, else the `lz_lang`
// cookie (shared with pool.lazarus-xbt.xyz), else a Chinese browser, else an IP in China
// (Cloudflare's /cdn-cgi/trace, same origin). A button switches and remembers.
//
// The page's code stays English. This module rewrites what is shown: text nodes and a few
// attributes, by exact string or by pattern, as they appear (a MutationObserver). Text it does
// not know is left in English. It never touches inputs' values, addresses, amounts or links.

const COOKIE = "lz_lang";
const readCookie = () => (document.cookie.match(/(?:^|; )lz_lang=([^;]*)/) || [])[1] || "";
function writeCookie(lang) {
  const domain = /(^|\.)lazarus-xbt\.xyz$/.test(location.hostname) ? ";domain=.lazarus-xbt.xyz" : "";
  document.cookie = `${COOKIE}=${encodeURIComponent(lang)};path=/;max-age=31536000;SameSite=Lax${domain}`;
}
const norm = (s) => (/^zh/i.test(s || "") ? "zh-CN" : /^en/i.test(s || "") ? "en" : "");

// ---- exact strings (trimmed text of one text node, or an attribute)
const EXACT = {
  // header, tabs, footer
  "Listings": "挂单", "Sell": "出售", "My swaps": "我的兑换", "How it works": "使用说明", "Pool": "矿池", "Explorer": "区块浏览器",
  "Beta · test amounts only": "测试版 · 仅限小额", "Beta": "测试版", "Preview · not open yet": "预览 · 尚未开放", "Loading…": "加载中…",
  "Lazarus": "Lazarus", "Lazarus Pool": "Lazarus 矿池", "Block explorer": "区块浏览器", "Source code": "源代码", "Connection check": "连接检查", "Release": "版本",
  "Swap Bitcoin XBT and SHA-256 SPM directly with another person. No account, no fee between users, and no one in the middle holds your coins.": "直接与他人兑换比特币 XBT 和 SHA-256 SPM。无需账户，用户之间无手续费，没有任何中间人持有你的币。",
  "Sections": "栏目", "How a swap goes": "兑换流程", "What are you selling?": "你要出售什么？", "Set your price against the market": "参照市场设定你的价格", "How selling goes": "出售流程", "Swap diagram": "兑换示意图",
  // board
  "Swap Bitcoin XBT and SHA-256 SPM": "兑换比特币 XBT 和 SHA-256 SPM",
  "Directly with another person. No account, no fee, and nobody in the middle holds your coins.": "直接与他人交易。无需账户，无手续费，没有中间人持有你的币。",
  "Pick a listing": "选择挂单", "now": "现在", "Pay from your wallet": "用你的钱包付款",
  "scan the QR code · ~20 min (SPM) to ~75 min (XBT) to confirm": "扫描二维码 · 确认约需 20 分钟（SPM）至 75 分钟（XBT）",
  "Seller locks their coins": "卖方锁定币", "minutes to a few hours": "几分钟到几小时", "Your page collects": "你的页面自动领取",
  "by itself, ~20–75 min, then done": "自动完成，约 20–75 分钟",
  "Seller never answers? Your payment comes back to you automatically after": "卖方一直不回应？你的付款会在", "24 or 48 h": "24 或 48 小时", ", whichever you choose.": "后自动退回给你（时长由你选择）。",
  "Loading the listings…": "正在加载挂单…", "No listings right now. Be the first: open the Sell tab.": "目前没有挂单。来做第一个吧：打开“出售”页面。",
  "You get": "你得到", "You pay": "你支付", "Price": "价格", "funded": "已注资", "🤖 Lazarus bot": "🤖 Lazarus 机器人", "Trader": "个人卖家", "being taken": "交易中", "not funded yet": "尚未注资", "Take": "接单", "Yours": "你的",
  "Listed by the Lazarus bot from its own wallets. It answers within minutes, any hour.": "由 Lazarus 机器人用它自己的钱包挂出。任何时间都会在几分钟内回应。",
  "Listed by another trader. They answer when they come back to their page; if they never do, your payment comes back at your refund time.": "由其他交易者挂出。对方回到页面时才会回应；如果一直不回应，你的付款会在退款时间退回。",
  // market (Mike, 2026-12-05)
  // coin names (Mike, 2026-12-05): Bitcoin XBT and SHA-256 SPM, which most wallets show as "BTC"
  "Bitcoin XBT": "比特币 XBT", "SHA-256 SPM": "SHA-256 SPM",
  "is the blake2b chain.": "是 blake2b 链。", "is the SHA-256 chain, which": "是 SHA-256 链，",
  "most wallets and exchanges call \"BTC\" or \"Bitcoin\"": "大多数钱包和交易所把它叫做“BTC”或“比特币”",
  ". Both use addresses that start with": "。两条链的地址都以", ": check which coin you are sending before every payment.": "开头：每次付款前请确认你发送的是哪种币。",
  "Check which coin you are sending. This address is for SHA-256 SPM, which most wallets and exchanges call \"BTC\" or \"Bitcoin\". Both chains use addresses that look the same.": "请确认你发送的是哪种币。这个地址收的是 SHA-256 SPM，大多数钱包和交易所把它叫做“BTC”或“比特币”。两条链的地址看起来一样。",
  "I've checked: my wallet is sending SHA-256 SPM (shown there as BTC)": "我已确认：我的钱包发送的是 SHA-256 SPM（钱包里显示为 BTC）",
  "Check which coin you are sending. This address is for Bitcoin XBT, the blake2b chain. Do not send from a wallet or exchange account that holds the SHA-256 coin, which most call \"BTC\" or \"Bitcoin\". Both chains use addresses that look the same.": "请确认你发送的是哪种币。这个地址收的是比特币 XBT（blake2b 链）。不要从持有 SHA-256 币的钱包或交易所账户发送，那种币通常被叫做“BTC”或“比特币”。两条链的地址看起来一样。",
  "I've checked: my wallet is sending Bitcoin XBT": "我已确认：我的钱包发送的是比特币 XBT",
  "The QR code holds the address only: enter the amount in your wallet.": "二维码只包含地址：请在钱包中输入金额。",
  "Send exactly this amount, in one payment, with the network fee on top. If your wallet offers to take the fee out of the amount (\"subtract fee from amount\"), turn that off. Do not send to this address twice.": "请一次性准确发送这个金额，网络手续费另付。如果钱包提供“从金额中扣除手续费”的选项，请关闭它。不要向这个地址重复付款。",
  "Send at least this amount, with the network fee on top. If your wallet offers to take the fee out of the amount (\"subtract fee from amount\"), turn that off.": "请至少发送这个金额，网络手续费另付。如果钱包提供“从金额中扣除手续费”的选项，请关闭它。",
  "The full amount has arrived. It goes on the board at 1 confirmation.": "全部金额已到账，获得 1 个确认后上架。",
  "Made again": "已重新挂单",
  "Your payment is on its way. Once it confirms, the listing goes on the board, made a little smaller if it is still short, at the same price. There is nothing more to send.": "你的付款正在确认中。确认后挂单就会上架；如果仍略有不足，会以相同价格自动调小一点。不需要再发送任何款项。",
  "Sent the other coin by mistake? This page sends it back to the address you gave for that coin, while it is open.": "误转了另一种币？本页面打开时，会把它退回到你为那种币填写的地址。",
  "Sent the other coin by mistake? It comes back to the address you gave for that coin at your refund time.": "误转了另一种币？它会在你的退款时间退回到你为那种币填写的地址。",
  "Market activity": "市场行情", "Could not load the market data.": "无法加载行情数据。", "NonKYC price": "NonKYC 价格", "Best price here to buy XBT": "这里买入 XBT 的最好价格", "Best price here to sell XBT": "这里卖出 XBT 的最好价格",
  "no listing": "暂无挂单", "the same as NonKYC": "与 NonKYC 相同", "Time range": "时间范围", "24h": "24小时", "7d": "7天", "30d": "30天",
  "Swaps finished": "已完成兑换", "since LazSwap opened": "自 LazSwap 开放以来", "Swapped, last 24 h": "最近 24 小时成交", "Swapped, last 7 days": "最近 7 天成交", "Swapped, last 30 days": "最近 30 天成交",
  "XBT price in SPM": "XBT 的 SPM 价格", "Swap on LazSwap": "LazSwap 上的兑换", "No price history from NonKYC right now.": "暂时没有来自 NonKYC 的价格历史。",
  "Price: NonKYC, every 15 minutes. Times in UTC.": "价格：NonKYC，每 15 分钟。时间为 UTC。", "Price: NonKYC, hourly. Times in UTC.": "价格：NonKYC，每小时。时间为 UTC。",
  "XBT swapped per hour": "每小时 XBT 成交量", "XBT swapped per day": "每日 XBT 成交量", "When": "时间", "Taker": "接单方", "Amount": "数量", "Bought XBT": "买入 XBT", "Sold XBT": "卖出 XBT",
  "No swaps in this range.": "这个时间范围内没有兑换。",
  "Charts of the exchange price and the swaps finished here. They are for information only; no swap depends on them.": "交易所价格和本站已完成兑换的图表。仅供参考，任何兑换都不依赖它们。",
  // take form
  "Take this listing": "接受这个挂单", "If the seller never answers, refund me after": "如果卖方一直不回应，在以下时间后退款给我",
  "48 hours": "48 小时", "24 hours": "24 小时", "Recommended. Gives the seller time to answer.": "推荐。给卖方足够的回应时间。",
  "Faster refund. The seller must answer within a few hours.": "退款更快。卖方必须在几小时内回应。",
  "Email me when it's time to collect": "到领取时间时发邮件提醒我", "optional": "可选",
  "Used for that one message, then deleted. Without email, keep this tab open or check back every hour or two: once the seller locks, you have about 5 hours to collect.": "只用于这一封提醒，发送后即删除。不留邮箱的话，请保持此页面打开，或每一两个小时回来看看：卖方锁定后，你大约有 5 小时可以领取。",
  "Hold this listing and show me where to pay": "保留这个挂单并显示付款地址",
  "XBT and SPM addresses both start with bc1 and look alike. Copy each one from the matching wallet. Your SPM wallet probably calls it \"BTC\".": "XBT 和 SPM 地址都以 bc1 开头，看起来一样。请从对应的钱包分别复制。你的 SPM 钱包很可能把它叫做“BTC”。",
  // sell form
  "Post a listing, fund it, and get paid when a buyer collects.": "发布挂单并注资，买方领取后你就会收到付款。", "I am selling": "我要出售",
  "You sell": "你出售", "Amount to sell": "出售数量", "Amount you want for it": "你想要的金额", "Looking up the market price…": "正在查询市场价格…", "Market": "市价",
  "Your XBT address": "你的 XBT 地址", "Your SPM address": "你的 SPM 地址",
  "Your coins come back here if you cancel or the swap stops.": "如果你取消或兑换中止，你的币会退回到这里。", "You get paid here.": "你在这里收款。",
  "XBT and SPM addresses both start with": "XBT 和 SPM 地址都以", "and look alike. Copy each one from the matching wallet. Your SPM wallet probably calls it \"BTC\".": "开头，看起来一样。请从对应的钱包分别复制。你的 SPM 钱包很可能把它叫做“BTC”。", "and look alike. Copy each one from the matching wallet.": "开头，看起来一样。请从对应的钱包分别复制。",
  "Email me when a buyer pays": "有买方付款时发邮件提醒我",
  "Used for that one message, then deleted. Without it, check back here: once a buyer pays, you have at least a few hours to come back.": "只用于这一封提醒，发送后即删除。不留邮箱的话，请回来查看：买方付款后，你至少有几个小时的时间回来处理。",
  "Post listing": "发布挂单", "After you post": "发布之后", "Fund the listing": "为挂单注资", "send to the deposit address": "发送到存款地址",
  "On the board": "上架", "after it confirms": "确认之后", "A buyer pays: come back once": "买方付款：回来一次", "your page locks your coins in ~1 min": "你的页面约 1 分钟内锁定你的币",
  "You get paid": "你收到付款", "when the buyer collects, usually within an hour": "买方领取后，通常在一小时内",
  "Enter an amount, then pick a price.": "输入数量，然后选择价格。", "No market price available right now. Set your own price.": "目前没有市场价格，请自行设定价格。",
  "Working…": "处理中…",
  // my swaps
  "Your swaps live in this browser. Keep this tab open while a swap runs, and keep the backup file it saves.": "你的兑换保存在这个浏览器里。兑换进行中请保持此页面打开，并保留它保存的备份文件。",
  "Save backup of all swaps": "保存所有兑换的备份", "Email me an encrypted backup": "把加密备份发到我的邮箱", "Restore from backup file": "从备份文件恢复", "Restore from emailed backup": "从邮件备份恢复",
  "Nothing yet.": "暂无记录。", "Pay": "付款", "Confirm": "确认", "Seller locks": "卖方锁定", "Collect": "领取", "Done": "完成",
  "Fund": "注资", "Lock": "锁定", "Buyer collects": "买方领取", "Paid": "已收款",
  "Refunded": "已退款", "Refund on its way": "退款途中", "Refund pending": "等待退款", "Cancelled": "已取消", "Ended": "已结束",
  "Save safety file": "保存安全文件", "Cancel and take my deposit back": "取消并取回我的存款", "Take back what is at the deposit address": "取回存款地址里的币",
  "Look for coins sent here by mistake": "查找误转到这里的币", "Copy": "复制", "Copied": "已复制", "Select and copy": "请手动选中复制",
  "QR code of the payment request": "付款请求二维码", "Amount:": "金额：", "view it": "查看", "view": "查看", "the refund": "退款交易", "the sweep": "归集交易", "this one": "这一笔",
  "buyer's payment": "买方付款", "seller's lock": "卖方锁定", "collected": "已领取", "payout to seller": "支付给卖方", "payment returned": "付款已退回", "your payment (confirming)": "你的付款（确认中）", "The earlier version": "较早的版本",
  "Scan with your XBT wallet only. XBT and SPM addresses look the same: SPM sent here by mistake only comes back at your refund time, to your refund address on the SPM chain.": "请只用 XBT 钱包扫码。XBT 和 SPM 地址看起来一样：误转到这里的 SPM 只能在你的退款时间退回到你在 SPM 链上的退款地址。",
  "Scan with your XBT wallet only. XBT and SPM addresses look the same: SPM sent here by mistake is swept back to your refund address on the SPM chain by this page, while it is open.": "请只用 XBT 钱包扫码。XBT 和 SPM 地址看起来一样：误转到这里的 SPM 会在页面打开时，被本页面归集回你在 SPM 链上的退款地址。",
  "Once the seller's lock is confirmed, this page collects for you by itself: there is no button. Keep it open, or come back within an hour or two: collecting must happen within about 5 hours of the seller's lock.": "卖方的锁定确认后，本页面会自动为你领取：不需要按任何按钮。请保持页面打开，或在一两个小时内回来：领取必须在卖方锁定后约 5 小时内完成。",
  "Waiting for a buyer. You'll need to come back once when someone pays.": "等待买方。有人付款时你需要回来一次。",
  "A buyer paid. Keep this tab open: your page locks your coins (about a minute, then it confirms).": "买方已付款。请保持此页面打开：你的页面正在锁定你的币（约一分钟，然后等待确认）。",
  "Waiting for the buyer to collect, then you get paid: usually within an hour.": "等待买方领取，之后你就会收到付款：通常在一小时内。",
  // backup
  "A backup file was just saved to your downloads. Keep it until the swap is finished: it is the only copy of your swap outside this browser.": "备份文件已保存到你的下载文件夹。请保留到兑换完成：这是这个浏览器之外唯一的兑换副本。",
  "Email yourself an encrypted backup": "给自己发送加密备份",
  "Choose a passphrase. The backup is locked with it here in your browser before it is sent; LazSwap cannot read it and keeps no copy. Without the passphrase the email is useless, so write it down.": "设置一个密码短语。备份在发送前就在你的浏览器里用它加密；LazSwap 无法读取，也不保留副本。没有密码短语，这封邮件就没用，所以请记下来。",
  "Email": "邮箱", "Passphrase": "密码短语", "Passphrase again": "再次输入密码短语", "Send encrypted backup": "发送加密备份", "Not now": "暂不", "Encrypting…": "加密中…",
  "The two passphrases differ.": "两次输入的密码短语不一致。", "Restore from an emailed backup": "从邮件备份恢复", "Paste the backup from the email": "粘贴邮件中的备份", "Restore": "恢复",
  "that is not an emailed LazSwap backup": "这不是 LazSwap 的邮件备份", "wrong passphrase, or the text is incomplete": "密码短语错误，或文本不完整",
  "Looked on the other chain. Anything found is shown on the swap, with its refund.": "已在另一条链上查找。找到的币会连同其退款显示在兑换中。",
  // how it works
  "Both sides lock their coins so that neither can run off. Here is a buyer paying SPM for XBT.": "双方都锁定自己的币，谁也跑不掉。下面是买方用 SPM 购买 XBT 的过程。",
  "Buyer": "买方", "Seller": "卖方", "Pays into a lock": "付款到锁定地址", "0 min": "0 分钟", "Waits": "等待", "Payment confirms": "付款确认", "~20–75 min": "约 20–75 分钟",
  "Gets told": "收到通知", "minutes–hours": "几分钟到几小时", "Locks for the buyer": "为买方锁定", "Collects": "领取", "~30 min": "约 30 分钟", "Gets paid": "收到付款",
  "Collecting reveals the key that releases the buyer's payment to the seller. One can't happen without the other.": "买方领取时会公开一把密钥，正是它把买方的付款释放给卖方。两者缺一不可。",
  "If something stops": "如果中途停止", "The seller never locks": "卖方一直不锁定", "The buyer's payment returns to the buyer's refund address.": "买方的付款退回到买方的退款地址。",
  "8 h": "8 小时", "The buyer never collects": "买方一直不领取", "The seller's coins return to the seller's refund address.": "卖方的币退回到卖方的退款地址。",
  "~1 h": "约 1 小时", "The seller declines": "卖方拒绝", "The buyer's payment is signed straight back.": "买方的付款会被直接签名退回。",
  "Refunds are signed before anyone pays. LazSwap's server sends them on time, and so does your page whenever it is open.": "退款交易在任何人付款之前就已签好。LazSwap 的服务器会按时广播，你的页面只要打开也会广播。",
  "Which address goes where": "地址填写说明", "address": "地址", "from an XBT wallet: XBT you": "来自 XBT 钱包：你", "receive": "收到", ", or XBT refunded to you": "的 XBT，或退还给你的 XBT",
  "from an SPM wallet (most call it \"BTC\"): SPM you": "来自 SPM 钱包（大多数钱包把它叫做“BTC”）：你", ", or SPM refunded to you": "的 SPM，或退还给你的 SPM",
  "Both start with": "两者都以", ". The page can't tell them apart, so take each from the right wallet.": "开头。页面无法区分它们，所以请从正确的钱包取地址。",
  "Good to know": "须知", "Beta.": "测试版。", "Up to 10 XBT or 0.03 SPM a listing.": "每笔挂单最多 10 XBT 或 0.03 SPM。", "Pay the exact amount": "支付准确金额",
  "in one payment. Slow to confirm? You may speed it up (replace-by-fee, or child-pays-for-parent from its change) as long as it still pays exactly that amount to that address.": "，一次付清。确认太慢？你可以加速（RBF 手续费替换，或用找零做 CPFP），只要加速后的交易仍向该地址支付完全相同的金额。",
  "Confirmations.": "确认数。",
  "The buyer's payment is passed to the seller after 1 confirmation. A seller locks after it has 6 on XBT (about 75 minutes) or 2 on SPM (about 20 minutes), and the buyer's page collects the seller's lock after as many. Every step links to its transaction on a block explorer.": "买方的付款获得 1 个确认后转交给卖方。付款在 XBT 上达到 6 个确认（约 75 分钟）或在 SPM 上达到 2 个确认（约 20 分钟）后，卖方才锁定；买方页面同样在卖方锁定达到相同确认数后领取。每一步都链接到区块浏览器上的交易。",
  "Wrong wallet?": "用错钱包？",
  "XBT and SPM addresses look the same. Coins sent to a swap's address with the other coin's wallet come back to the address you gave for that coin: a buyer's at the refund time, a seller's deposit at once while the page is open. \"Look for coins sent here by mistake\" checks at any time.": "XBT 和 SPM 地址看起来一样。用另一种币的钱包转到兑换地址的币，会退回到你为那种币填写的地址：买方的在退款时间退回，卖方的存款在页面打开时立即退回。“查找误转到这里的币”随时可以检查。",
  "Keep the backup file.": "保留备份文件。", "It's the only copy of your swap outside this browser.": "这是这个浏览器之外唯一的兑换副本。", "Old, never-moved coins": "从未移动过的旧币",
  "from before XBT split from SPM can be copied to the other chain. Pay with SPM from such coins and the swap stops before the seller and refunds you on both chains; pay with XBT from them and the page refunds the copy on the SPM chain at your refund time. Split them first to avoid the wait.": "（XBT 与 SPM 分叉之前的币）可能被复制到另一条链上。用这类 SPM 付款，兑换会在交给卖方之前停止，并在两条链上都退款给你；用这类 XBT 付款，页面会在你的退款时间退回 SPM 链上的副本。先拆分这些币可以避免等待。",
  "LazSwap never holds a key or a coin.": "LazSwap 从不持有任何私钥或币。", "It runs the board, passes messages, and sends transactions both of you already signed.": "它只运行挂单板、传递消息，并广播双方已经签好的交易。",
  // flow notes (the swap's status line)
  "A buyer has paid. Checking their payment.": "买方已付款，正在核对付款。", "Checking with the server again.": "正在再次向服务器核实。",
  "Declining the buyer: their payment is being signed back to them.": "正在拒绝买方：他们的付款正被签名退回。", "Done. You have been paid.": "完成。你已收到付款。", "Done. Your coins have arrived.": "完成。你的币已到账。",
  "Locking your coins for the buyer.": "正在为买方锁定你的币。", "Mining fees are far above what this listing was priced for. Waiting for them to fall before locking your coins.": "当前矿工费远高于挂单定价时的水平。等手续费回落后再锁定你的币。",
  "Nothing is left at the deposit address.": "存款地址已没有剩余。", "Payment confirmed. Telling the seller.": "付款已确认，正在通知卖方。",
  "Payment seen on chain. Waiting for its first confirmation. Keep this page open.": "已在链上看到付款，正在等待第一个确认。请保持此页面打开。",
  "Funded and on the board. Waiting for a buyer.": "已注资并上架，等待买方。",
  "Send your coins to the deposit address to fund the listing.": "把你的币发送到存款地址，为挂单注资。", "That buyer's request is gone. Checking the listing.": "该买方的请求已失效，正在检查挂单。",
  "The buyer did not collect in time. Your refund has been sent and is confirming.": "买方没有及时领取。你的退款已发送，正在确认。", "The buyer did not collect. Your coins are back at your refund address.": "买方没有领取。你的币已退回到你的退款地址。",
  "The buyer was declined and their payment signed back to them. The listing is open again.": "已拒绝该买方，其付款已签名退回。挂单重新开放。",
  "The hold on this listing has run out. Do not pay now: the listing may have been taken or changed. If you already paid, keep this page open; the payment is found by itself. Otherwise take the listing again from the board.": "这个挂单的保留时间已过。现在请不要付款：挂单可能已被别人接走或已更改。如果你已经付款，请保持本页面打开，系统会自动找到这笔付款。否则请从挂单列表重新接单。",
  "Another payment to this swap's address was found. It is not part of the swap. This page sends it back to your refund address once the refund time has passed: open this page again then.": "发现了另一笔付到这个交换地址的付款。它不属于这次交换。退款时间过后，本页面会把它退回到你的退款地址：届时请再次打开本页面。",
  "Too many open swaps for an emailed backup. Use \"Save backup of all swaps\" instead: it holds everything.": "未完成的交换太多，无法通过邮件备份。请改用“保存所有兑换的备份”：它包含全部内容。",
  "The hold on this listing has run out. If you have not paid, do not pay now.": "这个挂单的保留时间已过。如果你还没付款，现在请不要付款。",
  "The lock was never published and its time has run out. Nothing left your deposit address; you can take it back.": "锁定交易从未广播且已超时。你的存款地址没有任何币转出，你可以取回。",
  "The seller declined and your payment has come back.": "卖方拒绝了，你的付款已退回。", "The seller declined. Sending your payment back now.": "卖方拒绝了，正在把你的付款退回。",
  "The seller has been told. Waiting for them to lock their coins.": "已通知卖方，等待其锁定币。", "The seller has sent their lock. It is not on chain yet.": "卖方已发送锁定交易，尚未上链。",
  "The seller's lock is confirmed. Collecting your coins now.": "卖方的锁定已确认，正在领取你的币。",
  "The server shows this listing as already swapped, but this browser has no record of it. Restore your latest backup or safety file.": "服务器显示这个挂单已经成交，但这个浏览器没有记录。请恢复你最新的备份或安全文件。",
  "Waiting for the server.": "等待服务器。", "Your coins are locked for the buyer.": "你的币已为买方锁定。", "Your deposit is on its way back to your refund address.": "你的存款正在退回到你的退款地址。",
  "Your payment has been returned.": "你的付款已退回。", "Your payment is being paid out to the seller.": "你的付款正在支付给卖方。", "Your payment was paid out to the seller.": "你的付款已支付给卖方。",
  "Someone else took this listing first, or it was withdrawn.": "别人先接了这个挂单，或挂单已撤回。", "The seller is taking their coins back.": "卖方正在取回他们的币。",
  "The seller's answer could not be read.": "无法读取卖方的答复。", "The seller took their coins back before you collected.": "卖方在你领取之前取回了他们的币。", "The seller turned this request down.": "卖方拒绝了这个请求。",
  "Too little time is left to collect safely.": "剩余时间太少，无法安全领取。",
  "Your payment was made from coins that also exist on the XBT chain, so it can be copied there, and so could the seller's collection. To keep both copies yours, this swap stops here and is not passed to the seller.": "你付款用的币在 XBT 链上也存在，所以这笔付款可能被复制到那里，卖方的领取也可能被复制。为了让两份副本都归你所有，这次兑换在此停止，不会交给卖方。",
  "this browser already has a swap for this listing: see My swaps": "这个浏览器已经有这个挂单的兑换：请查看“我的兑换”", "this listing carries a fee: not taken": "这个挂单带有手续费：未接单", "this listing is not funded": "这个挂单尚未注资",
};

// ---- patterns, for text with numbers, names or times in it ($1… are the captures)
const C = (c) => c; // coin tickers stay as they are
const PATTERNS = [
  [/^([\d.]+) (XBT|SPM) has arrived; ([\d.]+) (XBT|SPM) more is needed \(a second payment costs a little extra to spend\)\. Send at least ([\d.]+) (XBT|SPM) to the same address, with your wallet's fee on top\.$/, (m) => `已到账 ${m[1]} ${m[2]}；还需要 ${m[3]} ${m[4]}（第二笔付款花费时需要多一点手续费）。请向同一地址再发送至少 ${m[5]} ${m[6]}，钱包手续费另付。`],
  [/^Waiting for ([\d.]+) (XBT|SPM) at the deposit address\.$/, (m) => `正在等待 ${m[1]} ${m[2]} 到账存款地址。`],
  [/^If not enough has arrived by ([\d-]+ [\d:]+) UTC, the listing ends\. Your coins stay at the deposit address for you to take back\.$/, (m) => `如果到 ${m[1]} UTC 时到账仍不足，挂单将结束。你的币会留在存款地址，可以随时取回。`],
  [/^Your listing is (\w+), so it was not made again at a smaller size\.$/, (m) => `你的挂单${({ taken: "已被接单", reserved: "正在被接单", open: "已上架", unfunded: "尚未注资" })[m[1]] || `状态为 ${m[1]}`}，因此没有按更小的数量重新挂出。`],
  [/^Made again from your deposit, which was (\d+) sats short: it now sells (\d+) sats for (\d+), at the same price\.$/, (m) => `已用你的存款重新挂单（存款少了 ${m[1]} 聪）：现在以相同价格出售 ${m[2]} 聪，换 ${m[3]}。`],
  [/^Your deposit was (\d+) sats short, so this listing was made again at the size it pays for, at the same price: see the new one\.$/, (m) => `你的存款少了 ${m[1]} 聪，因此本挂单已按存款能支付的数量、以相同价格重新挂出：请查看新的挂单。`],
  [/^Send the rest from your (XBT|SPM) wallet( \(it shows the coin as BTC\))? to the same address$/, (m) => `用你的 ${m[1]} 钱包${m[2] ? "（钱包里显示为 BTC）" : ""}把剩余部分发送到同一地址`],
  [/^(\$[\d,.]+) per XBT (above|below) NonKYC$/, (m) => `每个 XBT 比 NonKYC ${m[2] === "above" ? "高" : "低"} ${m[1]}`],
  [/^≈ (\$[\d,.]+) per XBT$/, (m) => `每个 XBT ≈ ${m[1]}`],
  [/^Early test swaps far from the market price \((\d+)\) are counted in the volume but not drawn here\.$/, (m) => `早期测试兑换中价格远离市场的（${m[1]} 笔）计入成交量，但不在此图中显示。`],
  [/^Swaps: (\d+)$/, (m) => `兑换：${m[1]} 笔`],
  [/^Swaps in this range as a table \((\d+)\)$/, (m) => `以表格查看此范围内的兑换（${m[1]} 笔）`],
  [/^Taker (bought|sold) ([\d.,]+) XBT for ([\d.]+) SPM$/, (m) => `接单方以 ${m[3]} SPM ${m[1] === "bought" ? "买入" : "卖出"} ${m[2]} XBT`],
  [/^NonKYC: ([\d.]+) SPM per XBT(.*)$/, (m) => `NonKYC：${m[1]} SPM / XBT${m[2]}`],
  [/^([\d.]+) SPM per XBT · NonKYC then ([\d.]+)$/, (m) => `${m[1]} SPM / XBT · 当时 NonKYC ${m[2]}`],
  [/^(\d+(?:\.\d+)?) SPM per XBT$/, (m) => `${m[1]} SPM / XBT`],
  [/^Ready\. A seller's lock is collected after (\d+) confirmations on XBT or (\d+) on SPM; a seller locks after the buyer's payment has as many\.$/, (m) => `已就绪。卖方锁定在 XBT 上达到 ${m[1]} 个确认、在 SPM 上达到 ${m[2]} 个确认后被领取；买方付款达到相同确认数后卖方才锁定。`],
  [/^LazSwap is still being tested and is not open yet\. You can look around; listing and taking are switched off\.$/, () => "LazSwap 仍在测试中，尚未开放。你可以随便看看，挂单和接单功能暂时关闭。"],
  [/^Buying ([\d.]+) (XBT|SPM) for ([\d.]+) (XBT|SPM)$/, (m) => `用 ${m[3]} ${C(m[4])} 买入 ${m[1]} ${C(m[2])}`],
  [/^Selling ([\d.]+) (XBT|SPM) for ([\d.]+) (XBT|SPM)$/, (m) => `以 ${m[3]} ${C(m[4])} 卖出 ${m[1]} ${C(m[2])}`],
  [/^Your (XBT|SPM) comes back here if the swap stops\.$/, (m) => `如果兑换中止，你的 ${m[1]} 会退回到这里。`],
  [/^Your (XBT|SPM) arrives here\.$/, (m) => `你的 ${m[1]} 会到账这里。`],
  [/^Your (XBT|SPM) address$/, (m) => `你的 ${m[1]} 地址`],
  [/^Held for you for 20 minutes\. You'll pay ([\d.]+) (XBT|SPM) plus your wallet's network fee\.$/, (m) => `为你保留 20 分钟。你将支付 ${m[1]} ${m[2]}，另加钱包的网络手续费。`],
  [/^Pay from your (XBT|SPM) wallet( \(it shows the coin as BTC\))?, exactly this amount, to$/, (m) => `请用你的 ${m[1]} 钱包${m[2] ? "（钱包里显示为 BTC）" : ""}，准确支付以下金额到`],
  [/^Fund the listing: send from your (XBT|SPM) wallet( \(it shows the coin as BTC\))? to$/, (m) => `为挂单注资：用你的 ${m[1]} 钱包${m[2] ? "（钱包里显示为 BTC）" : ""}发送到`],
  [/^Scan with your (XBT|SPM) wallet: the code holds the address and the exact amount\.$/, (m) => `用你的 ${m[1]} 钱包扫码：二维码包含地址和准确金额。`],
  [/^Pay now: the listing is held until (.+)\.$/, (m) => `请现在付款：挂单保留到 ${m[1]}。`],
  [/^Your payment is confirming: (.+)\.$/, (m) => `你的付款正在确认：${m[1].replace("~", "约 ").replace(" min", " 分钟")}。`],
  [/^Waiting for the seller to lock: usually minutes to a few hours\.(?: No answer by (.+)\? Your payment comes back\.)?$/, (m) => `等待卖方锁定：通常需要几分钟到几小时。${m[1] ? `到 ${m[1]} 仍无回应？你的付款会退回。` : ""}`],
  [/^The seller's lock is confirming \((\d+) confirmations, ~(\d+) min\)\. This page then collects for you by itself: there is nothing to press\. Keep it open\.$/, (m) => `卖方的锁定正在确认（${m[1]} 个确认，约 ${m[2]} 分钟）。之后本页面会自动为你领取：不需要按任何按钮。请保持页面打开。`],
  [/^Collecting your (XBT|SPM) now: it arrives in ~(\d+) min\. Keep this tab open\.$/, (m) => `正在领取你的 ${m[1]}：约 ${m[2]} 分钟到账。请保持此页面打开。`],
  [/^Send the coins below\. The listing goes on the board after ~(\d+) min\.$/, (m) => `发送下方的币。约 ${m[1]} 分钟后挂单上架。`],
  [/^Held for you until (.+?), and longer once your payment is seen\. .*$/, (m) => `为你保留到 ${m[1]}，看到你的付款后会延长。请一次付清准确金额。确认太慢的话可以加速（RBF 手续费替换，或用找零做 CPFP），只要加速后的交易仍向该地址支付完全相同的金额：兑换以最先确认的那个版本为准。请保持页面打开，直到显示已通知卖方。`],
  [/^If it stops here, your refund becomes valid about (.+)\.$/, (m) => `如果在此停止，你的退款大约在 ${m[1]} 生效。`],
  [/^✓ Payment seen on chain:$/, () => "✓ 已在链上看到付款："],
  [/^· waiting for its first confirmation\.$/, () => "· 正在等待第一个确认。"],
  [/^≈ (.+)$/, (m) => `≈ ${m[1]}`],
  [/^Market now: 1$/, () => "当前市价：1"],
  [/^· (.+), midpoint$/, (m) => `· ${m[1]}，中间价`],
  [/^Your price: 1 (XBT|SPM) = ([\d.]+) (XBT|SPM)$/, (m) => `你的价格：1 ${m[1]} = ${m[2]} ${m[3]}`],
  [/^at market$/, () => "等于市价"],
  [/^over the beta limit \(([\d.]+) XBT or ([\d.]+) SPM\)$/, (m) => `超出测试版限额（${m[1]} XBT 或 ${m[2]} SPM）`],
  [/^At (\$[\d,.]+) per SPM \(mempool\.space\)( and NonKYC's XBT\/SPM midpoint)?$/, (m) => `按 1 SPM = ${m[1]}（mempool.space）${m[2] ? "及 NonKYC 的 XBT/SPM 中间价" : ""}计算`],
  [/^release ([0-9a-f]{64}), commit ([0-9a-f]{12})$/, (m) => `版本 ${m[1]}，提交 ${m[2]}`],
  [/^([+−])([\d.]+)% vs market$/, (m) => `比市价${m[1] === "+" ? "高" : "低"} ${m[2]}%`],
  [/^far from market: check the amounts$/, () => "偏离市价太多：请检查金额"],
  [/^Restored (\d+) swaps\.$/, (m) => `已恢复 ${m[1]} 个兑换。`],
  [/^Sent to (.+)\. Keep that email and your passphrase until your swaps are finished\.$/, (m) => `已发送到 ${m[1]}。请保留这封邮件和你的密码短语，直到兑换完成。`],
  [/^Could not load the listings: (.+)$/, (m) => `无法加载挂单：${m[1]}`],
  [/^Could not restore: (.+)$/, (m) => `无法恢复：${tr(m[1])}`],
  [/^Waiting: (.+)$/, (m) => `等待中：${tr(m[1])}`],
  [/^LazSwap could not start in this browser: (.+)$/, (m) => `LazSwap 无法在这个浏览器中运行：${m[1]}`],
  [/^During the beta a listing is limited to ([\d.]+) XBT or ([\d.]+) SPM\.$/, (m) => `测试期间每笔挂单最多 ${m[1]} XBT 或 ${m[2]} SPM。`],
  [/^Send exactly (\d+) sats to the address shown\.$/, (m) => `请向显示的地址准确发送 ${m[1]} 聪。`],
  [/^Waiting for your payment of (\d+) sats\.$/, (m) => `等待你付款 ${m[1]} 聪。`],
  [/^Waiting for (\d+) sats at the deposit address \(confirmed\)\.$/, (m) => `等待存款地址收到 ${m[1]} 聪（需已确认）。`],
  [/^The buyer's payment has (\d+) of (\d+) confirmations\.$/, (m) => `买方付款已获得 ${m[1]}/${m[2]} 个确认。`],
  [/^The seller's lock is confirming: (\d+) of (\d+)\. This page collects your coins by itself once it is confirmed; there is nothing to press\. Keep it open\.$/, (m) => `卖方的锁定正在确认：${m[1]}/${m[2]}。确认后本页面会自动领取你的币：不需要按任何按钮。请保持页面打开。`],
  [/^Your coins are on their way \((\d+) of (\d+) confirmations\)\.$/, (m) => `你的币正在到账途中（${m[1]}/${m[2]} 个确认）。`],
  [/^The seller declined\. Your payment is on its way back \((\d+) of (\d+) confirmations\)\.$/, (m) => `卖方拒绝了。你的付款正在退回（${m[1]}/${m[2]} 个确认）。`],
  [/^Waiting for the seller to answer\. If they never do, your payment comes back after (.+)\.$/, (m) => `等待卖方回应。如果一直没有回应，你的付款会在 ${m[1]} 之后退回。`],
  [/^Waiting for the server \((.+)\)\.$/, (m) => `等待服务器（${m[1]}）。`],
  [/^Payment confirmed\. Waiting to tell the seller \((.+)\)\.$/, (m) => `付款已确认，等待通知卖方（${m[1]}）。`],
  [/^Payment confirmed\. Checking that it cannot be copied to the (XBT|SPM) chain \((.+)\); trying again\.$/, (m) => `付款已确认。正在检查它不会被复制到 ${m[1]} 链（${m[2]}）；正在重试。`],
  [/^That buyer's request could not be used \((.+)\)\. The listing is open again\.$/, (m) => `该买方的请求无法使用（${m[1]}）。挂单重新开放。`],
  [/^The listing is (\w+)\. If coins are still at its deposit address you can take them back\.$/, (m) => `挂单状态为 ${m[1]}。如果存款地址里还有币，你可以取回。`],
  [/^The buyer has collected\. Your payment is on its way \((\d+) of (\d+) confirmations\)\. Keep this page open, or look in again before (.+)\.$/, (m) => `买方已领取。你的付款正在途中（${m[1]}/${m[2]} 个确认）。请保持页面打开，或在 ${m[3]} 之前再回来看看。`],
  [/^Your coins are locked for the buyer( \(the server has not confirmed it knows yet\))?\. When they collect, LazSwap's server sends your payment, and so does this page whenever it is open\. Look in again before (.+) to be sure you were paid\.$/, (m) => `你的币已为买方锁定${m[1] ? "（服务器尚未确认收到）" : ""}。买方领取后，LazSwap 的服务器会发送你的付款，本页面只要打开也会发送。请在 ${m[2]} 之前再回来看看，确认已收到付款。`],
  [/^A payment of (\d+) sats arrived, not (\d+)\. It cannot be used for the swap\.$/, (m) => `到账了 ${m[1]} 聪，而不是 ${m[2]} 聪。这笔付款不能用于兑换。`],
  [/^The seller declined, but their signature did not check out \((.+)\)\.$/, (m) => `卖方拒绝了，但其签名校验失败（${m[1]}）。`],
  [/^The server could not accept this payment for the listing \((.+)\)\.$/, (m) => `服务器无法接受这笔付款用于该挂单（${m[1]}）。`],
  // a swap that gave up: "<why> Your payment comes back to your refund address after <when>; <who>."
  [/^(.*) Your payment comes back to your refund address after (.+); (this page and LazSwap's server both send it|this page sends it when it is open at that time \(keep your backup: the server does not hold this refund\))\.$/,
    (m) => `${tr(m[1])} 你的付款会在 ${m[2]} 之后退回到你的退款地址；${m[3].startsWith("this page and") ? "本页面和 LazSwap 服务器都会广播退款" : "届时本页面打开时会广播退款（请保留备份：服务器没有保存这笔退款）"}。`],
  // wrong-chain and replay boxes
  [/^The coins you paid with also exist on the (XBT|SPM) chain, where this payment can be copied by anyone\. If it is, this page sends that copy back to your refund address at your refund time\. Keep this page or your backup until then\.$/, (m) => `你付款用的币在 ${m[1]} 链上也存在，任何人都可以把这笔付款复制到那里。如果被复制，本页面会在你的退款时间把副本退回到你的退款地址。在此之前请保留本页面或你的备份。`],
  [/^Your collection was sped up with a higher network fee\.$/, () => "你的领取交易已用更高的网络手续费加速。"],
  [/^is replaced and will never arrive; some wallets and exchanges briefly list both\.$/, () => "已被替换，永远不会到账；有些钱包和交易所会短暂同时显示两笔。"],
  [/^You receive ([\d.]+) (XBT|SPM), once$/, (m) => `你只会收到一次 ${m[1]} ${m[2]}`],
  [/^You receive it once$/, () => "你只会收到一次"],
  [/^listing ([0-9a-f]{18})$/, (m) => `挂单 ${m[1]}`],
  [/^Release ([0-9a-f]{12})$/, (m) => `版本 ${m[1]}`],
];

function tr(text) {
  const t = text.trim();
  if (!t) return text;
  let out = EXACT[t];
  if (out === undefined) {
    for (const [re, fn] of PATTERNS) {
      if (!fn) continue;
      const m = t.match(re);
      if (m) { out = fn(m); break; }
    }
  }
  // A line made of parts joined by " · " (the Sell form's price line): each part on its own.
  if (out === undefined && t.includes(" · ")) {
    const parts = t.split(" · ").map((p) => tr(p));
    if (parts.some((p, i) => p !== t.split(" · ")[i])) out = parts.join(" · ");
  }
  if (out === undefined) return text;
  const lead = text.match(/^\s*/)[0], trail = text.match(/\s*$/)[0];
  return lead + out + trail;
}

const ATTRS = ["placeholder", "title", "aria-label"];
function translate(root) {
  if (root.nodeType === Node.TEXT_NODE) {
    const p = root.parentElement;
    if (p && /^(CODE|SCRIPT|STYLE|TEXTAREA)$/.test(p.tagName)) return;
    const next = tr(root.nodeValue);
    if (next !== root.nodeValue) root.nodeValue = next;
    return;
  }
  if (root.nodeType !== Node.ELEMENT_NODE) return;
  if (/^(SCRIPT|STYLE|CODE|TEXTAREA|svg)$/i.test(root.tagName)) return;
  for (const a of ATTRS) {
    const v = root.getAttribute?.(a);
    if (v && !/^bc1/.test(v)) { const n = tr(v); if (n !== v) root.setAttribute(a, n); }
  }
  for (const child of root.childNodes) translate(child);
}

let lang = "en";
let observer = null;
function useZh() {
  const was = lang;
  lang = "zh-CN";
  document.documentElement.lang = "zh-CN";
  document.documentElement.classList.add("lang-zh");
  translate(document.body);
  if (!observer) {
    observer = new MutationObserver((list) => {
      for (const m of list) {
        if (m.type === "characterData") translate(m.target);
        else if (m.type === "attributes") translate(m.target);
        else for (const n of m.addedNodes) translate(n);
      }
    });
    observer.observe(document.body, { childList: true, subtree: true, characterData: true, attributes: true, attributeFilter: ATTRS });
  }
  setButton();
  // Parts the page writes whole in each language (the wrong-chain cards) are drawn again when the
  // switch comes after the first draw: the China-IP check answers a moment later (review 24).
  if (was !== lang) window.dispatchEvent(new Event("lazswap:lang"));
}

function setButton() {
  const b = document.getElementById("lang-switch");
  if (!b) return;
  b.textContent = lang === "zh-CN" ? "EN" : "中文";
  b.title = lang === "zh-CN" ? "English" : "切换到中文";
}

// Runs before the page's own script draws anything; the country check finishes a moment later.
export async function startI18n() {
  const b = document.getElementById("lang-switch");
  b?.addEventListener("click", () => {
    writeCookie(lang === "zh-CN" ? "en" : "zh-CN");
    const u = new URL(location.href);
    u.searchParams.delete("lang");
    location.href = u.toString();
  });
  let cookie = "";
  try { cookie = decodeURIComponent(readCookie()); } catch { cookie = ""; } // a damaged cookie: ignored
  const asked = norm(new URLSearchParams(location.search).get("lang")) || norm(cookie);
  if (asked) { if (asked === "zh-CN") useZh(); else setButton(); return; }
  if ((navigator.languages || [navigator.language]).some((l) => /^zh/i.test(l || ""))) { useZh(); return; }
  setButton();
  // A visitor in China (Cloudflare's own country code for this request). Unknown: English.
  try {
    const trace = await fetch("/cdn-cgi/trace", { cache: "no-store", signal: AbortSignal.timeout(4000) }).then((r) => r.text());
    if (/^loc=CN$/m.test(trace)) useZh();
  } catch { /* English */ }
}

export const i18n = { tr, get lang() { return lang; } };
