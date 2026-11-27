"""Minimal terminal renderer for reading what a recorded pane showed.

usage: render.py <raw-file> [<ms>]   (with <ms>, render the screen as it was at that time,
                                      using <raw-file>.idx written by the probe)
Not a full emulator: enough cursor/erase/scroll handling to read a full-screen TUI.
"""
import sys
import unicodedata

ROWS, COLS = 40, 120


def render(data: bytes):
    text = data.decode("utf-8", errors="replace")
    main = [[" "] * COLS for _ in range(ROWS)]
    alt = [[" "] * COLS for _ in range(ROWS)]
    st = {"scr": main, "r": 0, "c": 0, "saved": (0, 0), "top": 0, "bot": ROWS - 1, "alt": False,
          "alt_entered": 0, "sync": 0}

    def scroll_up(k=1):
        s = st["scr"]
        for _ in range(k):
            del s[st["top"]]
            s.insert(st["bot"], [" "] * COLS)

    def scroll_down(k=1):
        s = st["scr"]
        for _ in range(k):
            del s[st["bot"]]
            s.insert(st["top"], [" "] * COLS)

    i, n = 0, len(text)
    while i < n:
        ch = text[i]
        s = st["scr"]
        r, c = st["r"], st["c"]
        if ch == "\x1b":
            if i + 1 >= n:
                break
            nx = text[i + 1]
            if nx == "[":
                j = i + 2
                while j < n and not ("@" <= text[j] <= "~"):
                    j += 1
                if j >= n:
                    break
                params, fin = text[i + 2:j], text[j]
                i = j + 1
                priv = params[:1] in ("?", ">", "<", "=")
                nums = []
                for part in params.lstrip("?><=").replace(":", ";").split(";"):
                    digits = "".join(x for x in part if x.isdigit())
                    nums.append(int(digits) if digits else None)

                def arg(k, default):
                    return nums[k] if k < len(nums) and nums[k] is not None else default

                if fin in "Hf" and not priv:
                    r = min(ROWS - 1, max(0, arg(0, 1) - 1)); c = min(COLS - 1, max(0, arg(1, 1) - 1))
                elif fin == "A": r = max(0, r - arg(0, 1))
                elif fin == "B": r = min(ROWS - 1, r + arg(0, 1))
                elif fin == "C": c = min(COLS - 1, c + arg(0, 1))
                elif fin == "D": c = max(0, min(c, COLS - 1) - arg(0, 1))
                elif fin == "G": c = min(COLS - 1, max(0, arg(0, 1) - 1))
                elif fin == "d": r = min(ROWS - 1, max(0, arg(0, 1) - 1))
                elif fin == "E": r = min(ROWS - 1, r + arg(0, 1)); c = 0
                elif fin == "F": r = max(0, r - arg(0, 1)); c = 0
                elif fin == "J" and not priv:
                    m = arg(0, 0)
                    if m == 0:
                        s[r][c:] = [" "] * (COLS - min(c, COLS))
                        for rr in range(r + 1, ROWS): s[rr] = [" "] * COLS
                    elif m == 1:
                        for rr in range(0, r): s[rr] = [" "] * COLS
                        s[r][:c + 1] = [" "] * (c + 1)
                    else:
                        for rr in range(ROWS): s[rr] = [" "] * COLS
                elif fin == "K" and not priv:
                    m = arg(0, 0)
                    if m == 0: s[r][c:] = [" "] * (COLS - min(c, COLS))
                    elif m == 1: s[r][:c + 1] = [" "] * (c + 1)
                    else: s[r] = [" "] * COLS
                    s[r] = (s[r] + [" "] * COLS)[:COLS]
                elif fin == "X":
                    k = min(arg(0, 1), COLS - c)
                    if k > 0: s[r][c:c + k] = [" "] * k
                elif fin == "P":
                    k = arg(0, 1); del s[r][c:c + k]; s[r] = (s[r] + [" "] * COLS)[:COLS]
                elif fin == "@":
                    k = arg(0, 1); s[r][c:c] = [" "] * k; s[r] = s[r][:COLS]
                elif fin == "L":
                    for _ in range(arg(0, 1)):
                        if st["top"] <= r <= st["bot"]:
                            del s[st["bot"]]; s.insert(r, [" "] * COLS)
                elif fin == "M":
                    for _ in range(arg(0, 1)):
                        if st["top"] <= r <= st["bot"]:
                            del s[r]; s.insert(st["bot"], [" "] * COLS)
                elif fin == "S" and not priv: scroll_up(arg(0, 1))
                elif fin == "T" and not priv: scroll_down(arg(0, 1))
                elif fin == "r" and not priv:
                    st["top"] = max(0, arg(0, 1) - 1); st["bot"] = min(ROWS - 1, arg(1, ROWS) - 1); r = c = 0
                elif fin in "hl" and params[:1] == "?":
                    for v in nums:
                        if v in (1049, 1047, 47):
                            if fin == "h" and not st["alt"]:
                                st["alt"] = True; st["alt_entered"] += 1; st["main_pos"] = (r, c)
                                for rr in range(ROWS): alt[rr] = [" "] * COLS
                                st["scr"] = alt; r = c = 0
                            elif fin == "l" and st["alt"]:
                                st["alt"] = False; st["scr"] = main; r, c = st.get("main_pos", (0, 0))
                elif fin == "s" and not priv: st["saved"] = (r, c)
                elif fin == "u" and not priv and params == "": r, c = st["saved"]
                st["r"], st["c"] = r, c
                continue
            if nx == "]":
                j = i + 2
                while j < n and text[j] != "\x07" and not (text[j] == "\x1b" and j + 1 < n and text[j + 1] == "\\"):
                    j += 1
                if j >= n:
                    break
                i = j + 1 if text[j] == "\x07" else j + 2
                continue
            if nx in "()*+":
                i += 3; continue
            if nx == "7":
                st["saved"] = (r, c); i += 2; continue
            if nx == "8":
                st["r"], st["c"] = st["saved"]; i += 2; continue
            if nx == "M":
                if r == st["top"]: scroll_down(1)
                else: st["r"] = max(0, r - 1)
                i += 2; continue
            if nx in "P_^X":
                j = text.find("\x1b\\", i + 2)
                if j < 0:
                    break
                i = j + 2; continue
            i += 2; continue
        if ch == "\r": c = 0
        elif ch == "\n":
            if r == st["bot"]: scroll_up(1)
            else: r = min(ROWS - 1, r + 1)
        elif ch == "\b": c = max(0, min(c, COLS - 1) - 1)
        elif ch == "\t": c = min(COLS - 1, (c // 8 + 1) * 8)
        elif ch < " " or ch == "\x7f": pass
        else:
            if unicodedata.combining(ch) or ch in "‍️︎":
                i += 1; continue
            w = 2 if unicodedata.east_asian_width(ch) in ("W", "F") else 1
            if c + w > COLS:
                c = 0
                if r == st["bot"]: scroll_up(1)
                else: r = min(ROWS - 1, r + 1)
            s = st["scr"]
            s[r][c] = ch
            if w == 2 and c + 1 < COLS: s[r][c + 1] = ""
            c += w
        st["r"], st["c"] = r, c
        i += 1
    return st


def main():
    raw = open(sys.argv[1], "rb").read()
    limit = len(raw)
    if len(sys.argv) > 2:
        want = int(sys.argv[2]); limit = 0
        for line in open(sys.argv[1] + ".idx"):
            ms, seq = line.split()
            if int(ms) <= want: limit = int(seq)
            else: break
    st = render(raw[:limit])
    lines = ["".join(row).rstrip() for row in st["scr"]]
    while lines and not lines[-1]: lines.pop()
    first = next((k for k, l in enumerate(lines) if l), 0)
    print(f"--- screen ({'ALTERNATE' if st['alt'] else 'main'} buffer; alt screen entered {st['alt_entered']}x; "
          f"{limit} of {len(raw)} bytes; cursor row {st['r'] + 1} col {st['c'] + 1}) ---")
    for k, l in enumerate(lines):
        if k >= first: print(f"{k + 1:02d}| {l}")
    print("--- end ---")


main()
