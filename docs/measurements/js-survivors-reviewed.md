# The JavaScript's surviving mutations, read one by one

Stryker 8.7.1 on `web/flow.mjs`, `web/chain.mjs`, `server/src/watch.mjs`, `server/src/api.mjs`
(2026-12-01, lab VM, 101 tests): 2,182 mutations, 1,966 caught (34 of them by time-out), 216
survive: **90.1%**. Of the 216, 109 change only the words of a message, a log note, or a
pattern that matches one. The other 107 are in `js-logic-survivors.txt` (file:line, kind,
original => mutated). This is what each group does and why no test tells it apart, or why it
does not matter to the property. It is one reader's judgement.

| Group | Where (file line) | What the mutation does | Why it survives |
|---|---|---|---|
| A fallback of `null` becomes `undefined` | `chain` 71, 130, 156, 177; `watch` 55; `flow` 251, 258, 384, 399, 410, 466 | a failed read yields `undefined` where it yielded `null` | the same to every caller: each tests it with `!x` or `x?.` |
| Optional access made plain | `chain` 59, 100, 122, 133 (2); `flow` 388 | a missing field throws where it read as absent | the throw is inside one explorer's read, where a failure already counts as "no answer" |
| Mainnet defaults | `chain` 7, 8, 9, 18 | the built-in explorer list and the browser's own `fetch` | used only when a caller passes none, and every test passes its own; `web/test/explorers-live.mjs` checks them against the real explorers, outside this run |
| An explorer's answer, checked twice | `chain` 54, 55, 81, 82, 95, 97, 98, 100, 119 | a type or count check on what an explorer sent is weakened | the value is checked again by pattern or by the two-of-three rule a line later (a height that is not a number finds no agreeing block; an id that is not 64 hex digits is not fetched) |
| A request's shape, checked twice | `api` 27, 48 (3), 62, 65 (2), 85, 104 (3), 174 (2), 202, 245 (8) | the first, loose check is weakened | the stricter check that follows (hex pattern, token hash, the swap code's own parsing) refuses the same input: the tests for misshapen requests still get "400 bad request" |
| A status test beside a stronger guard | `api` 123, 143, 171, 317; `watch` 132 | "is it reserved" always true | the write that follows names the statuses the listing must be in and is refused there; in `watch` a date is refreshed that is set again when it matters |
| Edges where either side is safe | `api` 148 (2), 151; `flow` 43, 351; `watch` 27 (2) | `>` against `>=`, or an order among unrelated coins | 148: a new entry's last-hold time is zero, far in the past; 151: forty names or forty-one; 43: the order between different transactions of equal value; 351: a node refuses a refund at its exact time anyway; 27: fifty notes or fifty-one |
| Constants | `api` 9, 15 | the request size limit; the two-hour life of an unfunded listing | the first is enforced in `worker.mjs`, outside these files; the second is imported by its own test, so the two move together |
| Doing again what was done | `api` 191, 297; `watch` 100; `flow` 244, 380, 383 | a refund is put on watch twice; a report or a stray refund is made again | each is a write of the same record under the same key |
| Bookkeeping | `watch` 51, 110, 129; `api` 187, 221 | a note's wording, a counter in the run's report, the empty log a swap starts with, a mail attempt for an address that is not there (caught) | nothing reads these but the health page |
| Fixed since the run | `api` 194 | a buyer with no email got an empty email record | now has a test (`a buyer who leaves no email leaves no record of one`) |
| Record keys left long | `api` 279, 288 | a key of 64 characters where 24 were kept | still one record per payment |
| Routing looser than it need be | `api` 306, 311, 322 (5) | a longer path reaches the same handler | the handler still asks for the caller's token, or serves what is public anyway |
| Which message, after nothing was signed | `flow` 162 (3), 178, 191, 196, 217, 218, 222 (2), 289, 429 | after a refused or failed step the page shows another note or asks the server once more | none of these paths signs or sends anything; the next step reads the server's state again |
| Giving up sooner | `flow` 427 (3), 457 | an unclear answer is taken as "no", or any error on collecting as final | the page then stops and waits for its refund: the safe direction |
| A missing lock read as present | `flow` 452 | goes on to read a field of nothing | throws before anything is signed; the step is retried |
| A value nobody reads | `flow` 481 (2), 489 | the "accepted" count for an already-confirmed claim; the role test on a record that is always one of two | read only to choose a note |

Not in this list, because it was real: one survivor of an earlier run (the buyer's page must
not send its refund once its claim is out) got a test, as did the checks behind the six faults
in `docs/assurance.md`.
