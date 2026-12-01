# The JavaScript's surviving mutations, line by line

Stryker 8.7.1 on `web/flow.mjs`, `web/chain.mjs`, `server/src/watch.mjs`, `server/src/api.mjs`
(2,181 mutations, 2,041 caught, 93.6%), run on the lab VM against the 115 tests of `web/test/flow.test.mjs`, `web/test/chain.test.mjs`
and `server/test/api.test.mjs`. Scores are in `scores.txt`. The survivors are of two kinds.

**Wording.** Mutations that blank the text of a note to the user, an error message or a mail.
The tests check the wording that tells a user what to do or by when (the times, "do not send
more coins", "keep this page open", the reasons a transaction could not be sent); they do not
check every sentence. These are counted in `scores.txt` and not listed here.

**Everything else** is in `js-logic-survivors.txt`, one per line, and below. For each, either
the reason no test can tell the mutated code from the original (an equivalent mutation), or
what the difference is and why it does not bear on the property. Line numbers are those of
the commit named in `scores.txt`.

## `server/src/api.mjs`

| Line | Mutation | Why it survives |
|---|---|---|
| 27 | `typeof v !== "string"` dropped from the hex check | the pattern test that follows turns any non-string into text first: a number or a list never matches `^[0-9a-f]*$` at the required length. Tested with numbers, lists, objects, `null`: all refused with 400 |
| 48 (3) | token type and length checks dropped | a token of the wrong type or length is hashed like any other and its hash matches no listing's. Tested with tokens of 0, 31, 129 characters, `null` and a number: all refused |
| 62 | `typeof terms !== "object"` dropped | a string or number has none of the fields; the pair check on the next line refuses it |
| 65 (2) | "not positive" weakened to "negative" | zero passes here and is refused by the swap code's own check of the terms (minimum amount, fee range), which runs next. Tested with 0 |
| 85 | `body.listing?.recv_a` made plain | `body.listing?.ks` is read first in the same expression and refuses a missing listing before this is reached |
| 87, 142, 169, 177, 248, 267 (4), 269 | the field's name in a "bad request" message blanked | wording |
| 99, 196, 215 | the status label `"kept"` of a stored email blanked | the label is never read; emails are fetched by key |
| 104 (5) | the listing id's type and pattern checks weakened | an id that is not 18 hex digits is in no record, so the lookup that follows answers 404 all the same. Tested with empty, short, long, upper-case and non-hex ids |
| 150 (2) | "has held before" (`t.n > 0`) made always true | for a first hold the last-hold time is 0, so "held less than two hours ago" is false anyway |
| 153 | the list of holders trimmed at 40 instead of 41 | either is a bound on the record's size |
| 176 (3) | the take's type check weakened | the swap code parses the take next and refuses anything that is not one. Tested with `null`, numbers, strings, `true` |
| 193 | "refund is on watch" recorded as false | the watchtower then puts the same refund on watch again under the same key |
| 204 | `typeof body.email !== "string"` dropped | a non-string is turned to text by the pattern test and does not look like an address. Tested with a number and an object |
| 217 (3), 226 (3) | the log line for a mail that failed | nothing reads it |
| 223 | "no email on file" check dropped | reading the address of nothing fails inside the same guarded block that catches a failing mail; the lock report itself has already been stored and answered |
| 247 (8) | the lock report's type checks weakened | the swap code parses both objects next and refuses anything else. Tested with `null`, numbers, strings and missing fields in every combination |
| 299 | "put the refund on watch if it is not" made unconditional | the same record written again |
| 306 | the default caller address `"local"` blanked | a label for the rate limiter when no address is given; tests always give one |
| 307 | `^` dropped from the `/api/` prefix pattern | differs only for a path with `/api/` in the middle, which matches no route either way |

## `server/src/watch.mjs`

| Line | Mutation | Why it survives |
|---|---|---|
| 27 (2) | the log trimmed "always" or at 50 instead of 51 | removing zero entries removes nothing; fifty or fifty-one notes |
| 54 | the outcome label `"seller refunded"` blanked | wording, shown on no page |
| 55 | a failed read yields `undefined` for `null` | tested only with `!lock` |
| 92, 107, 142 | the label of a step in the run's error list blanked | wording |
| 100 | "put the refund on watch if it is not" made unconditional | the same record written again |
| 109 | a finished refund's status `"done"` blanked | the record leaves the `"pending"` list either way, which is all that is read |
| 132 | "note when the deposit left" done on every run of an open listing | the date is overwritten on the run where the deposit does leave, which is the one that counts |

## `web/chain.mjs`

| Line | Mutation | Why it survives |
|---|---|---|
| 54 (2), 57, 68, 105 | the `"text"` marker for a plain-text answer blanked | anything but `"json"` is read as text |
| 54, 55 | heights that are not numbers kept; "fewer than two answered" check dropped | a height that is not a whole number names no block: the request for the block at that height finds no two explorers in agreement, and the same "no quorum" error is thrown one line later. Tested with words, fractions and empty answers |
| 55, 59, 138 | the text of a "no quorum" error blanked | wording; the tests check the error's kind |
| 59 | `block?.mediantime` made plain | `block?.timestamp` is tested first in the same condition and already fails for a missing block |
| 71, 130, 156, 177 | a failed read yields `undefined` for `null` | each caller tests it with `?.` or `!` |
| 81 | the empty list standing in for "no coins" replaced, inside the comparison key only | the key is used to compare explorers' answers with each other; all that changes is what "nothing" is called, the same for each |
| 97 | `typeof t === "string"` dropped | the 64-hex pattern test that follows refuses anything else. Tested with numbers and malformed ids |
| 100 (2) | the empty list for "no history" replaced; `i?.vout` made plain | the replacement is one string, which has no inputs to match; `i?.txid` is tested first and fails for a missing input |
| 119 | the value a successful send resolves to | only whether it resolved is counted |
| 133 (2) | `est?.[…]` made plain | a missing estimate then throws inside the per-explorer read, where the original threw "no estimate" one line later |

## `web/flow.mjs`

| Line | Mutation | Why it survives |
|---|---|---|
| 51, 196 | `^` dropped from the patterns that sort the swap code's errors | the swap code's errors begin with their kind (`Refused(…)`, `TooLate(…)`); none carries one of these words later in its text |
| 196, 222 | any error from the swap code's check of a take, or from locking, treated as final | the errors these can be are the listed kinds, which are final already. An error of another kind would mean a fault in the swap code; the page would then turn the take down (nothing signed) where it now stops and retries (nothing signed) |
| 244 | the lock reported to the server on every step, not only until it is known | the server answers "already", the page checks it is the same lock, and nothing changes |
| 251, 258, 384, 399, 410, 466 | a failed read yields `undefined` for `null` | each is tested with `?.` or `!` |
| 351 | the refund sent at its exact time instead of after it | a node refuses it until its time has passed (shown on real nodes and on the test chain); it is then sent again on the next step |
| 383 | a stray payment's refund made again though one is on file | the same transaction, signed again |
| 427 | "the swap is ours" yields `undefined` for `true` | the two outcomes that matter are tested for by name (`false`, `null`); anything else goes on |
| 481 (2) | the stand-in result for a claim that is already confirmed | read only when the claim is not yet seen, which this branch excludes |

## What this is worth

Each line above is an argument, not a measurement, and the Rust core is the caution: seventeen
of its twenty survivors that looked like this turned out to be testable, and going back to
the JavaScript's with that in mind turned 107 into the list above while finding two more
faults (a cancel that overrode a fresh hold; refund records keyed so that two could collide)
and three untested guards on the server's conditional writes. A reader who doubts a line can
check it in a minute: apply the mutation by hand and run the three test files.
