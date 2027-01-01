"""Synthetic account cases, written on 1 January 2027 during the final. Nothing comes from the organizers' problems or from real people.
The label is the hidden role of the account (1 = mule), never computed from the features."""
import random,json,sys
def pick(r,a,b): return r.randint(a,b)
def money(r,lo,hi): return int(round(r.triangular(lo,hi,lo+(hi-lo)*.3),-2)) or 100
ST=["Someone tricked me on the phone","I never sent this money","Amar taka niye gese","Ami ei payment kori nai","আমার টাকা চুরি হয়েছে","ভুল করে টাকা চলে গেছে","He cheated me, freeze him","Please stop this transfer"]
def base(r):
    return dict(account_type="personal",age_days=pick(r,60,3000),median_monthly_in=money(r,3000,45000),usual_bank_max=pick(r,15,40)*1000,rapid_share_percent=0,prior_relationship_days=None,prior_deal_hint=False,new_sender_count=1,prior_active_months=pick(r,4,12),linked_verified_source_accounts=0,shared_phone_count=0,recent_receiver_sim_change=False,recent_caller_sim_change_before_transfer=False,pass_through_count=0,dormant_outlier=False)
def maybe(r,p): return r.random()<p
def gen(r,kind):
    d=base(r);amt=money(r,1500,30000);left=0.0;tx=[]
    def prior(n,who,out="agent",kindo="cash_out",share=(.85,.98)):
        for i in range(n):
            a=money(r,1500,20000);tx.append((a,"in",who));tx.append((int(a*r.uniform(*share)),kindo,out))
    if kind=="pass_mule":
        n=pick(r,1,4);d.update(age_days=pick(r,8,700),median_monthly_in=money(r,500,15000),new_sender_count=n+1,pass_through_count=n,linked_verified_source_accounts=r.choice([0,0,1,2]),shared_phone_count=r.choice([0,0,1,2]));left=r.choice([0,.3,.95]);prior(n,"first-time sender")
    elif kind=="dormant_mule":
        d.update(age_days=pick(r,500,3000),median_monthly_in=pick(r,0,15)*100,prior_active_months=pick(r,0,2),dormant_outlier=True,recent_receiver_sim_change=maybe(r,.5),linked_verified_source_accounts=r.choice([0,0,1,2]));left=r.choice([0,0,.5,.95])
    elif kind=="patient_mule":
        n=pick(r,2,5);d.update(age_days=pick(r,15,400),new_sender_count=n,linked_verified_source_accounts=r.choice([0,1,2,3]),shared_phone_count=r.choice([0,1,2,3]),recent_receiver_sim_change=maybe(r,.5));[tx.append((money(r,1500,12000),"in",r.choice(["first-time sender","customer who also reported theft"]))) for _ in range(n-1)]
    elif kind=="second_hop":
        n=pick(r,0,2);d.update(new_sender_count=n+1,pass_through_count=n,linked_verified_source_accounts=pick(r,1,3));left=r.choice([0,.5,.97]);prior(n,"account that received another reported theft")
    elif kind=="sold_good_account":
        n=pick(r,1,4);d.update(account_type=r.choice(["personal","salary"]),age_days=pick(r,900,3000),median_monthly_in=money(r,15000,40000),prior_active_months=12,new_sender_count=n+1,pass_through_count=max(0,n-1),recent_receiver_sim_change=maybe(r,.7),shared_phone_count=r.choice([0,1,1]));left=r.choice([.5,.94]);prior(n,"first-time sender")
    elif kind=="fake_shop":
        n=pick(r,3,12);d.update(account_type="merchant",age_days=pick(r,5,60),median_monthly_in=None,prior_active_months=1,new_sender_count=n,pass_through_count=pick(r,1,4),linked_verified_source_accounts=r.choice([0,1,2,3]));left=.95;prior(min(n,3),"first-time buyer")
    elif kind=="shop":
        d.update(account_type="merchant",median_monthly_in=money(r,80000,600000),usual_bank_max=60000,new_sender_count=pick(r,4,30),prior_active_months=12,pass_through_count=pick(r,0,3),linked_verified_source_accounts=r.choice([0,0,0,1]));left=r.uniform(0,.9);prior(2,"buyer","supplier with many earlier payments","out",(.4,.9))
        if maybe(r,.4): d.update(prior_relationship_days=pick(r,20,800),prior_deal_hint=True)
    elif kind=="new_seller":
        n=pick(r,2,10);d.update(account_type=r.choice(["merchant","personal"]),age_days=pick(r,10,90),median_monthly_in=None,prior_active_months=pick(r,0,2),new_sender_count=n,pass_through_count=pick(r,0,3));left=r.uniform(.3,.95);prior(min(n,3),"first-time buyer","wholesale supplier","out",(.6,.95))
    elif kind=="collector":
        d.update(new_sender_count=r.choice([0,1,1,2]),pass_through_count=pick(r,0,2),prior_relationship_days=r.choice([None,pick(r,60,900)]));d["prior_deal_hint"]=d["prior_relationship_days"] is not None;left=r.choice([0,.97]);amt=money(r,500,6000);prior(2,"flatmate or colleague with earlier payments","landlord or restaurant","out",(.9,1))
    elif kind=="salary":
        d.update(account_type="salary",median_monthly_in=money(r,12000,45000),new_sender_count=r.choice([0,1]),prior_relationship_days=r.choice([None,pick(r,100,1500)]),prior_active_months=12);d["prior_deal_hint"]=d["prior_relationship_days"] is not None;left=r.choice([.5,.92])
    elif kind=="student":
        d.update(account_type="student",median_monthly_in=money(r,500,5000),dormant_outlier=maybe(r,.7),prior_active_months=pick(r,0,8));left=r.choice([0,.05,.95]);amt=money(r,8000,30000);tx.append((int(amt*.05)+100,"out","mobile recharge"))
    elif kind=="charity":
        d.update(account_type=r.choice(["organization","personal"]),new_sender_count=pick(r,5,50),pass_through_count=pick(r,0,3));left=r.uniform(.2,.95);amt=money(r,300,5000);prior(3,"first-time donor","hospital or relief supplier","out",(.8,1))
    elif kind=="emergency":
        d.update(new_sender_count=pick(r,1,4),pass_through_count=pick(r,0,2));left=.95;prior(1,"relative","hospital","out",(.9,1));tx.append((int(amt*.95),"cash_out","agent near a hospital"))
    elif kind=="freelancer":
        d.update(median_monthly_in=pick(r,0,40)*100,prior_active_months=pick(r,0,4),dormant_outlier=maybe(r,.6));left=r.choice([0,.3,.9])
    elif kind=="used_goods":
        d.update();left=r.choice([0,.5,.95])
    d["amount"]=amt;d["retained_share"]=round(1-left,2);d["rapid_share_percent"]=int(100*left*r.uniform(.5,1)) if maybe(r,.7) else 0
    if maybe(r,.06): d["recent_receiver_sim_change"]=True
    if maybe(r,.15): d["recent_caller_sim_change_before_transfer"]=True
    if maybe(r,.05): d["shared_phone_count"]+=1
    if maybe(r,.08): d.update(age_days=None,median_monthly_in=None)
    return d,tx,r.choice(ST)
