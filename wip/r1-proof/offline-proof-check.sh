#!/usr/bin/env bash
# No credentials, no provider service, no live proof entry point.
set -euo pipefail
python3 check_harness.py
bash -n run-proof.sh
if env -u PROOF_APPROVED_SHA bash run-proof.sh > /dev/null 2>&1; then
    echo 'Live script ran without an approved SHA'; exit 1
fi
python3 stage.py
export CARGO_BUILD_JOBS=12
# The baseline is deliberately required to fail the candidate citation check.
cargo test --locked --test proof_invented --no-run
if target/debug/golden-hour proof-check-commit1; then
    echo 'Unchanged baseline incorrectly passed candidate citation gate'; exit 1
else
    rc=$?; test "$rc" -eq 2
fi
cargo test --locked --bin golden-hour engine::proof::tests::unsure_reaches_sol_only_for_eligible_baseline_candidate -- --exact
name=$(docker run --rm -d -e POSTGRES_HOST_AUTH_METHOD=trust postgres:16-alpine)
trap 'docker rm -f "$name" >/dev/null' EXIT
for _ in {1..30}; do
    if docker exec "$name" pg_isready -h 127.0.0.1 -U postgres >/dev/null 2>&1; then break; fi
    sleep 1
done
awk '$1 == "\\ir" { while (getline line < $2) print line; close($2); next } { print }' check_holds.sql \
    | docker exec -i "$name" psql -U postgres -q
printf 'Postgres classifier: queued and unrelated actions excluded; dispatched temporary, direct permanent and confirm verified.\n'
