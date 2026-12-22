import os
import socket
import sys

args = sys.argv[1:]
path = args[-1]
assert args[0] == "-stdoutpipe", args
flags = int(args[args.index("-o") + 1])
if "-extauth" in args:
    form = sys.stdin.buffer.read(32)
    assert len(form) == 32, len(form)
if os.path.basename(path).startswith("deny"):
    sys.stderr.write("fake authopen: denied\n")
    sys.exit(1)
fd = os.open(path, flags)
sock = socket.socket(fileno=1)
socket.send_fds(sock, [b"\x00"], [fd])
