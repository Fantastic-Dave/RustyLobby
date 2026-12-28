"""A small SOCKS5 server that also writes down where it's sent."""
import asyncio, sys
async def pipe(r, w):
    try:
        while d := await r.read(65536): w.write(d); await w.drain()
    except Exception: pass
    w.close()
async def serve(r, w):
    n = (await r.readexactly(2))[1]; await r.readexactly(n); w.write(b"\5\0")
    k = (await r.readexactly(4))[3]
    host = (await r.readexactly((await r.readexactly(1))[0])).decode() if k == 3 else ".".join(map(str, await r.readexactly(4)))
    port = int.from_bytes(await r.readexactly(2), "big"); print(host, port, file=sys.stderr, flush=True)
    a, b = await asyncio.open_connection(host, port); w.write(b"\5\0\0\1\0\0\0\0\0\0")
    await asyncio.gather(pipe(r, b), pipe(a, w))
async def main():
    s = await asyncio.start_server(serve, "127.0.0.1", 0); print(s.sockets[0].getsockname()[1], flush=True); await s.serve_forever()
asyncio.run(main())
