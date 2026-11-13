import json,sys,collections
res=json.load(open('census.json'))
crate=sys.argv[1]; depth=int(sys.argv[2]) if len(sys.argv)>2 else 1
rows=res[crate]
agg=collections.defaultdict(lambda:[0,0,0])
for rel,c,t,k in rows:
    parts=rel.split('/')
    if parts[0]=='src': parts=parts[1:]
    elif parts[0] in('tests','testing'): parts=['tests/'+ (parts[1] if len(parts)>2 else parts[-1])]
    key='/'.join(parts[:depth]) if len(parts)>depth else '/'.join(parts)
    key=key[:-3] if key.endswith('.rs') else key
    agg[key][0]+=c; agg[key][1]+=t; 
tot=[0,0]
for k,v in sorted(agg.items(), key=lambda kv:-(kv[1][0]+kv[1][1])):
    print(f"{k:42} code {v[0]:6} tests {v[1]:6}")
    tot[0]+=v[0]; tot[1]+=v[1]
print('TOTAL',tot)
