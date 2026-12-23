import json, socket, sys, time
def conn(path, timeout=30):
    deadline = time.time() + timeout
    while True:
        try:
            s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); s.connect(path); break
        except OSError:
            if time.time() > deadline: raise
            time.sleep(0.2)
    f = s.makefile("rw")
    def read():
        while True:
            m = json.loads(f.readline())
            if "event" not in m: return m
    read()
    def cmd(name, **a):
        f.write(json.dumps({"execute": name, "arguments": a}) + "\n"); f.flush()
        r = read()
        if "error" in r: raise RuntimeError(str(r["error"]))
        return r.get("return")
    cmd("qmp_capabilities")
    return cmd
if __name__ == "__main__":
    cmd = conn(sys.argv[1])
    op = sys.argv[2]
    if op == "shot":
        cmd("screendump", filename=sys.argv[3], format="png")
    elif op == "keys":
        for combo in sys.argv[3:]:
            keys = [{"type": "qcode", "data": k} for k in combo.split("-")]
            cmd("send-key", keys=keys); time.sleep(0.15)
    elif op == "type":
        m = {" ": "spc", "\n": "ret", ".": "dot", "/": "slash", "-": "minus", ">": "shift-dot", "~": "shift-grave_accent", "_": "shift-minus", "'": "apostrophe", '"': "shift-apostrophe", ":": "shift-semicolon", ";": "semicolon", "|": "shift-backslash", "=": "equal", ",": "comma", "(": "shift-9", ")": "shift-0", "$": "shift-4", "*": "shift-8"}
        for ch in sys.argv[3]:
            if ch in m: k = m[ch]
            elif ch.isupper(): k = "shift-" + ch.lower()
            else: k = ch
            cmd("send-key", keys=[{"type": "qcode", "data": x} for x in k.split("-")]); time.sleep(0.08)
    elif op == "quit":
        cmd("quit")
    elif op == "powerdown":
        cmd("system_powerdown")
    elif op == "reset":
        cmd("system_reset")
