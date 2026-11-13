import os,sys,re,json,collections
root=sys.argv[1]
def is_test_path(rel):
    parts=rel.split('/')
    base=parts[-1]
    if 'tests' in parts[:-1] or 'testing' in parts[:-1]: return True
    if base=='tests.rs' or base.endswith('_tests.rs') or base.endswith('_test.rs'): return True
    return False
def split_inline(text):
    """return (code_lines,test_lines) for a non-test rust file; inline #[cfg(test)] mod x { ... } bodies counted as test"""
    lines=text.split('\n')
    if lines and lines[-1]=='': lines=lines[:-1]
    code=0;test=0;i=0;n=len(lines)
    while i<n:
        if lines[i].strip()=='#[cfg(test)]' and i+1<n and re.match(r'\s*(pub(\([a-z]+\))? )?mod [a-z_0-9]+ \{\s*$',lines[i+1]):
            indent=len(lines[i])-len(lines[i].lstrip())
            j=i+2
            while j<n and not (lines[j].startswith(' '*indent+'}') and (len(lines[j])-len(lines[j].lstrip()))==indent): j+=1
            test+=j-i+1; i=j+1
        else:
            code+=1; i+=1
    return code,test
def walk(base):
    out=[]
    for dp,dn,fn in os.walk(base):
        dn[:]=[d for d in dn if d not in ('target','node_modules','.git','.cache','test-results','dist')]
        for f in fn: out.append(os.path.join(dp,f))
    return out
if __name__=='__main__':
    crate=sys.argv[2]
    depth=int(sys.argv[3]) if len(sys.argv)>3 else 1
    agg=collections.defaultdict(lambda:[0,0,0])
    inline_total=0
    for p in walk(os.path.join(root,crate)):
        if not p.endswith('.rs'): continue
        rel=os.path.relpath(p,os.path.join(root,crate))
        text=open(p,encoding='utf-8',errors='replace').read()
        nl=text.count('\n')+(0 if text.endswith('\n') or not text else 1)
        parts=rel.split('/')
        if parts[0]=='src':
            key='/'.join(parts[1:1+depth]) if len(parts)>1+depth else '/'.join(parts[1:])
            key=re.sub(r'\.rs$','',key)
        else:
            key=parts[0]+'/'+('/'.join(parts[1:depth]) if depth>1 and len(parts)>2 else '')
        if is_test_path(rel):
            agg[key][1]+=nl
        else:
            c,t=split_inline(text)
            agg[key][0]+=c; agg[key][2]+=t
    print(f"{'module':44} {'code':>8} {'tests-files':>12} {'inline-test':>12}")
    tc=tt=ti=0
    for k,(c,t,i) in sorted(agg.items(), key=lambda kv:-(kv[1][0]+kv[1][1]+kv[1][2])):
        print(f"{k:44} {c:8} {t:12} {i:12}")
        tc+=c;tt+=t;ti+=i
    print(f"{'TOTAL':44} {tc:8} {tt:12} {ti:12}")
