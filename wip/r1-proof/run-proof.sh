#!/usr/bin/env bash
set -euo pipefail
umask 077
: "${PROOF_APPROVED_SHA:?Live proof requires explicit approval of a full SHA}"
[[ $PROOF_APPROVED_SHA =~ ^[0-9a-f]{40}$ ]]
[[ $(<proof-revision.txt) == "$PROOF_APPROVED_SHA" ]]
[[ -s r6-replay.json ]] || { echo 'Saved R6 results required'; exit 1; }
export PROOF_R6_REPLAY="$PWD/r6-replay.json"
mkdir -p target/proof-data
out=target/proof-data
[[ ! -e $out/started ]] || { echo 'Proof will not run twice'; exit 1; }
touch "$out/started"
db=''
pids=()
finish() {
  local rc=$?
  if ((${#pids[@]})); then kill "${pids[@]}" 2>/dev/null || true; wait "${pids[@]}" 2>/dev/null || true; fi
  if [[ -n $db ]]; then docker rm -f "$db" >/dev/null 2>&1 || true; fi
  rm -f "$out"/*.capture blind-input.jsonl blind-meta.json
  exit "$rc"
}
trap finish EXIT
python3 stage.py
printf 'Staged one-shot proof. Compiling before provider calls.\n'
CARGO_BUILD_JOBS=12 cargo test --locked --test proof_invented --no-run >"$out/build.log" 2>&1 || {
  grep -A7 -E '^error' "$out/build.log" | head -100 || true
  exit 1
}
target/debug/golden-hour proof-check-commit1
printf 'Harness compiled. Commit 1 citation gate verified. Starting disposable Postgres.\n'
db=$(docker run --rm --detach --name r1-decision-proof-db -e POSTGRES_HOST_AUTH_METHOD=trust \
    -p 127.0.0.1::5432 postgres:16-alpine 2>"$out/docker.log")
binding=$(docker port "$db" 5432/tcp)
for _ in {1..30}; do
    if docker exec "$db" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1; then break; fi
    sleep 1
done
docker exec "$db" pg_isready -h 127.0.0.1 -U postgres >/dev/null
export DATABASE_URL="postgresql://postgres@$binding/postgres" RUST_BACKTRACE=0
read -r PROOF_DECISION_PORT PROOF_SOL_PORT < <(python3 -c 'import socket; ss=[socket.socket() for _ in range(2)]; [s.bind(("127.0.0.1",0)) for s in ss]; print(*(s.getsockname()[1] for s in ss))')
export PROOF_DECISION_PORT PROOF_SOL_PORT
unset META_API_KEY META_MODEL OPENAI_API_KEY OPENAI_BASE_URL OPENAI_BENCHMARK_API_KEY AI_BENCHMARK_RUN AI_DECISION_MODEL AI_SMALL_MODEL AI_STRONG_MODEL
(
  unset AI_PROXY_KEY AI_PROXY_URL
  export PROOF_MODE=decision PORT="$PROOF_DECISION_PORT" OPENAI_API_KEY=proof-official-unused AI_DECISION_MODEL=google/gemini-decision-2
  exec target/debug/golden-hour proof-serve
) >"$out/decision.log" 2>&1 & pids+=("$!")
(
  unset OPENROUTER_API_KEY
  export PROOF_MODE=sol PORT="$PROOF_SOL_PORT" AI_BENCHMARK_RUN=golden-hour-decision-proof OPENAI_BENCHMARK_API_KEY="$AI_PROXY_KEY"
  if [[ ${AI_PROXY_URL%/} == */v1 ]]; then export OPENAI_BASE_URL="${AI_PROXY_URL%/}"; else export OPENAI_BASE_URL="${AI_PROXY_URL%/}/v1"; fi
  unset AI_PROXY_KEY AI_PROXY_URL
  export AI_STRONG_MODEL=gpt-6.2-sol AI_SMALL_MODEL=gpt-6.2-sol
  exec target/debug/golden-hour proof-serve
) >"$out/sol.log" 2>&1 & pids+=("$!")
unset AI_PROXY_KEY AI_PROXY_URL OPENROUTER_API_KEY
for port in "$PROOF_DECISION_PORT" "$PROOF_SOL_PORT"; do
  for _ in {1..40}; do
    if curl -fsS --max-time 1 "http://127.0.0.1:$port/ready" >/dev/null 2>&1; then break; fi
    sleep .25
  done
  curl -fsS --max-time 1 "http://127.0.0.1:$port/ready" >/dev/null 2>&1 || { echo 'A split client failed startup'; exit 1; }
done
count() { grep -c '^PROOF_WIRE ' "$out/$1.log" || true; }
logphase() { printf '%s OpenRouter cumulative %s; proxy cumulative %s\n' "$1" "$(count decision)" "$(count sol)" | tee -a "$out/phases.txt"; }
assert_plan() {
  if grep -E '^PROOF_WIRE openai .* [0-9]{3} false$' "$out/sol.log" >/dev/null; then
    echo 'Proxy response lacked plan source; not proceeding to another phase'; exit 1
  fi
}
printf 'Running 31 invented fixtures once.\n'
set +e
cargo test --locked --test proof_invented -- proof_ --ignored --test-threads=4 >"$out/r6.log" 2>&1
r6_status=$?
set -e
printf 'Invented fixture test exit %s; output rows %s\n' "$r6_status" "$(find "$out" -name '*.result' | wc -l)"
if ((r6_status)); then grep -E '^test .* (FAILED|ok)$|^test result:|^thread .* panicked at|^missing matching' "$out/r6.log" | tail -45 || true; fi
logphase invented
assert_plan
printf 'Running 24 blind fixtures once.\n'
python3 blind_proof.py blind
logphase blind
assert_plan
python3 - <<'PY'
import collections,json,pathlib
p=pathlib.Path('target/proof-data')
def wire(role):
    return dict(collections.Counter(' '.join(line.split()[1:]) for line in (p/(role+'.log')).read_text().splitlines() if line.startswith('PROOF_WIRE ')))
r6=[json.loads(f.read_text()) for f in p.glob('*.result')]
blind=[json.loads(l) for l in (p/'blind.jsonl').read_text().splitlines()]
wrong={}
abstain=dict(collections.Counter(line.removeprefix('PROOF_ABSTAIN ') for line in (p/'decision.log').read_text().splitlines() if line.startswith('PROOF_ABSTAIN ')))
out=dict(invented=r6,blind=blind,wrong=wrong,wire={r:wire(r) for r in ('decision','sol')}, abstain=abstain, phases=(p/'phases.txt').read_text())
(p/'results.json').write_text(json.dumps(out))
print('Sanitized evidence staged. Wire evidence:',out['wire'])
PY
assert_plan
