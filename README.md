# Golden Hour

Golden Hour helps Byte City bank officers trace stolen transfers, protect uninvolved accounts, and take only actions supported by the bank's current rules.

- Desk: [golden-hour.rookiecoders.tech](https://golden-hour.rookiecoders.tech)
- City event callback: `https://web-production-870a95f1.up.railway.app/events`
- Deployed version: the tip of `main`. Judge access is provided separately.

## Architecture

One Rust/Axum service accepts City webhooks, runs background replay and case processing, and serves a static TypeScript desk at `/` (plus an alternate React/Vite console at `/console`) and its JSON API. One PostgreSQL database stores the event journal, replay cursors, action receipts, rule cards, AI spend, and bank-scoped case records. Both HTTPS hosts reach the same service. The desk never talks directly to City or an AI provider.

![System architecture](diagrams/architecture.svg)

### Twelve steps from event to case record

![Decision flow](diagrams/decision-flow.svg)

1. **Intake.** Authenticate `POST /events`; journal valid events before acknowledgment. Deduplicate by source, run and sequence number. Replay requests fill gaps using the last contiguous cursor.
2. **Luna reader.** Read caller text and permitted attachments as untrusted evidence. Check extracted references against the inputs; a claim is not proof.
3. **Link and verify.** Check ownership, locate the claimed transfer in bank records and connect related cases that share a verified receiving account or a downstream suspected or passed account.
4. **Trace and score.** Attribute funds in a run-scoped FIFO ledger across splits, merges and cash-out. Use independent signals such as rapid pass-through, an unusually large first-time credit, or money arriving straight from an account already rated involved. Shops and earlier dealings weigh against a hold.
5. **Judge ambiguity.** GPT-6.2 Sol reviews eligible unclear cases and cites observed evidence. With `AI_DECISION_MODEL` set, OpenRouter Gemini Decision 2 can also assess eligible cases; its promotion is limited to a temporary hold, and a validated Sol honest finding vetoes it. An unavailable review is never permission for a permanent freeze of an unclear account. If Sol completes its review but stays unsure, a permanent freeze needs two independent signals and a bank release rule. An honest answer from Sol blocks that path at any confidence.
6. **Resolve rules.** Pick the approved card by bank, effective date and precedence. The background `RULE_CHANGE` queue checks live documents and holds affected decisions while a change is unresolved.
7. **Guard the money.** Rust checks rule authority, evidence, recoverable funds and available balance. Confirmation and release have their own proof requirements. Models cannot issue commands.
8. **Execute once per intent.** Persist the intent and idempotency key before sending the City write. Reuse that key on retry and reconcile ambiguous results rather than issuing a new action.
9. **Check release.** Recheck ownership, SIM-change risk and applicable proof before releasing a hold; a request alone does not authorize release.
10. **Answer safely.** Ground Bangla or English answers in permitted bank notices and verified facts. A non-owner gets a generic response; there is no disclosure of another customer's case.
11. **Keep AI failures bounded.** OpenAI is primary. Configured Meta Muse backup is eligible for supported provider failures, not missing evidence or invalid output. When an OpenAI phase, day or run limit is reached, Meta may take over under its own total limit and the shared limit per caller. Unavailable AI never bypasses the Rust guard.
12. **Project the case.** The desk shows the decision, evidence, money map and result. An approved bank sees its own case details and only redacted cross-bank legs; an administrator can inspect the broader record.

### Choices and what we rejected

| We chose | Instead of | Why |
|---|---|---|
| AI reads and gives an opinion, code moves money | An AI agent that calls the bank API itself | A caller can lie or hide instructions in a message. One wrong sentence must not move money. |
| Code settles clear accounts, GPT-6.2 Sol judges only unclear ones | Asking a strong model about every account | Lower cost, and the same input gives the same answer in clear cases. |
| GPT-6.2 Sol as the judge | Claude Sonnet 5.6 | On 12 invented thefts Sol found 11 and Sonnet 8; on 16 harder ones 5 and 4. Neither accused any of 28 honest accounts. Median 1.4 s against 4.7 s. Small samples, one run each. |
| Strict acceptance of Sol's answers | Also accepting its less certain answers | The looser filter accused 5 of 16 honest sellers in fresh invented cases. |
| No fast decision model in front of Sol | Gemini Decision 2, tried live on `test-1` and `test-2` | It froze no honest account, but both known thefts stayed missed and the cost did not fall ($0.0251 against $0.0242 on `test-1`). |
| No model of our own | A [tree model trained on invented cases](experiments/own-model/README.md) | Good on known tricks, but it flagged 27.6% of honest accounts on new ones. |
| One Rust service and one PostgreSQL database | Separate services with a queue | One place for the event log, the action keys and the records, so a restart continues from one saved state. |
| A bank sees its own customers, and only redacted legs at other banks | Full shared cases | An officer needs to know that money moved on, not who the other bank's customer is. The server filters this. |

These are small tests on cases we invented. They guided our choices, they are not accuracy claims.

### Known limits

- **One warning sign is not enough.** Without a validated `involved` finding from Sol, such an account stays unsure and is not frozen for good. In `test-4` this cost one victim 130,000 Tk. We accept that to protect honest people.
- **A freeze on two signals is not lifted automatically.** Our first assessment of that account was not honest, so bank staff must release it under the bank's release rule.
- **We do not compare a recipient's wording with the records.** Where a release rule asks for a statement, we require it and check ownership and records separately.
- **Prompt injection test on 1 January 2027:** 46 orders hidden in caller stories and officer notes never got the verdict they asked for. 4 of 16 attacks on theft cases weakened the verdict to unclear. Orders inside a PDF were not tested.
- **Open sign-up has no per-visitor rate limit.** Someone could flood sign-up with pending accounts or keep the two password-hashing slots busy. Next step: add a per-visitor rate limit at the edge.
- **Login lockouts apply per account.** Ten login attempts per minute on one account block that account for up to a minute, also for the right password; that is the trade-off for protection against guessing. Next step: add a per-visitor rate limit at the edge.
- **Post-freeze outflows can still be traced as stolen.** Money that leaves an account after our freeze can be counted as stolen, although the frozen amount was held. Traced cash-out can then be too high, and a later freeze can ask for slightly less than possible. In our live runs: 48,834 instead of 50,000 BDT.

## Stop, restart and recover

**Hosted contest system:** In Railway, open the **web** service, select its current **Active** deployment and choose **Restart**. This stops and starts the same deployed process without rebuilding it. Keep the PostgreSQL service running and leave its volume, database, City source and instance settings unchanged. Do not use Remove, Redeploy, or a new deployment to simulate a restart. After the submission cutoff, only restarting the same deployed version is permitted. See [Railway deployment actions](https://docs.railway.com/deployments/deployment-actions).

**Authorized local maintenance:** Stop the app first (`docker stop golden-hour`). If you also maintain the database, stop PostgreSQL through its own service manager (or `docker stop` for the database container), allowing clean shutdown and preserving its data directory or volume. Start PostgreSQL first; wait for `pg_isready` against the configured database, then `docker start golden-hour`. Do not recreate the database or start the app against a new empty volume.

**Verify recovery:** Check `/healthz` for liveness and `/readyz` for approved catalog readiness, then verify the same case and run advance in the desk. A committed event stays in PostgreSQL; City retains events missed during downtime and replay resumes from the saved cursor. Action intent and its key survive restart; a timeout is not proof that a write failed. The City clock keeps running, so recovery cannot regain time or guarantee a freeze before cash-out.

**Catalog readiness:** An ordinary same-source restart reuses the approved catalog without inference. An authorized pre-run source switch can reuse it without inference only if the catalog metadata and bytes match. A mismatch leaves the engine gated for that source. Operators follow the separate `AT-1500.md` procedure: snapshot, stage and review changed cards, then approve an atomic replacement between runs. Do not rehydrate as part of a restart, replace a catalog during a run, or replay historical runs across a catalog cutover.

## Four optional judge checks

| Task | Check |
|---|---|
| Private logs | During a completed authorized run, inspect operator runtime logs and search privately for a known victim phone number. It must not appear. Do not paste identifiers or logs into the portal. |
| Linked cases | Open two cases whose verified transfers share a receiver or a downstream suspected or passed account. Check the linked-case references using admin or a bank allowed to see both; inaccessible links are filtered out. |
| Money map | Open a multi-bank case. Follow transfer amounts and timestamps and compare frozen amounts against the timeline. Sign in as a bank officer and verify that other banks' customer and account details are hidden. |
| Officer corrections | Record a reason on a wrong decision as an authorized bank officer. Verify it persists after refresh. In a later case involving any account from that bank's corrected case, look for **Earlier correction considered** with the officer's note. The engine downgrades a code-only involved rating to suspected, passes up to three prior notes as untrusted caution data to Sol, and requires validated Sol involvement instead of code signals alone. A correction is never authority to change a rule or move funds. |

## Build and check

Use Docker and an authorized City API origin with a disposable PostgreSQL database. Inject `CITY_URL`, `CITY_INSTANCE`, `CITY_KEY` and `DATABASE_URL` into the shell, and set `PORTAL_ORIGIN` to the desk origin. Bootstrap judge accounts with `ADMIN_EMAIL` / `ADMIN_PASSWORD`, `BCB_EMAIL` / `BCB_PASSWORD` and `NEON_EMAIL` / `NEON_PASSWORD` as needed. Keep all values outside Git.

```sh
docker build -t golden-hour .
docker run -d --name golden-hour -p 8080:8080 \
  -e CITY_URL -e CITY_INSTANCE -e CITY_KEY -e DATABASE_URL -e PORTAL_ORIGIN \
  -e ADMIN_EMAIL -e ADMIN_PASSWORD -e BCB_EMAIL -e BCB_PASSWORD \
  -e OPENAI_API_KEY -e AI_SMALL_MODEL -e AI_STRONG_MODEL \
  -e NEON_EMAIL -e NEON_PASSWORD golden-hour
curl -fsS http://127.0.0.1:8080/healthz
```

Unauthenticated `POST /events` should return `401`. This is a liveness check, not a processed case. A fresh database is not catalog-ready until an operator approves its City catalog. For an authorized AI run, set the intended model IDs and explicitly configure the run and daily budgets. To type-check and bundle only the desk, run `npm ci && npm run build` from `web/`. For Rust tests use `cargo test --locked`; database-backed tests marked ignored require a disposable database. SQLx tests use `DATABASE_URL`; intake and portal test helpers use `TEST_DATABASE_URL`.

## Dependencies, AI and credits

- Rust crates: Axum, Tokio, SQLx, Reqwest, Serde, Chrono, Argon2, lopdf, Base64, getrandom, SHA-2 and subtle; Tower for tests. See [Cargo.toml](Cargo.toml) and [Cargo.lock](Cargo.lock).
- Frontend: TypeScript, tsc-rs, esbuild and open Fontsource font packages for `/` ([web/package.json](web/package.json), [web/package-lock.json](web/package-lock.json)); React 19, Vite, Lucide icons and Inter for the alternate `/console` ([console/package.json](console/package.json), [console/package-lock.json](console/package-lock.json)). Runtime infrastructure: PostgreSQL and Railway; the [Dockerfile](Dockerfile) builds both frontends and the Rust binary.
- Runtime models: OpenAI GPT-6 Luna (`gpt-6-luna`) for claim reading, rule extraction and phrasing; GPT-6.2 Sol (`gpt-6.2-sol`) for ambiguous judgments. The optional OpenRouter Gemini Decision 2 route requires `AI_DECISION_MODEL` and `OPENROUTER_API_KEY`. The Meta backup supports Muse Spark and Muse Ember via `META_MODEL`. Model access is metered by PostgreSQL spend limits. No development proxy is used in the live app.
- Build assistance: OpenAI Codex, OpenAI Daybreak (security scan: no critical or high findings on `a74fd0e`; later commits are not scanned), Anthropic Claude and Google Gemini were used for coding and review. The interface style follows Bonsai and Linear; neither is a runtime dependency.
- Rejected alternative: our [synthetic tree-model experiment](experiments/own-model/README.md) looked strong on familiar patterns, but on held-out patterns it confidently flagged 27.6% of honest accounts in the synthetic evaluation. It is not part of the deployed system.
- Domain source: RUET CSE Fest 2K27 Byte City Mission 02 statement, rulebook and City API documentation. The repository does not include organizer images or private datasets.
