import json,re,collections
res=json.load(open('census.json'))
def rows(c): return res[c]
def key(rel,depth):
    p=rel.split('/')
    if p[0]=='src': p=p[1:]
    elif p[0] in('tests','testing','examples','benches'): p=['@'+'/'.join(p[:2])]
    k='/'.join(p[:depth]); 
    return k[:-3] if k.endswith('.rs') else k
def tally(crate, rules, default, depth=2):
    """rules: list of (regex, tag) tested on module key; tag in A,K,L (K handled by caller)"""
    out=collections.defaultdict(lambda:[0,0]); detail=collections.defaultdict(lambda:[0,0])
    for rel,c,t,k in rows(crate):
        key_=key(rel,depth); tag=default
        for rx,tg in rules:
            if re.match(rx,key_): tag=tg;break
        out[tag][0]+=c; out[tag][1]+=t
        detail[(tag,key_.split('/')[0])][0]+=c; detail[(tag,key_.split('/')[0])][1]+=t
    return out,detail
R={}
# cf-harness
H_L=[r'(claude|codex|devin|muse|pi)/record',r'shared/(record|record_state|tail|quota|resumable|dialog|input_box|trust|pane|compacting|left_open|admission|window_args|pattern|question_hook)',r'records',r'(claude|codex|devin|muse|pi)/last_used',r'codex/quota',
 r'claude/(adapter|dialog_identity|input_box|stopped|status|trust|computer_use_prompt|install|question_hook)',r'devin/(adapter|channel|wire|wire_log|history|kept|input_box|session_hook|install|question_hook)',r'muse/(adapter|window|screen|session_hook|index|launch)',r'pi/(adapter|channel|install)',r'codex/(adapter|channel|launch)',r'contract',r'bin',r'launch',r'@tests/(launch|dispatch|records|channels|host_payloads|install|fixtures|common)',r'@testing',r'tooling',r'@tests/launch']
out,det=tally('crates/cf-harness',[(r,'L') for r in H_L],'A')
R['cf-harness']=out
# cf-panes
P_L=[r'arbiter',r'screen',r'pty/turn',r'background',r'tcc',r'privacy',r'alerts',r'cygwin',r'pty/holding',r'@examples',r'@tests/headless']
outp,detp=tally('crates/cf-panes',[(r,'L') for r in P_L],'A')
R['cf-panes']=outp
for k,v in sorted(out.items()): print('harness',k,v)
for k,v in sorted(outp.items()): print('panes',k,v)
json.dump({k:{t:v for t,v in d.items()} for k,d in R.items()},open('carry_partial.json','w'))
print('harness L detail (code,tests) by module');
agg=collections.defaultdict(lambda:[0,0])
for (tag,m),v in det.items():
    if tag=='L': agg[m][0]+=v[0];agg[m][1]+=v[1]
print(dict(agg))
