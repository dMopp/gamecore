# A client that misbehaves towards the GameCore socket. Started by socket.py as bob.
#
#   hang     open more connections than one user may have and leave a request unfinished
#   flood    send requests as fast as possible and never read an answer
#   garbage  send what is no request at all
#
# Prints what it observed as JSON and exits.
import json
import socket
import sys
import time

PATH = "/run/gamecore/gamecore.sock"


def connect():
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.connect(PATH)
    s.settimeout(0.2)
    return s


def read(s):
    data = b""
    try:
        while True:
            part = s.recv(65536)
            if not part:
                break
            data += part
    except OSError:
        pass
    return [json.loads(line) for line in data.split(b"\n") if line.strip()]


def errors(answers):
    return [a["error"]["data"]["name"] for a in answers if "error" in a]


mode = sys.argv[1]
if mode == "hang":
    connections = [connect() for _ in range(24)]
    time.sleep(1)
    at_once = [errors(read(s)) for s in connections]
    for s in connections:
        try:
            s.sendall(b'{"id":1,"method":"sta')
        except OSError:
            pass
    time.sleep(8)
    later = [errors(read(s)) for s in connections]
    print(json.dumps({
        "refused": sum(1 for f in at_once if f == ["too_many_connections"]),
        "timed_out": sum(1 for f in later if f == ["timeout"]),
    }))
elif mode == "flood":
    s = connect()
    s.setblocking(False)
    request = b'{"id":1,"method":"regex.test","params":{"pattern":"(a+)+b|.","target":"cmdline","limit":500}}\n'
    sent = 0
    disconnected = False
    end = time.monotonic() + 10
    while time.monotonic() < end:
        try:
            sent += s.send(request * 50)
        except BlockingIOError:
            time.sleep(0.01)
        except OSError:
            disconnected = True
            break
    print(json.dumps({"sent": sent, "disconnected": disconnected}))
elif mode == "garbage":
    s = connect()
    s.settimeout(2)
    s.sendall(b"\xff\x00\xfe none of this is JSON\n[1,2,3]\n" + b"[" * 100000 + b"\n")
    s.sendall(b'{"id":7,"method":"hello"}\n')
    time.sleep(1)
    answers = read(s)
    print(json.dumps({
        "errors": errors(answers),
        "hello": [a["result"]["protocol"] for a in answers if a.get("id") == 7],
    }))
    long = connect()
    long.settimeout(2)
    try:
        long.sendall(b"x" * 400000)
    except OSError:
        pass
    time.sleep(1)
    print(json.dumps({"too_long": errors(read(long))}))
