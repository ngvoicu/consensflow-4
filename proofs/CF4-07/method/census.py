import os,sys,re,json,collections
root=sys.argv[1]
CRATE_DIRS=[d for d in ['crates/'+x for x in sorted(os.listdir(os.path.join(root,'crates')))]+['tools/cf-publish','tools/cf-release','tools/xtask','app/src-tauri']]
def walk(base):
    out=[]
    for dp,dn,fn in os.walk(base):
        dn[:]=[d for d in dn if d not in ('target','node_modules','.git','.cache','test-results','dist','vendor')]
        for f in fn: out.append(os.path.join(dp,f))
    return out
cfg_test=re.compile(r'^\s*#\[cfg\((test|all\(test[^\n]*\)|any\(test[^\n]*\))\)\]\s*$')
modre=re.compile(r'^\s*(pub(\([a-z]+\))?\s+)?mod\s+([a-z_0-9]+)\s*;')
def split_inline(text):
    lines=text.split('\n')
    if lines and lines[-1]=='': lines=lines[:-1]
    code=0;test=0;i=0;n=len(lines)
    while i<n:
        if cfg_test.match(lines[i]) and i+1<n and re.match(r'\s*(pub(\([a-z]+\))?\s+)?mod [a-z_0-9]+ \{\s*$',lines[i+1]):
            indent=len(lines[i])-len(lines[i].lstrip())
            j=i+2
            while j<n and not (lines[j].startswith(' '*indent+'}') and (len(lines[j])-len(lines[j].lstrip()))==indent): j+=1
            test+=j-i+1; i=j+1
        else: code+=1; i+=1
    return code,test
res={}
for cd in CRATE_DIRS:
    base=os.path.join(root,cd)
    files=[p for p in walk(base) if p.endswith('.rs')]
    testmods=set()
    for p in files:
        rel=os.path.relpath(p,base)
        text=open(p,encoding='utf-8',errors='replace').read().split('\n')
        d=os.path.dirname(p); b=os.path.basename(p)
        moddir=d if b in ('lib.rs','main.rs','mod.rs') else os.path.join(d,b[:-3])
        for i,l in enumerate(text[:-1]):
            if cfg_test.match(l):
                m=modre.match(text[i+1])
                if m:
                    name=m.group(3)
                    testmods.add(os.path.join(moddir,name+'.rs')); testmods.add(os.path.join(moddir,name,'mod.rs')); testmods.add(os.path.join(moddir,name)+'/')
    def is_testmod(p):
        for t in testmods:
            if t.endswith('/'):
                if p.startswith(t): return True
            elif p==t: return True
        return False
    def is_test_path(rel):
        parts=rel.split('/'); b=parts[-1]
        if 'tests' in parts[:-1] or 'testing' in parts[:-1]: return True
        return b=='tests.rs' or b.endswith('_tests.rs') or b.endswith('_test.rs')
    rows=[]
    for p in files:
        rel=os.path.relpath(p,base)
        text=open(p,encoding='utf-8',errors='replace').read()
        nl=text.count('\n')+(0 if text.endswith('\n') or not text else 1)
        if is_test_path(rel) or is_testmod(p):
            rows.append((rel,0,nl,'file'))
        else:
            c,t=split_inline(text)
            rows.append((rel,c,t,'inline'))
    res[cd]=rows
json.dump(res,open('census.json','w'))
tot=collections.OrderedDict()
print(f"{'crate':24} {'code':>8} {'tests':>8}   chief-rule-code")
for cd,rows in res.items():
    code=sum(r[1] for r in rows); test=sum(r[2] for r in rows)
    chief=sum(r[1]+(r[2] if r[3]=='inline' else 0) for r in rows)
    print(f"{cd:24} {code:8} {test:8}   {chief}")
