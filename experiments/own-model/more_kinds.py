"""Does predicting more kinds of cases, or more data, fix the unseen kinds?"""
import sys,random,numpy as np
from sklearn.ensemble import HistGradientBoostingClassifier as H
from make_data import gen,MULE,OK
from train import XY
def make(kinds,n,seed):
    r=random.Random(seed);m=[k for k in kinds if k in MULE];o=[k for k in kinds if k in OK];R=[]
    for i in range(n):
        k=r.choice(r.choice([m,o]));d,_,_=gen(r,k);R.append({"mule":int(k in MULE),"features":d})
    return XY(R)
k,n=int(sys.argv[1]),int(sys.argv[2]);A=[];C=[];F=[]
for s in range(8):
    r=random.Random(100+s);nm=max(1,min(5,round(k*6/15)));m=r.sample(MULE,nm);o=r.sample(OK,min(8,k-nm));rest=[x for x in MULE+OK if x not in m+o]
    X,Y=make(m+o,n,s);mod=H(max_iter=120,max_depth=4,random_state=0).fit(X,Y);x,y=make(rest,1500,900+s);p=mod.predict_proba(x)[:,1]
    A.append(np.mean((p>=.5)==y));C.append(np.mean(p[y==1]>=.75));F.append(np.mean(p[y==0]>=.75))
print(f"kinds seen {k:2} | cases {n:6} | new kinds: right {np.mean(A):.0%} (from {min(A):.0%} to {max(A):.0%}) | thieves caught {np.mean(C):.0%} | honest frozen {np.mean(F):.0%}")
