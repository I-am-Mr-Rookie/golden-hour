import collections, json, pathlib
import blind_proof as h

p = pathlib.Path(__file__).parent
cases = [json.loads(l) for l in (p/'blind-input.jsonl').read_text(encoding='utf-8').splitlines()]
meta = json.loads((p/'blind-meta.json').read_text(encoding='utf-8'))
assert len(cases) == 24 and len(meta['verified_payer_statements']) == 7
seen = collections.Counter()

def offline(role, route, body):
    if route == 'risk':
        return dict(tier='SUSPECTED', trace=True, retained=10, signals=1, eligible=True)
    if route == 'apply':
        return {'temporary': body['temporary'], 'permanent': body['permanent']}
    if (role, route) == ('decision', 'judge'):
        seen[body['id']] += 1
        return dict(validation='WITHHELD_UNCERTAIN', verdict=None, provider_unavailable=False)
    if (role, route) == ('sol', 'judge'):
        return dict(validation='VALIDATED', verdict='involved')
    if route == 'followup':
        return dict(ask=body['eligible'] and body['tier'] == 'SUSPECTED')
    raise AssertionError('unexpected route')

h.post = offline
for case in cases:
    h.blind(case, meta)
assert len(seen) == 24 and all(n == 1 for n in seen.values())
print('24/24 blind adapters reached the local decision boundary exactly once, including 7 statement objects')
