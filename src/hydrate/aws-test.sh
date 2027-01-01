#!/usr/bin/env bash
# Disposable AWS test harness. Never point it at a shared or live database.
set -euo pipefail

cargo test --locked --bin golden-hour hydrate::tests 2>target/r18-build.log || {
  tail -90 target/r18-build.log
  exit 1
}

data=$(mktemp -d)
db=''
trap 'if [[ -n "$db" ]]; then docker rm -f "$db" >/dev/null 2>&1 || true; fi; rm -rf -- "${data:?}"' EXIT
db=$(docker run --rm --detach -e POSTGRES_HOST_AUTH_METHOD=trust \
  -e POSTGRES_DB=hydration_test -p 127.0.0.1::5432 postgres:16-alpine)
binding=$(docker port "$db" 5432/tcp)
for _ in {1..30}; do
  docker exec "$db" pg_isready -h 127.0.0.1 -U postgres -d hydration_test >/dev/null && break
  sleep 1
done
docker exec "$db" pg_isready -h 127.0.0.1 -U postgres -d hydration_test >/dev/null
export R18_TEST_DATABASE_URL="postgresql://postgres@$binding/hydration_test"
export R18_TEST_FIXTURES="$data"
export R5_TEST_DATABASE_URL="$R18_TEST_DATABASE_URL"
cargo test --locked --bin golden-hour hydrate::tests -- --include-ignored 2>target/r18-build.log || {
  tail -90 target/r18-build.log
  exit 1
}
cargo test --locked --bin golden-hour rules:: -- --include-ignored 2>target/r18-build.log || {
  tail -90 target/r18-build.log
  exit 1
}
