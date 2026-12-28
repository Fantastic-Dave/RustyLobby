"""Someone on a Mumble server for the phone test: talks half of the time and writes down what it hears.
Usage: mumble_peer.py HOST PORT NAME"""
import os, socket, ssl, struct, sys, threading, time

# A tone, 20 ms each, in Opus.
TONE = [bytes.fromhex(x) for x in (
    "08839c01a7f8633be8c8e08e1b21adb57974e139f0",
    "08a5da97a92390c116e0b40240497f69fd1370",
    "08a27770e4a40a7cde05873541c105db6268f8",
    "08a27770e4a40a77bcc56d0215bee24b9a",
    "08a27770e4a40a77bcc5c5152bcca7e95547",
    "08a27770e4a40a77bccfd61ba11cfbb24fbf61f5",
    "08a27770e4a40a77bcc6383f6c5554af8a66b007a0b3aa",
    "08a27770e4a40a77bcc537f474f222",
    "08a27770e4a40a77bcceb51f735bbab34e",
    "08a27770e4a40a77bce2922363da85c80892",
    "08a27770e4a40a7cde126ebdd03954318215b416",
    "08a2873aa032b1c9c2cd42b4d7",
    "08a27770e4a40a77bccec4ddc00c73d1dc80",
    "08a27770e4a40a77bcc4ec32f5ed7b76ffc0",
    "08a27770e4a40a77bcc53e8b66262380",
)]

def var(n):
    b = b""
    while n > 127: b += bytes([n & 127 | 128]); n >>= 7
    return b + bytes([n])
def num(f, n): return var(f << 3) + var(n)
def text(f, s): s = s.encode(); return var(f << 3 | 2) + var(len(s)) + s
def read(b):
    i, out = 0, {}
    def v():
        nonlocal i
        n = s = 0
        while True:
            x = b[i]; i += 1; n |= (x & 127) << s; s += 7
            if x < 128: return n
    while i < len(b):
        k = v()
        if k & 7 == 0: out[k >> 3] = v()
        elif k & 7 == 2: n = v(); out[k >> 3] = b[i:i + n]; i += n
        else: i += 4 if k & 7 == 5 else 8
    return out
# Mumble's own numbers, as far as they're needed here.
def put(n): return bytes([n]) if n < 128 else bytes([n >> 8 | 128, n & 255]) if n < 1 << 14 else bytes([n >> 16 | 192, n >> 8 & 255, n & 255])

host, port, name = sys.argv[1], int(sys.argv[2]), sys.argv[3]
c = ssl.create_default_context(); c.check_hostname = False; c.verify_mode = ssl.CERT_NONE
s = c.wrap_socket(socket.create_connection((host, port)))
lock = threading.Lock()
def send(k, b):
    with lock: s.sendall(struct.pack(">HI", k, len(b)) + b)
send(0, num(1, 0x010400) + text(2, "test")); send(2, text(1, name) + num(5, 1))

def talk():
    at = 0
    while True:
        for i in range(100):
            last = i == 99; o = TONE[i % len(TONE)]
            send(1, bytes([4 << 5]) + put(at % 60000) + put(len(o) | (0x2000 if last else 0)) + o); at += 2; time.sleep(0.02)
        at += 200; send(3, num(1, 1)); time.sleep(2)

names, me, heard = {}, None, 0
f = s.makefile("rb")
while True:
    k, n = struct.unpack(">HI", f.read(6)); b = f.read(n)
    if k == 1:
        heard += 1
        if heard % 25 == 1: print("heard", heard, flush=True)
    elif k == 5: me = read(b)[1]; threading.Thread(target=talk, daemon=True).start(); print("on", flush=True)
    elif k == 9:
        m = read(b); u = m.get(1)
        if 3 in m: names[u] = m[3].decode()
        print(names.get(u), "channel", m.get(5), "mute", m.get(9), "deaf", m.get(10), flush=True)
    elif k == 8: print(names.get(read(b).get(1)), "left", flush=True)
    elif k == 11: print("said", read(b).get(5, b"").decode(), flush=True)
