// Sends one plain-text message through an SMTP submission server (STARTTLS, AUTH PLAIN),
// from a Cloudflare Worker's TCP socket. Used for the "your listing was taken" alert only.
import { connect } from "cloudflare:sockets";

const enc = new TextEncoder(), dec = new TextDecoder();
const b64 = (text) => btoa(String.fromCharCode(...enc.encode(text)));

function session(socket) {
  const reader = socket.readable.getReader(), writer = socket.writable.getWriter();
  let buffer = "";
  // One reply: lines "250-..." until a line "250 ...". Returns [code, text].
  async function reply() {
    for (;;) {
      const lines = buffer.split("\r\n");
      for (let i = 0; i < lines.length - 1; i++) {
        if (/^\d{3} /.test(lines[i])) {
          const text = lines.slice(0, i + 1).join("\n");
          buffer = lines.slice(i + 1).join("\r\n");
          return [Number(lines[i].slice(0, 3)), text];
        }
      }
      const { value, done } = await reader.read();
      if (done) throw new Error("SMTP: connection closed");
      buffer += dec.decode(value, { stream: true });
      if (buffer.length > 65536) throw new Error("SMTP: reply too long");
    }
  }
  async function say(line, expect, what) {
    if (line !== null) await writer.write(enc.encode(line + "\r\n"));
    const [code, text] = await reply();
    if (code !== expect) throw new Error(`SMTP ${what}: ${code} ${text.slice(0, 120)}`);
  }
  const release = () => { reader.releaseLock(); writer.releaseLock(); };
  return { say, release };
}

// `to` must already be a checked address (no spaces, no line breaks). `subject` is ASCII.
export async function sendMail({ host, port, user, token, to, subject, text, fromName = "LazSwap" }) {
  if (/[\r\n<>\s]/.test(to) || /[\r\n]/.test(subject)) throw new Error("SMTP: bad address or subject");
  const plain = connect({ hostname: host, port: Number(port) }, { secureTransport: "starttls" });
  let s = session(plain);
  try {
    await s.say(null, 220, "greeting");
    await s.say("EHLO swap.lazarus-xbt.xyz", 250, "EHLO");
    await s.say("STARTTLS", 220, "STARTTLS");
    s.release();
    const secure = plain.startTls();
    s = session(secure);
    await s.say("EHLO swap.lazarus-xbt.xyz", 250, "EHLO");
    await s.say(`AUTH PLAIN ${b64(`\0${user}\0${token}`)}`, 235, "login");
    await s.say(`MAIL FROM:<${user}>`, 250, "MAIL FROM");
    await s.say(`RCPT TO:<${to}>`, 250, "RCPT TO");
    await s.say("DATA", 354, "DATA");
    const id = crypto.randomUUID();
    const body = b64(text).replace(/(.{76})/g, "$1\r\n");
    const message = [`From: ${fromName} <${user}>`, `To: <${to}>`, `Subject: ${subject}`, `Date: ${new Date().toUTCString().replace("GMT", "+0000")}`, `Message-ID: <${id}@lazarus-xbt.xyz>`,
      "MIME-Version: 1.0", "Content-Type: text/plain; charset=utf-8", "Content-Transfer-Encoding: base64", "Auto-Submitted: auto-generated", "", body].join("\r\n");
    await s.say(`${message}\r\n.`, 250, "message");
    await s.say("QUIT", 221, "QUIT").catch(() => {});
  } finally {
    try { s.release(); } catch {}
    try { await plain.close(); } catch {}
  }
}
