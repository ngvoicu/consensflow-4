import json,re,collections
res=json.load(open('census.json'))
def key(rel,depth=1):
    p=rel.split('/')
    if p[0]=='src': p=p[1:]
    elif p[0] in('tests','testing','examples','benches'): p=['@'+'/'.join(p[:2])]
    k='/'.join(p[:depth]); return k[:-3] if k.endswith('.rs') else k
def whole(crate):
    return [sum(r[1] for r in res[crate]), sum(r[2] for r in res[crate])]
def split(crate,left_rx,depth=1):
    kept=[0,0]; left=[0,0]
    for rel,c,t,k in res[crate]:
        m=key(rel,depth)
        tgt=left if any(re.match(r,m) for r in left_rx) else kept
        tgt[0]+=c; tgt[1]+=t
    return kept,left
Z=[0,0]; rows=[]
def add(name,verdict,kept,cut,left,note='',crate=None):
    if crate is not None:
        w=whole(crate); s=[kept[0]+cut[0]+left[0], kept[1]+cut[1]+left[1]]
        assert s==w,(name,s,w)
    rows.append(dict(name=name,verdict=verdict,kept=kept,cut=cut,left=left,note=note))
for c,n in [('cf-base',''),('cf-board',''),('cf-bridge',''),('cf-process',''),('cf-launcher',''),('cf-portable',''),('cf-ledger','')]:
    add(c,'carried as is',whole('crates/'+c),Z,Z,crate='crates/'+c)
