import re,sys,os,json
E=os.path.expanduser('~/Projects/ngvoicu/consensflow/crates/cf-engine/src')
res=json.load(open('census.json'))
def code_ranges(path):
    """line numbers (1-based) inside inline cfg(test) modules"""
    t=open(path,errors='replace').read().split('\n'); skip=set(); i=0
    while i<len(t):
        if re.match(r'\s*#\[cfg\(test\)\]\s*$',t[i]) and i+1<len(t) and re.match(r'\s*(pub\s+)?mod [a-z_0-9]+ \{',t[i+1]):
            ind=len(t[i])-len(t[i].lstrip()); j=i+2
            while j<len(t) and not (t[j].startswith(' '*ind+'}') and len(t[j])-len(t[j].lstrip())==ind): j+=1
            skip.update(range(i+1,j+2)); i=j+1
        else: i+=1
    return t,skip
FN=re.compile(r'^(\s*)(pub(\([^)]*\))?\s+)?(async\s+)?(const\s+)?(unsafe\s+)?fn\s+([A-Za-z_0-9]+)')
RN=re.compile(r'hand_first|enter|press|paste|box|screen|drawn|dialog|trust|arrival|rest\b|interrupt|untouched|snapshot|quiet|unsent|escape|may_press|clear_box|settle_look|look|typed|header|proof|receipt|unproven|marker|pieces',re.I)
RD=re.compile(r'screen|paste|Enter\b|drawn|snapshot|press|dialog|unsent|input box|box|keys|pane host|tail',re.I)
def funcs(path):
    t,skip=code_ranges(path); n=len(t); out=[]
    i=0
    while i<n:
        m=FN.match(t[i])
        if m and (i+1) not in skip:
            # find body: first '{' at/after i ; match braces
            depth=0; started=False; j=i
            while j<n:
                line=re.sub(r'"(\\.|[^"\\])*"','""',t[j]); line=re.sub(r"'(\\.|[^'\\])'","''",line); line=line.split('//')[0]
                for ch in line:
                    if ch=='{': depth+=1; started=True
                    elif ch=='}': depth-=1
                if started and depth<=0: break
                if not started and line.rstrip().endswith(';'): break
                j+=1
            # doc
            d=[];k=i-1
            while k>=0 and (t[k].strip().startswith('///') or t[k].strip().startswith('#[')):
                if t[k].strip().startswith('///'): d.append(t[k].strip()[3:])
                k-=1
            doc=' '.join(reversed(d))
            out.append((i+1,m.group(7),j-i+1,doc,'\n'.join(t[i:j+1])))
            i=j+1
        else: i+=1
    return out
def tag(name,doc,body):
    s=0
    if RN.search(name): s+=2
    s+=min(3,len(RD.findall(doc)))
    return 'R' if s>=2 else 'B'
if __name__=='__main__':
    mod=sys.argv[1]; minsz=int(sys.argv[2]) if len(sys.argv)>2 else 25
    p=os.path.join(E,mod+'.rs'); tot={'R':0,'B':0}
    for ln,name,sz,doc,body in funcs(p):
        tg=tag(name,doc,body); 
        if sz>=minsz: print(f"{ln:5} {tg} {name} ({sz}) {doc[:100]}")
