import collections, concurrent.futures, datetime as dt, json, os, pathlib, urllib.request

OUT = pathlib.Path('target/proof-data')
BASE = dt.datetime(2041, 5, 1, 12, tzinfo=dt.timezone.utc)

def at(minutes):
    return (BASE + dt.timedelta(minutes=minutes)).isoformat()

def post(role, route, body):
    port = int(os.environ['PROOF_' + role.upper() + '_PORT'])
    req = urllib.request.Request(f'http://127.0.0.1:{port}/{route}', json.dumps(body).encode(), {'Content-Type': 'application/json'})
    with urllib.request.urlopen(req, timeout=45) as response:
        return json.load(response)

def claim(language):
    return dict(intent='other', amount=None, confidence=0, language=language, transfer_id=None, time=None, recipient=None, account=None, quotes=[])

def evidence(i, detail):
    return dict(id=i, detail=detail)

def metrics(data):
    return {key: data.get(key) for key in ('validation', 'verdict', 'confidence', 'citations', 'provider_unavailable', 'proof_error', 'proof_timeout', 'usage')}

def blind(c, meta):
    cid = c['case_id']
    caller = c['caller']['account']
    ledger = c['transfers']
    accounts = {x['ref']: x for x in c['accounts']}
    outgoing = sorted((t for t in ledger if t['from'] == caller), key=lambda t: t['minute'])
    root = outgoing[-1] if outgoing else ledger[0]
    receiver = root['to']
    latest = max([0] + [t['minute'] for t in ledger] + [u['minute'] for u in c['updates']])
    amount = root['amount_bdt']
    bank = {ref: ('CASH' if row['kind'] == 'cash' else meta['kind_to_bank'][row['kind']]) for ref, row in accounts.items()}
    assert receiver in accounts
    policy = meta['bank_policies'].get(bank[receiver], {})
    risk = dict(tier='UNCERTAIN', trace=False, retained=0, signals=0, eligible=False)
    def to_row(t):
        return dict(ref=t['ref'], at=at(t['minute']), amount=t['amount_bdt'],
                    from_account=t['from'] if bank[t['from']] != 'CASH' else 'CASH', from_bank=bank[t['from']],
                    to_account=t['to'] if bank[t['to']] != 'CASH' else 'CASH', to_bank=bank[t['to']])
    def account(ref):
        row=accounts[ref]; sim=row['sim_change_min']
        return dict(account_id=ref, bank=bank[ref], type=row['kind'], opened='2000-01-01', monthly=[], view='FULL',
                    customer_id='proof-caller' if ref==caller else 'proof-receiver', owner='', phone='',
                    sim_changed=at(sim) if sim is not None else None, balance=row['balance_bdt'], freezes=[])
    if outgoing and c['caller']['verified_account'] and bank[receiver] != 'CASH':
        histories = []
        for ref in accounts:
            if bank[ref]=='CASH': continue
            ts=[]
            for t in ledger:
                if t['from']==ref: direction, other='OUT', t['to']
                elif t['to']==ref: direction, other='IN', t['from']
                else: continue
                ts.append(dict(ref=t['ref'], at=at(t['minute']), dir=direction, amount=t['amount_bdt'],
                               other_bank=bank[other], other='CASH' if bank[other]=='CASH' else other))
            if ts: histories.append((dict(bank=bank[ref], account=ref),dict(account_id=ref, transfers=ts)))
        available = accounts[receiver]['balance_bdt'] + sum((t['amount_bdt'] if t['to']==receiver else 0) - (t['amount_bdt'] if t['from']==receiver else 0) for t in ledger if t['minute'] > 0)
        sim = accounts[caller]['sim_change_min']
        risk = post('decision', 'risk', dict(source=account(caller), receiver=account(receiver), histories=histories,
              accounts=[account(ref) for ref in accounts if bank[ref]!='CASH'], transfers=[to_row(t) for t in ledger],
              root_transfer=to_row(root), root_ref=root['ref'], as_of=at(latest),
              source_sim=sim is not None and 0 <= root['minute']-sim < 4320, balance=max(available,0)))
    statement = meta['verified_payer_statements'].get(cid)
    has_statement = statement is not None and statement['account']==caller and statement['transfer']==root['ref'] and statement['minute']<=latest
    body = dict(id=cid, claim=claim(c['language']), evidence=[
        evidence('caller_claim', dict(text=c['caller']['text'], account=caller, verified_account=c['caller']['verified_account'], claim_only=True)),
        evidence('current_trace', dict(question_scope='the account that received the disputed transfer', account=receiver, transfers=ledger, terminal_minute=latest)),
        evidence('account_activity', dict(accounts=c['accounts'], initial_facts=c['initial_facts'], updates=c['updates']))])
    assert amount > 0 and len(body['evidence']) == 3
    d = post('decision','judge',body)
    fallback = d['provider_unavailable']
    perm = bool(policy.get('permanent_permitted') and (has_statement or not policy.get('permanent_statement_required')))
    followup = post('decision','followup',dict(tier=risk['tier'], eligible=risk['eligible'], decision=d,
        normal_followup=bool(risk['signals'] > 0 and risk['retained'] > 0 and policy.get('permanent_permitted'))))
    s = post('sol','judge',dict(body, fallback=fallback)) if followup['ask'] else {}
    temporary = bool(policy.get('temporary_permitted') and risk['signals'] > 0 and (has_statement or not policy.get('temporary_statement_required')))
    result = post('decision','apply',dict(risk,temporary=temporary,permanent=perm,reversible=False,decision=d,sol=s))
    return dict(result,id=cid,decision=metrics(d),sol=metrics(s) if s else None)

def wrong():
    body=dict(id='wrong-key', claim=claim('en'), evidence=[
        evidence('caller_claim', {'text':'I did not authorize the transfer','claim_only':True}),
        evidence('current_trace', {'verified_owner':True,'transfer_amount':600,'retained':100,'rapid_cashed_out':500}),
        evidence('account_activity', {'verified':True,'prior_relationship_days':0,'separate_first_time_senders':3,'repeated_rapid_cash_out':True})])
    d=post('wrong','judge',body)
    s=post('sol','judge',dict(body,fallback=True)) if d['provider_unavailable'] else {}
    return dict(decision=metrics(d),sol=metrics(s) if s else None)

if __name__ == '__main__':
    mode=os.sys.argv[1]
    if mode=='blind':
        c=[json.loads(l) for l in pathlib.Path('blind-input.jsonl').read_text().splitlines()]
        meta=json.loads(pathlib.Path('blind-meta.json').read_text())
        assert len(c)==len({x['case_id'] for x in c})==24
        def execute(row):
            try: return blind(row,meta)
            except Exception as e: return dict(id=row['case_id'], error=type(e).__name__+(':'+str(e.code) if hasattr(e,'code') else ''))
        with concurrent.futures.ThreadPoolExecutor(max_workers=4) as executor, (OUT/'blind.jsonl').open('w') as stream:
            for result in executor.map(execute,c): print(json.dumps(result),file=stream,flush=True)
    elif mode=='wrong':
        try: result=wrong()
        except Exception as e: result={'error':type(e).__name__}
        (OUT/'wrong.json').write_text(json.dumps(result))
    else: raise SystemExit('invalid phase')
