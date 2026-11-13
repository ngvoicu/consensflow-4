# usage: python3 -I plants.py <cf3 repo>  — classify the plants (tests/plants/**/*.toml) by what they edit and where they run
import os,re,sys,tomllib,collections
root=sys.argv[1]
H_L=[r'(claude|codex|devin|muse|pi)/record',r'shared/(record|record_state|tail|quota|resumable|dialog|input_box|trust|pane|compacting|left_open|admission|window_args|pattern|question_hook)',r'records',r'(claude|codex|devin|muse|pi)/last_used',r'codex/quota',r'claude/(adapter|dialog_identity|input_box|stopped|status|trust|computer_use_prompt|install|question_hook)',r'devin/(adapter|channel|wire|wire_log|history|kept|input_box|session_hook|install|question_hook)',r'muse/(adapter|window|screen|session_hook|index|launch)',r'pi/(adapter|channel|install)',r'codex/(adapter|channel|launch)',r'contract',r'bin',r'launch',r'testing',r'tooling']
P_L=[r'arbiter',r'screen',r'pty/turn',r'pty/keys',r'background',r'tcc',r'privacy',r'alerts',r'cygwin',r'pty/holding']
E_L=[r'shown',r'arrival',r'pacing',r'privacy',r'host',r'testing']
X_L=[r'live',r'screen',r'stops',r'scrub_transcript',r'scrub_muse_session',r'departures',r'unreachable_pub',r'evals']
WHOLE_LEFT=('crates/cf-e2e/','crates/cf-evals/','crates/cf-codex-session/','app/ui/','app/tests/','hosts/','tools/probes/')
def mod(rel,depth=2):
    p=rel.split('/')
    if p[0]=='src': p=p[1:]
    elif p[0] in('tests','testing','examples'): return '@'+'/'.join(p[:2])
    k='/'.join(p[:depth]); return k[:-3] if k.endswith('.rs') else k
def left(path):
    if path.startswith(WHOLE_LEFT): return True
    for crate,rx in (('crates/cf-harness/',H_L),('crates/cf-panes/',P_L),('crates/cf-engine/',E_L),('tools/xtask/',X_L)):
        if path.startswith(crate):
            rel=path[len(crate):]
            m=mod(rel)
            if m.startswith('@tests/launch') and crate.endswith('harness/'): return True
            if m.startswith('@'): 
                if crate.endswith('panes/') and 'headless' in m: return True
                return False
            return any(re.match(r,m) for r in rx)
    return False
LEFTC={'cf-e2e','cf-evals','cf-codex-session'}
tot=0; files=0; byfile=collections.Counter(); plants=collections.Counter(); edits=collections.Counter()
for dp,dn,fn in os.walk(os.path.join(root,'tests/plants')):
    for f in fn:
        if not f.endswith('.toml'): continue
        p=os.path.join(dp,f); raw=open(p,encoding='utf-8').read(); n=raw.count('\n'); tot+=n; files+=1
        d=tomllib.loads(raw)
        runs=d.get('run',{}); crates=set()
        for name,v in runs.items():
            cmd=v['command'] if isinstance(v,dict) else v
            for i,t in enumerate(cmd):
                if t=='-p' and i+1<len(cmd): crates.add(cmd[i+1])
            if cmd and cmd[0]!='cargo': crates.add('<'+cmd[0]+'>')
        runclass='left-runs' if crates and crates<=LEFTC else ('kept-runs' if crates and not (crates&LEFTC) else 'mixed-runs')
        byfile[runclass]+=n
        for pl in d.get('plant',[]):
            es=pl.get('edit',[]) if isinstance(pl.get('edit'),list) else [pl.get('edit')]
            paths=[e.get('file','') for e in es if isinstance(e,dict)]
            L=[left(x) for x in paths]
            plants['left' if L and all(L) else 'mixed' if any(L) else 'kept']+=1
            for l in L: edits['left' if l else 'kept']+=1
print('files',files,'lines',tot)
print('by what the file runs (-p crates): lines',dict(byfile))
print('plants by what they edit (all edits left / some / none):',dict(plants),'total',sum(plants.values()))
print('edits left/kept:',dict(edits))
