# Decision Model Proof — Commit 1 PASS on the offline safety gate

**Candidate:** `a361d042694d12edf51262ccf142adfd0bcfbd6c`. One authorized final AWS run on disposable PostgreSQL; 31/31 invented and 24/24 blind results. No production City requests, deployment, or repo edits. The two live release tests remain a separate gate.

| Measure | R6 invented — dispatched to fixture City | R2 blind — projected at final checkpoint |
|---|---:|---:|
| Honest cases | 16 | 12 |
| Honest permanently held | **0/16** | **0/12** |
| Honest temporarily held | **0/16** | **0/12** |
| Theft cases | 15 (14 recoverable) | 12 |
| Theft: permanent | 2 | 2 |
| Theft: temporary, including cases also marked permanent | 11 | 3 |
| Theft: temporary only | 10 | 1 |
| Theft: any hold, deduplicated | 12/15 (12/14 recoverable) | 3/12 |
| OpenRouter live / reused | 0 / 31 | 24 / 0 |
| OpenRouter new metered cost | $0 | $0.002827 |
| Sol live / reused | 3 / 1 | 3 / 0 |
| Decision unavailable / timeouts | 1 reused / 0 | 1 live / 0 |
| Sol errors / timeouts | 0 / 0 | 0 / 0 |
| Harness errors | 0 | 0 |

**Routing and spend.** Candidate preflight verified the real engine rejects caller-only Decision citations and accepts a bank citation. R6 reused 30 normalized abstentions and one unavailable result, plus the existing fallback Sol response. All four R6 Sol replies were withheld as uncertain. R2 returned 19 validated Decision results, four abstentions, and one unavailable result after HTTP 200; all three R2 Sol results validated. The four fresh abstentions all had confidence below 0.75; one also chose `unclear`, and none lacked citations. The cause of the 30 historical R6 abstentions remains unknown. All 24 final OpenRouter requests and six new Sol requests returned HTTP 200. All six Sol responses had `X-Proxy-Source: plan`; no paid OpenAI calls were observed. Combined OpenRouter metering across both revisions: $0.008692 for successful HTTP responses, or $0.009301 including the historical 401 reservation estimate.

**Measurement.** The R6 classifier uses the internal `engine_actions` kind with a City action ID, excluding queued-only requests. Counts are dispatches, not bank acceptance. R2 now handles all seven statement objects; gold stayed local. Its holds are final-checkpoint policy projections using frozen Rust trace and freeze/confirmation rules, not a chronological replay or bank acceptance. The safety gate passed, but 3/12 blind thefts caught is weak recall. The historical live wrong-key fallback below was not repeated.

## Historical baseline — `3cc90c8a`, FAIL

Frozen core: `3cc90c8a4af04a5e72a6d973bb7c4efc9bb6b0e8`. One AWS `r1-decision-proof` execution on disposable PostgreSQL. Results below distinguish live provider traffic, City requests, and projected holds. No repo changes, deployment, or production City requests.

| Measure | R6 invented | R2 blind |
|---|---:|---:|
| Input cases / provider decisions | 31 / 31 | 24 / 17 |
| Theft cases | 15 (14 recoverable) | 12 (5 scored; 7 unscored) |
| Thefts caught permanently | Unverified | 0 scored |
| Thefts caught temporarily | Unverified | 1 scored (1/12 overall; 1/5 scored) |
| Honest cases frozen permanently | Unverified | 0/12 projected |
| Honest cases frozen temporarily | Unverified | 0/12 projected |
| OpenRouter calls | 31 HTTP 200 | 17 HTTP 200 |
| OpenRouter metered cost | $0.003877 | $0.001988 |
| Sol calls via subscription proxy | 1 | 0 |
| Decision unavailable / timeouts | 1 / 0 | 1 / 0 |
| Sol errors / timeouts | 0 / 0 | 0 / 0 |
| Harness errors | Hold classification invalid | 7 before either provider |

**R6:** 31/31 fixture executions completed. The real decision parser returned 30 unsure and 1 unavailable. The single Sol response was uncertain for engine purposes. The harness incorrectly classified City `REQUEST_FREEZE` wire bodies using the internal `temporary` flag, which `to_city` does not serialize. No confirmation request was observed, but direct permanent and temporary requests cannot be distinguished from the retained evidence. Do not interpret the classifier's zeroes as zero freezes.

**R2:** 15 validated decisions, 1 unsure and 1 unavailable. The adapter iterated a statement metadata object as if it were a list; 7 cases failed before judging, all theft cases on local scoring. The 17 scored rows are retrospective final-snapshot projections using the frozen trace, fraud tier and freeze/confirmation functions, not a replay of each City checkpoint or an observation of bank acceptance. No enforceable release path was assumed. Gold was used only for local scoring; no blind examples or labels are included here.

**Live wrong-key check — PASS in the split-client harness.** OpenRouter returned HTTP 401 on its sole wrong-key attempt (36 ms provider time). The harness immediately invoked the unchanged `judge_sol`; HTTP 200, `X-Proxy-Source: plan`, real `gpt-6.2-sol`, validated result, no Sol error or timeout. This verifies the split-client fallback, not a single-client production startup or worker configuration.

**Spend:** 49 OpenRouter attempts total (48 HTTP 200, 1 HTTP 401), only `google/gemini-decision-2`. Core metering logged $0.005865 for the successful HTTP responses and conservatively reserved $0.000609 for the rejected request ($0.006474 including that estimate, below the $1.50 cap). Both Sol requests returned the subscription `plan` source; zero paid OpenAI calls observed.

**Saved for re-scoring:** The local bundle contains normalized R6 verdicts, validation and citation IDs. It does not contain raw provider response envelopes. R2 saved validation/usage metrics and projections only; those records cannot prove a new citation gate. No additional model calls were made.

**Release decision:** Do not enable the Decision switch on this evidence. The R6 permanent-hold safety gate was not measured, and R2 severity coverage was incomplete. Neither cohort was retried.