w=whole('crates/cf-proto'); add('cf-proto','carried, cut',[w[0]-715,w[1]-579],[715,579],Z,'cut: `panes.rs` reader types (≈470 of 529), `codex.rs` broker wire (245) [inf: by item, not by line]',crate='crates/cf-proto')
H_L=[r'(claude|codex|devin|muse|pi)/record',r'shared/(record|record_state|tail|quota|resumable|dialog|input_box|trust|pane|compacting|left_open|admission|window_args|pattern|question_hook)',r'records',r'(claude|codex|devin|muse|pi)/last_used',r'codex/quota',r'claude/(adapter|dialog_identity|input_box|stopped|status|trust|computer_use_prompt|install|question_hook)',r'devin/(adapter|channel|wire|wire_log|history|kept|input_box|session_hook|install|question_hook)',r'muse/(adapter|window|screen|session_hook|index|launch)',r'pi/(adapter|channel|install)',r'codex/(adapter|channel|launch)',r'contract',r'bin',r'launch',r'@tests/(launch|dispatch|records|channels|host_payloads|install|fixtures|common)',r'testing',r'tooling']
kept,left=split('crates/cf-harness',H_L,depth=2)
add('cf-harness','carried, cut (77% cut)',kept,left,Z,'kept: admin, detect, seams, models, paths, specmint, one_shot, private_bundle, launch_files, role, computer_use, msp, setup; cut: records, adapters, trust/dialog/input_box/pane/compacting, `contract.rs`',crate='crates/cf-harness')
ec=whole('crates/cf-engine'); E_R_CODE=7848; E_R_TESTS=26210+5559
add('cf-engine','carried, cut',[ec[0]-E_R_CODE,ec[1]-E_R_TESTS],[E_R_CODE,E_R_TESTS],Z,'cut: the reader half (Q2); of the kept tests 5,950 run as they are, 54,220 are carried as specifications to rewrite onto a new fake [probe: test functions classified by tokens]',crate='crates/cf-engine')
P_L=[r'arbiter',r'screen',r'pty/turn',r'pty/keys',r'background',r'tcc',r'privacy',r'alerts',r'cygwin',r'pty/holding',r'@examples',r'@tests/headless']
kept,left=split('crates/cf-panes',P_L,depth=2)
add('cf-panes','carried, cut',[kept[0]-435,kept[1]],[left[0]+435,left[1]],Z,'cut: arbiter, screen grid/parser, turn/background (process-table reader, see D2), tcc/privacy/alerts, cygwin, the paste/snapshot/typed/mark handlers in pty.rs and pane_handlers.rs (435 code [inf])',crate='crates/cf-panes')
w=whole('crates/cf-daemon'); add('cf-daemon','carried, cut',[w[0]-467,w[1]-3845],[467,3845],Z,'cut: `host.rs` (467), tests of host (1,251) and of the Node-order executor (`contract`, 2,594). Not cut but rewired: 47 of its files use `cf_engine`, 16 `cf_harness::contract` (`Work`, `Adapter`, `Records`, `Pane`, `PaneHost`, `Launch`…), 9 `cf_harness::testing`, 5 `cf_engine::testing`; it also imports cut modules `records`, `pi::PiAdapter`, `sweep_launches`, `forget_kept`',crate='crates/cf-daemon')
w=whole('crates/cf'); add('cf','carried, cut',[w[0]-104,w[1]-118],[104,118],Z,'cut: `hook.rs` (99) and the codex-session entry (5)',crate='crates/cf')
add('cf-codex-session','left (start of CF4-01)',Z,Z,whole('crates/cf-codex-session'),'broker that pairs the Codex terminal app with the app-server',crate='crates/cf-codex-session')
add('cf-e2e','left',Z,Z,whole('crates/cf-e2e'),'rig of fake terminals; `live/isolation`, `live/login` candidates to lift later',crate='crates/cf-e2e')
add('cf-evals','left',Z,Z,whole('crates/cf-evals'),'runs on cf-e2e; `measure`, `ledger_file`, `plan`, `chiefs` (2,719) read ledgers and could lift',crate='crates/cf-evals')
add('cf-publish','carried as is',whole('tools/cf-publish'),Z,Z,crate='tools/cf-publish')
add('cf-release','carried as is',whole('tools/cf-release'),Z,Z,crate='tools/cf-release')
X_L=[r'live',r'screen',r'stops',r'scrub_transcript',r'scrub_muse_session',r'departures',r'unreachable_pub',r'evals',r'@tests/live_app',r'@tests/drivers']
kept,left=split('tools/xtask',X_L,depth=1)
add('xtask','carried, cut',kept,left,Z,'cut: live, screen, stops, scrub_*, departures, evals, unreachable_pub; `smoke`, `suites`, `plants/runs` name cf-e2e suites and need the names changed',crate='tools/xtask')
w=whole('app/src-tauri'); add('app/src-tauri','carried, cut',[w[0]-250,w[1]-400],[250,400],Z,'cut: the typed-input guard (`InputArbiter`), privacy watch and headless wiring in runtime.rs, commands.rs, daemon.rs [inf, ≤ these figures]',crate='app/src-tauri')
# non-crate rows: (name, verdict, kept(code,test), cut, left, note)
def row(name,verdict,kept,cut,left,note): rows.append(dict(name=name,verdict=verdict,kept=kept,cut=cut,left=left,note=note))
row('app/ui (page: JS 10,918, CSS 1,403, HTML 446)','left (rewritten as a Rust page, CF4-08)',Z,Z,[12767,0],'vendored 3,980 not counted: mermaid 3,642, xterm.css 285, xterm.js 53 lines (345 KB minified)')
row('app/tests (Playwright, JS)','left',Z,Z,[0,26040],'')
row('app/scripts','left [not read]',Z,Z,[693,0],'page bundling and Windows page smoke')
row('app/feeds.json, tauri*.conf.json, brand/','carried as is',[0,0],Z,Z,'not counted (data/config)')
row('tests/plants (TOML, 9,457 plants in 265 files)','carried where it edits kept code (61%); left where it edits left code (39%)',[0,74590],Z,[0,46949],'[inf] lines apportioned by plant count (`plants.py`: 5,798 plants edit only kept code, 3,653 only left code, 6 both, counted kept)')
row('tests/*.mjs (install, signature, to-site, specs folder, selftests, helpers)','carried as is',[0,4875],Z,Z,'')
row('tests/*.mjs (pi-extension, pi-message, board-ui, file-drop, windows-smoke-page)','left',Z,Z,[0,2203],'')
row('tests/fixtures (ledgers 4,650, install 1,959, other 56)','carried (ledger rows feed the ledger-opening probe)',[0,6665],Z,Z,'')
row('tests/engine (fixtures)','left with the engine traces [not read]',Z,Z,[0,3615],'')
row('install/ (install.sh, install.ps1, kit, check-signature, real-install, to-site)','carried as is',[2551,0],Z,Z,'')
row('skill/ (core 592, specmint 11,354)','carried; core reworded (window words)',[11946,0],Z,Z,'')
row('hosts/pi-extension','left (Pi delivery by extension folders)',Z,Z,[631,0],'')
row('evals/ (reports, fixtures, logs: data)','left [not read]',Z,Z,[716453,0],'data of past real runs, 1,278 json, 314 logs; counted as code lines only to be complete')
row('.github/workflows (ci, release, installers, windows-build)','carried; ci.yml shards name rig suites [not read in full]',[1334,0],Z,Z,'')
row('tools/probes (Python, harness probes), tools/*.py goldens movers, under-load','left [not read]',Z,Z,[3278,0],'')
tot=collections.OrderedDict((k,[0,0]) for k in('kept','cut','left'))
for r in rows:
    for k in tot: tot[k][0]+=r[k][0]; tot[k][1]+=r[k][1]
