import os,re,sys,collections
root=os.path.expanduser('~/Projects/ngvoicu/consensflow/crates/cf-engine')
RD=re.compile(r'screen|shows\(|drawn|paste|Pasted|[^a-z]Enter|unsent|dialog|trust|input_box|box_read|receipt|loses_a_line|unread\(|cannot_tell|asks_to_trust|recorded_as_sent|Escape|press_|snapshot|at_prompt|header|quiet|human_typed|typed|window_went_with|marker|arrival|stale_box|privacy|tcc',re.I)
CTX=re.compile(r'Context|context\.|testing::|Fakes|adapter')
TR=re.compile(r'trace|departure|replay|golden',re.I)
files=[]
for dp,dn,fn in os.walk(root):
    if '/target' in dp: continue
    for f in fn:
        if not f.endswith('.rs'): continue
        p=os.path.join(dp,f); rel=os.path.relpath(p,root)
        if rel.startswith('tests/') or rel.endswith('tests.rs') or '/tests/' in rel: files.append(p)
tot=collections.Counter(); per=collections.defaultdict(collections.Counter)
trace=collections.Counter()
for p in files:
    rel=os.path.relpath(p,root)
    lines=open(p,errors='replace').read().split('\n')
    n=len(lines)
    # find test fns
    idx=[i for i,l in enumerate(lines) if re.match(r'\s*#\[(tokio::)?test',l)]
    covered=0
    for k,i in enumerate(idx):
        # fn start: next 'fn' line
        j=i
        while j<n and not re.match(r'\s*(async\s+)?fn ',lines[j]): j+=1
        # end: next test attr or EOF; trim at closing brace at same indent
        indent=len(lines[j])-len(lines[j].lstrip())
        e=j+1
        while e<n and not (lines[e].startswith(' '*indent+'}') and len(lines[e])-len(lines[e].lstrip())==indent): e+=1
        body='\n'.join(lines[i:e+1]); sz=e+1-i
        covered+=sz
        pile='R' if RD.search(body) else ('B' if CTX.search(body) else 'N')
        tot[pile]+=sz; per[rel][pile]+=sz
        if TR.search(body): trace[pile]+=sz
    rest=n-covered
    # helpers / fixtures lines: attribute to 'H' (shared helpers used by tests)
    tot['H']+=rest; per[rel]['H']+=rest
print(dict(tot), sum(tot.values())); print('trace-mentioning', dict(trace))
for rel,c in sorted(per.items(), key=lambda kv:-sum(kv[1].values()))[:0]: pass
rs=[(sum(c.values()),rel,dict(c)) for rel,c in per.items() if c['R']>0.5*sum(c.values())]
print('files mostly R:',len(rs), sum(x[0] for x in rs))
