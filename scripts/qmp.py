import json
import socket
import sys
import time


class Qmp:
    def __init__(self, path, timeout=30):
        deadline = time.time() + timeout
        while True:
            try:
                self.s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
                self.s.connect(path)
                break
            except OSError:
                if time.time() > deadline:
                    raise
                time.sleep(0.2)
        self.f = self.s.makefile("rw")
        self._read()
        self.cmd("qmp_capabilities")

    def _read(self):
        while True:
            line = self.f.readline()
            if not line:
                raise EOFError("qmp closed")
            msg = json.loads(line)
            if "event" not in msg:
                return msg

    def cmd(self, name, **args):
        self.f.write(json.dumps({"execute": name, "arguments": args}) + "\n")
        self.f.flush()
        reply = self._read()
        if "error" in reply:
            raise RuntimeError(f"{name}: {reply['error']}")
        return reply.get("return")

    def shot(self, path):
        self.cmd("screendump", filename=path, format="png")

    def keys(self, *names, hold=80):
        self.cmd("send-key", keys=[{"type": "qcode", "data": n} for n in names], **{"hold-time": hold})


def main():
    sock, action = sys.argv[1], sys.argv[2]
    q = Qmp(sock)
    if action == "shot":
        q.shot(sys.argv[3])
    elif action == "keys":
        for combo in sys.argv[3:]:
            q.keys(*combo.split("+"))
            time.sleep(0.4)
    elif action == "quit":
        q.cmd("quit")


if __name__ == "__main__":
    main()