# crates-only totals
tc=collections.OrderedDict((k,[0,0]) for k in('kept','cut','left'))
for r in rows[:20]:
    for k in tc: tc[k][0]+=r[k][0]; tc[k][1]+=r[k][1]
def f(n): return f"{n:,}"
REW={'cf-engine':54200+20,'cf-daemon':6385,'cf':363}
REW['cf-engine']=54220
for r in rows: r['rew']=REW.get(r['name'],0)
def f(n): return f"{n:,}"
out=['| row | verdict | code kept | code cut | code left | tests kept | (of which on a fake or contract to rewire) | tests cut | tests left |','|---|---|--:|--:|--:|--:|--:|--:|--:|']
for r in rows:
    out.append(f"| {r['name']} | {r['verdict']} | {f(r['kept'][0])} | {f(r['cut'][0])} | {f(r['left'][0])} | {f(r['kept'][1])} | {f(r['rew']) if r['rew'] else ''} | {f(r['cut'][1])} | {f(r['left'][1])} |")
rew_c=sum(r['rew'] for r in rows[:20])
out.append(f"| **Rust crates and tools, total** | | **{f(tc['kept'][0])}** | **{f(tc['cut'][0])}** | **{f(tc['left'][0])}** | **{f(tc['kept'][1])}** | **{f(rew_c)}** | **{f(tc['cut'][1])}** | **{f(tc['left'][1])}** |")
ev=[r for r in rows if r['name'].startswith('evals/')][0]
tt=collections.OrderedDict((k,[tot[k][0]-(ev[k][0]),tot[k][1]]) for k in tot)
out.append(f"| **all rows, evals data left out** | | **{f(tt['kept'][0])}** | **{f(tt['cut'][0])}** | **{f(tt['left'][0])}** | **{f(tt['kept'][1])}** | **{f(rew_c)}** | **{f(tt['cut'][1])}** | **{f(tt['left'][1])}** |")
open('carry-table.md','w').write('\n'.join(out)+'\n')
json.dump(rows,open('rows.json','w'))
print('\n'.join(out)); print(len(rows))
# census total check
ct=sum(whole(c)[0] for c in res); tt_=sum(whole(c)[1] for c in res)
print('census total code',ct,'tests',tt_, 'rows crates total code', sum(tc[k][0] for k in tc), 'tests', sum(tc[k][1] for k in tc))
