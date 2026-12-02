// Reading a request body without ever holding more than the limit (audit 2026-12-02, M4).
import { HttpError } from "./api.mjs";

// A request body as text, refused as soon as it passes `max` bytes.
export async function readLimited(request, max) {
  if (!request.body) return "";
  const reader = request.body.getReader(), parts = [];
  let size = 0;
  for (;;) {
    const { done, value } = await reader.read();
    if (done) break;
    size += value.byteLength;
    if (size > max) { await reader.cancel(); throw new HttpError(413, "too large"); }
    parts.push(value);
  }
  const all = new Uint8Array(size);
  let at = 0;
  for (const p of parts) { all.set(p, at); at += p.byteLength; }
  return new TextDecoder().decode(all);
}
