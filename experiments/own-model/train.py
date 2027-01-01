import numpy as np
from sklearn.ensemble import HistGradientBoostingClassifier as H
from sklearn.linear_model import LogisticRegression as L
from sklearn.pipeline import make_pipeline
from sklearn.preprocessing import StandardScaler
from make_data import rows,MULE,OK
T=["personal","merchant","salary","student","organization"]
def vec(f):
    g=lambda k:float(f[k]) if f.get(k) is not None else np.nan
    m=g("median_monthly_in");a=g("amount")
    return [a,a/(m+500),a/(g("usual_bank_max")+1),g("retained_share"),g("rapid_share_percent"),g("age_days"),m,g("prior_relationship_days"),g("prior_deal_hint"),g("new_sender_count"),g("prior_active_months"),g("linked_verified_source_accounts"),g("shared_phone_count"),g("recent_receiver_sim_change"),g("recent_caller_sim_change_before_transfer"),g("pass_through_count"),g("dormant_outlier")]+[float(f["account_type"]==t) for t in T]
def XY(R): return np.array([vec(x["features"]) for x in R]),np.array([x["mule"] for x in R])
def rep(n,p,y,hi=.75):
    print(f"  {n}: right {np.mean((p>=.5)==y):.0%} | mules caught when sure {np.mean(p[y==1]>=hi) if (y==1).any() else float('nan'):.0%} | honest people frozen when sure {np.mean(p[y==0]>=hi) if (y==0).any() else float('nan'):.1%} | n={len(y)}")
if __name__ == "__main__":
    tr,te=rows(20000,1),rows(3000,2);X,Y=XY(tr);x,y=XY(te)
    m=H(max_iter=200,max_depth=4,random_state=0).fit(X,Y);print("same kinds as in training");rep("trees",m.predict_proba(x)[:,1],y)
    N=lambda A:np.nan_to_num(A,nan=-1);l=make_pipeline(StandardScaler(),L(max_iter=500)).fit(N(X),Y);rep("linear",l.predict_proba(N(x))[:,1],y)
    print("kinds it never saw in training (one left out at a time)")
    pp,yy=[],[]
    for k in MULE+OK:
        a=[r for r in tr if r["kind"]!=k][:8000];b=[r for r in te if r["kind"]==k];A,B=XY(a);c,d=XY(b);p=H(max_iter=120,max_depth=4,random_state=0).fit(A,B).predict_proba(c)[:,1];pp.append(p);yy.append(d)
        print(f"    {k:18} {'mule' if k in MULE else 'honest'}  right {np.mean((p>=.5)==d):.0%}  sure it is a mule {np.mean(p>=.75):.0%}")
    rep("all left-out kinds",np.concatenate(pp),np.concatenate(yy))
