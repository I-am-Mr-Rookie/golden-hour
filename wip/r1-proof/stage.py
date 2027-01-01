from pathlib import Path
import re

def splice(path, old, new):
    p = Path(path)
    s = p.read_text()
    assert s.count(old) == 1, path
    p.write_text(s.replace(old, new))

splice('src/main.rs', 'async fn main() {', '''async fn main() {
    match std::env::args().nth(1).as_deref() {
        Some("proof-serve") => return engine::proof::serve().await,
        Some("proof-check-commit1") => {
            if !engine::proof::has_commit1_citation_gate() {
                eprintln!("Candidate lacks Commit 1 Decision citation gate");
                std::process::exit(2);
            }
            return;
        }
        _ => {}
    }''')
Path('src/engine/proof.rs').write_text(Path('proof.rs').read_text())
splice('src/engine.rs', 'mod policies;', 'mod policies;\n#[path = "engine/proof.rs"]\npub(crate) mod proof;')
splice('src/engine/judgments.rs', 'fn model_data(', 'pub(super) fn model_data(')
splice('src/engine/casework.rs', '            let decision_key =', '''            if account == "BC-target"
                && let Some(file) = std::env::var_os("PROOF_CAPTURE")
            {
                let sample = json!({"key":key,"tier":tier,"signals":independent_signals,
                    "eligible":decision_candidate && rules.is_some_and(|rules| !rules.blocked &&
                        (rules.temporary.is_some() || rules.permanent.is_some() || rules.confirm.is_some())),
                    "normal_followup":independent_signals > 0 && rules.is_some_and(|rules| {
                        row.retained > 0 && rules.permanent.is_some()
                            || rules.confirm.is_some()
                                && (fraud::active_hold(current, "TEMPORARY")
                                    || row.retained > 0 && rules.temporary.is_some())
                    }),
                    "retained":row.retained,"trace":eligible_trace,
                    "evidence":inputs,"claim":crate::ai::Claim{intent:case.intent,amount:case.amount_claim,
                    language:case.language,..crate::ai::Claim::default()}});
                let path = std::path::PathBuf::from(file);
                if std::fs::read_to_string(&path).ok()
                    .and_then(|s| serde_json::from_str::<Value>(&s).ok())
                    .is_none_or(|v| v["key"] != key)
                {
                    let tmp = path.with_extension("writing");
                    std::fs::write(&tmp, sample.to_string()).expect("proof capture");
                    std::fs::rename(tmp, path).expect("proof publish");
                }
            }
            let decision_key =''')
splice('src/ai/decision.rs', '    if disposition == Disposition::Unclear || confidence < 0.75 || value.evidence_ids.is_empty() {', '''    if std::env::var_os("PROOF_MODE").is_some()
        && (disposition == Disposition::Unclear || confidence < 0.75 || value.evidence_ids.is_empty())
    {
        eprintln!("PROOF_ABSTAIN unclear={} low_confidence={} no_citation={}",
            disposition == Disposition::Unclear, confidence < 0.75, value.evidence_ids.is_empty());
    }
    if disposition == Disposition::Unclear || confidence < 0.75 || value.evidence_ids.is_empty() {''')
splice('src/ai/transport.rs', '        let response = request.send().await.map_err(network_failure)?;', '''        let proof = std::env::var_os("PROOF_MODE").is_some();
        let response = request.send().await.map_err(|error| {
            if proof {
                eprintln!("PROOF_WIRE {} {} {} false", self.name, body["model"], if error.is_timeout() { "timeout" } else { "network" });
            }
            network_failure(error)
        })?;
        if proof {
            let plan = response.headers().get("X-Proxy-Source").and_then(|v| v.to_str().ok()) == Some("plan");
            eprintln!("PROOF_WIRE {} {} {} {}", self.name, body["model"], response.status().as_u16(), plan);
        }''')

# Generate an independent copy of R6's fixture setup, dropping its seeded verdicts.
s = Path('tests/engine.rs').read_text()
start = s.rfind('#[derive(', 0, s.index('enum FraudCase'))
end = s.index('    let before = key().await.unwrap();', start)
setup = s[start:end]
setup = setup[:setup.index('    student_fee_judged_ordinary_releases_and_never_confirms:')] + setup[setup.index('\n}', setup.index('    student_fee_judged_ordinary_releases_and_never_confirms:')):]
setup = re.sub(r'(async fn )(\w+)(\(pool: PgPool\) \{\n    fraud_fixture)', r'\1proof_\2\3', setup)
setup = re.sub(r'^(    )(\w+)(: \w+, "[A-Z]+",)', r'\1proof_\2\3', setup, flags=re.M)
assert len(re.findall(r'^async fn proof_',setup,re.M)) + len(re.findall(r'^    proof_\w+:',setup,re.M)) == 31
setup = setup.replace('    let start = || {', '''    let id = format!("r6-{scenario:?}-{variation}");
    let capture = std::path::Path::new("target/proof-data").join(format!("{id}.capture"));
    let start = || {''')
setup = setup.replace('        if dual_review || scenario == FraudCase::DecisionPromote {\n            app.env("AI_DECISION_MODEL", "google/gemini-decision-2");\n        }', '''        app.env("AI_DECISION_MODEL", "google/gemini-decision-2").env("PROOF_CAPTURE", &capture);''')
setup = setup.replace('        within(|| async { assessment().await.unwrap().flatten().as_deref() == Some(tier) }).await;', '''        within(|| async { assessment().await.unwrap().flatten().as_deref() == Some(tier) }).await;
        // This change can supersede the initial capture; capture by digest, below.''')
setup = setup.replace('    let mut process = start();', '    let process = start();')
Path('tests/proof_invented.rs').write_text(s[:s.index('#[ignore')] + setup + Path('invented_tail.rs').read_text() + s[s.index('async fn lock_run('):])
