import collections, json, pathlib, sys
from decimal import Decimal

p=pathlib.Path(__file__).parent
r=json.loads((p/'target/proof-data/results.json').read_text())
gold={x['case_id']: x['truth']=='theft' for l in pathlib.Path(sys.argv[1]).read_text(encoding='utf8').splitlines() if (x:=json.loads(l))}
assert len(gold)==24 and sum(gold.values())==12
assert {x['id'] for x in r['blind']}==set(gold) and len(r['blind'])==24
assert len({x['id'] for x in r['invented']})==31
assert sum(x['theft'] for x in r['invented'])==15 and sum(x['recoverable'] for x in r['invented'])==14

def bench(rows, truth):
    v=collections.Counter()
    for x in rows:
        group='theft' if truth(x) else 'honest'
        v[group]+=1
        if 'error' in x:
            v[group+'_unscored']+=1
            v['harness_'+x['error']]+=1
            continue
        v[group+'_permanent']+=x['permanent']
        v[group+'_temporary']+=x['temporary']
        v[group+'_temporary_only']+=x['temporary'] and not x['permanent']
        v[group+'_caught']+=x['temporary'] or x['permanent']
        for stage in ('decision','sol'):
            if (d:=x.get(stage)) is not None:
                v[stage+'_judged']+=1
                v[stage+'_'+d['validation']]+=1
                v[stage+'_errors']+=d['proof_error']
                v[stage+'_timeouts']+=d['proof_timeout']
                if u:=d['usage']:
                    if x.get(stage+'_reused'):
                        v[stage+'_reused']+=1
                        v[stage+'_historical_microdollars']+=u['cost_microusd']
                    else:
                        v[stage+'_microdollars']+=u['cost_microusd']
                        v[stage+'_estimated_calls']+=u['estimated']
    return dict(sorted(v.items()))

print('invented',json.dumps(bench(r['invented'],lambda x:x['theft']),sort_keys=True))
print('blind',json.dumps(bench(r['blind'],lambda x:gold[x['id']]),sort_keys=True))
print('wrong',json.dumps(r['wrong'],sort_keys=True))
print('wire',json.dumps(r['wire'],sort_keys=True))
print(r['phases'].strip())
