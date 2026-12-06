// Where the server keeps listings and swaps: documents by id, in a D1 table or, for tests, in
// memory. Nothing stored here is a secret that moves coins. Emails are kept apart from the
// public documents.

export class MemoryStore {
  constructor() { this.docs = new Map(); this.counters = new Map(); }
  async get(kind, id) { const d = this.docs.get(`${kind}/${id}`); return d ? structuredClone(d) : null; }
  // `from`, when given, lists the statuses the stored document may have for the write to happen.
  // `cap`, when given ({kind, statuses, max}), lets the write happen only while fewer than `max`
  // documents of that kind have those statuses: checked in the same step as the write, so that
  // requests arriving together cannot all see room (audit 2026-12-02 re-check, H6 and M1).
  #full(cap) { return cap && [...this.docs.values()].filter((d) => d.kind === cap.kind && cap.statuses.includes(d.status)).length >= cap.max; }
  // `rev`, when given, is the stored document's `rev` as the caller read it (0 if it had none):
  // the write happens only if it is still that, so a write based on an older copy never lands
  // over a newer one, even when the status is the same (deep review, 2026-12-05).
  async put(kind, id, status, doc, from = null, cap = null, rev = null) {
    const have = this.docs.get(`${kind}/${id}`);
    if (from && !(have && from.includes(have.status))) return false;
    if (rev != null && !(have && (have.rev || 0) === rev)) return false;
    if (this.#full(cap)) return false;
    this.docs.set(`${kind}/${id}`, structuredClone({ ...doc, id, kind, status, updated: doc.updated }));
    return true;
  }
  // Writes only if nothing is stored under that id yet; true if it wrote.
  async claim(kind, id, status, doc, cap = null) {
    if (this.docs.has(`${kind}/${id}`) || this.#full(cap)) return false;
    this.docs.set(`${kind}/${id}`, structuredClone({ ...doc, id, kind, status, updated: doc.updated }));
    return true;
  }
  async list(kind, statuses, limit = 200) {
    return [...this.docs.values()].filter((d) => d.kind === kind && statuses.includes(d.status))
      .sort((a, b) => b.updated - a.updated).slice(0, limit).map((d) => structuredClone(d));
  }
  // How many documents of a kind have one of these statuses: no document is read.
  async count(kind, statuses) {
    return [...this.docs.values()].filter((d) => d.kind === kind && statuses.includes(d.status)).length;
  }
  // The documents touched longest ago first: how the watchtower takes its turn through them.
  async oldest(kind, statuses, limit) {
    return [...this.docs.values()].filter((d) => d.kind === kind && statuses.includes(d.status)).sort((a, b) => a.updated - b.updated).slice(0, limit).map((d) => structuredClone(d));
  }
  async delete(kind, id) { this.docs.delete(`${kind}/${id}`); }
  async prune() {}
  // Counts one more event under `key` in the current window; returns the count.
  async bump(key, windowSecs, now) {
    const k = `${key}/${Math.floor(now / windowSecs)}`;
    const n = (this.counters.get(k) || 0) + 1;
    this.counters.set(k, n);
    return n;
  }
}

export const SCHEMA = `
CREATE TABLE IF NOT EXISTS docs (kind TEXT NOT NULL, id TEXT NOT NULL, status TEXT NOT NULL, updated INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY (kind, id));
CREATE INDEX IF NOT EXISTS docs_by_status ON docs (kind, status, updated);
CREATE TABLE IF NOT EXISTS counters (k TEXT PRIMARY KEY, n INTEGER NOT NULL, expires INTEGER NOT NULL);
`;

export class D1Store {
  constructor(db) { this.db = db; }
  async get(kind, id) {
    const row = await this.db.prepare("SELECT body FROM docs WHERE kind = ? AND id = ?").bind(kind, id).first();
    return row ? JSON.parse(row.body) : null;
  }
  async put(kind, id, status, doc, from = null, cap = null, rev = null) {
    const body = JSON.stringify({ ...doc, id, kind, status });
    if (rev != null && !from) throw new Error("a write by revision needs `from`");
    // The count and the write are one statement: D1 runs one write at a time, so two requests
    // cannot both find the last place free.
    const room = cap ? ` AND (SELECT COUNT(*) FROM docs WHERE kind = ? AND status IN (${cap.statuses.map(() => "?").join(",")})) < ?` : "";
    const roomArgs = cap ? [cap.kind, ...cap.statuses, cap.max] : [];
    if (from) {
      const marks = from.map(() => "?").join(",");
      const same = rev != null ? " AND COALESCE(json_extract(body, '$.rev'), 0) = ?" : "";
      const r = await this.db.prepare(`UPDATE docs SET status = ?, updated = ?, body = ? WHERE kind = ? AND id = ? AND status IN (${marks})${same}${room}`).bind(status, doc.updated, body, kind, id, ...from, ...(rev != null ? [rev] : []), ...roomArgs).run();
      return (r.meta?.changes ?? 0) > 0;
    }
    if (cap) throw new Error("a capped write needs `from` or claim()");
    await this.db.prepare("INSERT INTO docs (kind, id, status, updated, body) VALUES (?, ?, ?, ?, ?) ON CONFLICT (kind, id) DO UPDATE SET status = excluded.status, updated = excluded.updated, body = excluded.body")
      .bind(kind, id, status, doc.updated, body).run();
    return true;
  }
  async claim(kind, id, status, doc, cap = null) {
    const body = JSON.stringify({ ...doc, id, kind, status });
    const room = cap ? `(SELECT COUNT(*) FROM docs WHERE kind = ? AND status IN (${cap.statuses.map(() => "?").join(",")})) < ?` : "1";
    const roomArgs = cap ? [cap.kind, ...cap.statuses, cap.max] : [];
    const r = await this.db.prepare(`INSERT INTO docs (kind, id, status, updated, body) SELECT ?, ?, ?, ?, ? WHERE ${room} ON CONFLICT (kind, id) DO NOTHING`).bind(kind, id, status, doc.updated, body, ...roomArgs).run();
    return (r.meta?.changes ?? 0) > 0;
  }
  async count(kind, statuses) {
    const marks = statuses.map(() => "?").join(",");
    const row = await this.db.prepare(`SELECT COUNT(*) AS n FROM docs WHERE kind = ? AND status IN (${marks})`).bind(kind, ...statuses).first();
    return Number(row?.n ?? 0);
  }
  async list(kind, statuses, limit = 200) {
    const marks = statuses.map(() => "?").join(",");
    const { results } = await this.db.prepare(`SELECT body FROM docs WHERE kind = ? AND status IN (${marks}) ORDER BY updated DESC LIMIT ?`).bind(kind, ...statuses, limit).all();
    return results.map((r) => JSON.parse(r.body));
  }
  async oldest(kind, statuses, limit) {
    const marks = statuses.map(() => "?").join(",");
    const { results } = await this.db.prepare(`SELECT body FROM docs WHERE kind = ? AND status IN (${marks}) ORDER BY updated ASC LIMIT ?`).bind(kind, ...statuses, limit).all();
    return results.map((r) => JSON.parse(r.body));
  }
  async delete(kind, id) { await this.db.prepare("DELETE FROM docs WHERE kind = ? AND id = ?").bind(kind, id).run(); }
  // Counters of windows long past are dropped: called by the watchtower now and then.
  async prune(now) { await this.db.prepare("DELETE FROM counters WHERE expires < ?").bind(now).run(); }
  async bump(key, windowSecs, now) {
    const k = `${key}/${Math.floor(now / windowSecs)}`;
    const row = await this.db.prepare("INSERT INTO counters (k, n, expires) VALUES (?, 1, ?) ON CONFLICT (k) DO UPDATE SET n = n + 1 RETURNING n").bind(k, now + 2 * windowSecs).first();
    return row.n;
  }
}
