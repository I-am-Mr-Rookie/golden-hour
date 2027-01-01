# The case page: what the officer sees, in this order

Koushik's picture from 11:20, compared with the live page. Keep the look we have, close to Linear. Today the page shows neither the customer's message nor our reply, and the accounts have no labels.

1. **One sentence at the top.** What happened, where the money is now and what happens next. Example: "Tk 20,000 went to an account at Neon. Nothing is frozen now. The case is closed."
2. **The conversation.** The customer's message, the questions we asked, the answers, and our final reply, each with its time. Mark the customer's words as a claim. If a case has several callers, show each one.
3. **The money map.** Each account is a circle with three things: who it is (Caller, Suspected thief, Passed through, Ordinary shop, Cash), its bank and account number, and **why we think so**, in a few words with a link to the evidence. Example: "Suspected thief: two other people sent money tonight, most of it was cashed out within 20 minutes." Arrows show amount and time. Mark frozen money on the circle where it sits.
4. **The decisions.** First only the ones that matter: judged, froze, confirmed, released, refused, closed. Each with its reason, its rule and its evidence. Put routine steps such as "City accepted the request for processing" behind "Show all steps".
5. **Correct a decision.** Stays at the end.

Rules:
- A bank sees names and details of its own customers only. For another bank it sees the amount, the time and the status. The label stays, the details don't.
- "Suspected" is never written as "thief" alone. Say "Unsure" where we're unsure.
- Times as 23:07, not 2027-01-01T23:07:33+06:00. The date once, at the top.
- The case list opens with the open and urgent cases first. Write "Lost" and "Closed", never LOST or RUN_ENDED.
- It has to work on a phone: the map turns into a vertical list of circles.

## What the backend has to add (checked on d8981d9, 11:25)

`src/engine/casework.rs` stores only `{"bank","language"}` per caller, so the page can't show a conversation. Additions to the case record, passed on by `src/portal/records.rs` under the same bank rule as today:
- `callers[]`: also `name`, `message`, `at`
- `talk[]`: `{"at","bank","from":"CALLER"|"US","text","evidence"}` for our questions, the answers and the final reply
- `accounts[]`: `{"bank","account","role":"CALLER"|"SUSPECTED"|"PASSED"|"ORDINARY"|"UNSURE","why":[],"evidence":[],"frozen":0}`. `why` comes from the signals the engine really used, never written afterwards. For another bank, leave out `account`, `why` and `evidence`.