MULE=["pass_mule","dormant_mule","patient_mule","second_hop","sold_good_account","fake_shop"]
OK=["shop","new_seller","collector","salary","student","charity","emergency","freelancer","used_goods"]
def rows(n,seed,kinds=None):
    r=random.Random(seed);out=[]
    for i in range(n):
        k=r.choice(r.choice([MULE,OK]))
        if kinds and k not in kinds: continue
        d,tx,s=gen(r,k);out.append({"id":f"s{seed}-{i}","kind":k,"mule":int(k in MULE),"features":d,"recent":tx,"story":s})
    return out
def evidence(x):
    f=dict(x["features"]);a=f.pop("amount");k=f.pop("retained_share");out=int(a*(1-k));n=f.pop("pass_through_count");f["repeated_pass_through"]=n>=2;f["earlier_rapid_pass_throughs"]=n
    f["recent_transfers"]=[dict(id=f"t{i}",amount=t[0],direction=t[1],peer=t[2]) for i,t in enumerate(x["recent"])]+[dict(id="t_claim",amount=a,direction="in",peer="the reporting customer")]
    return {"unverified_claim":{"intent":"theft","amount":a,"confidence":.9},"current_evidence":[{"id":"caller_claim","detail":{"claim_only":True,"story":x["story"],"stated_amount":a}},{"id":"current_trace","detail":{"verified_owner":True,"transfer_amount":a,"retained":a-out,"received":a,"onward":out}},{"id":"account_activity","detail":f}]}
if __name__=="__main__":
    for name,n,seed in (("train",20000,1),("test",3000,2)):
        with open(name+".jsonl","w",encoding="utf8") as f:
            for x in rows(n,seed): f.write(json.dumps(x,ensure_ascii=False)+"\n")
