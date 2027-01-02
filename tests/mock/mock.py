"""Stand-ins for Fluxer (:9100) and Stoat (:9200) that speak their documented protocols.
Only for testing Rusty Lobby on this machine. Voice uses a local `livekit-server --dev`."""
import asyncio, base64, hashlib, hmac, io, json, os, time
from aiohttp import web, WSMsgType
from PIL import Image, ImageDraw

LOG = []
def b64(b): return base64.urlsafe_b64encode(b).rstrip(b"=").decode()
def lk(identity, room):
    n = int(time.time())
    h = b64(b'{"alg":"HS256","typ":"JWT"}'); p = b64(json.dumps({"iss": "devkey", "sub": identity, "exp": n + 600, "nbf": n - 5, "video": {"room": room, "roomJoin": True, "canPublish": True, "canSubscribe": True}}).encode())
    return f"{h}.{p}." + b64(hmac.new(b"secret", f"{h}.{p}".encode(), hashlib.sha256).digest())

def picture(seed, w=160, h=160):
    c = [(196,82,60),(70,120,190),(80,150,95),(150,95,180),(200,150,60),(60,150,155)][sum(map(ord, seed)) % 6]
    i = Image.new("RGB", (w, h), c); d = ImageDraw.Draw(i)
    d.ellipse([w*.3, h*.16, w*.7, h*.16+w*.4], fill=tuple(min(255, x+70) for x in c)); d.ellipse([w*.12, h*.62, w*.88, h*1.5], fill=tuple(min(255, x+45) for x in c))
    b = io.BytesIO(); i.save(b, "PNG"); return web.Response(body=b.getvalue(), content_type="image/png")

EPOCH = 1420070400000
seq = [0]
def flake(ms=None): seq[0] += 1; return str(((int(ms or time.time()*1000) - EPOCH) << 22) + seq[0])
A32 = "0123456789ABCDEFGHJKMNPQRSTVWXYZ"
def ulid(ms=None):
    seq[0] += 1; t = int(ms or time.time()*1000); s = ""
    for _ in range(10): s = A32[t % 32] + s; t //= 32
    r = seq[0]; e = ""
    for _ in range(16): e = A32[r % 32] + e; r //= 32
    return s + e
def ago(m): return time.time()*1000 - m*60000
def iso(ms): return time.strftime("%Y-%m-%dT%H:%M:%S", time.gmtime(ms/1000)) + ".000Z"
def body(req): return req.json() if req.can_read_body else asyncio.sleep(0, {})

# ---------------------------------------------------------------- Fluxer
FU = {i: {"id": i, "username": n, "discriminator": "0001", "global_name": g, "avatar": "a"+i, "avatar_color": None, "flags": 0} for i, n, g in [("101","dave","Dave"),("102","mira","Mira"),("103","kestrel","Kestrel"),("104","tomo","Tomo"),("105","jules","Jules")]}
G = "500"
FC = [{"id":"600","guild_id":G,"type":4,"name":"Lounge","position":0},{"id":"601","guild_id":G,"type":0,"name":"general","topic":"Anything goes, spoilers in tags","position":0,"parent_id":"600"},{"id":"602","guild_id":G,"type":0,"name":"clips","position":1,"parent_id":"600"},{"id":"603","guild_id":G,"type":5,"name":"announcements","position":2,"parent_id":"600"},
      {"id":"610","guild_id":G,"type":4,"name":"Voice","position":1},{"id":"611","guild_id":G,"type":2,"name":"Squad","position":0,"parent_id":"610"},{"id":"613","guild_id":G,"type":13,"name":"Town hall","position":0,"parent_id":"610"},{"id":"614","guild_id":G,"type":2,"name":"Direct line","position":0,"parent_id":"610"},{"id":"612","guild_id":G,"type":2,"name":"AFK","position":1,"parent_id":"610"}]
DM = {"id":"700","type":1,"recipients":[FU["102"]]}
FM = {}
def fmsg(ch, u, text, mins, **k):
    m = {"id": flake(ago(mins)), "channel_id": ch, "author": FU[u], "type": 0, "flags": 0, "content": text, "timestamp": iso(ago(mins)), "pinned": False, "mention_everyone": False, "tts": False, "mentions": [], "mention_roles": [], **k}
    FM.setdefault(ch, []).append(m); return m
for i in range(120): fmsg("601", ["102","103"][i % 2], f"Older message number {i+1}", 3000 - i*3)
q = fmsg("601","102","Anyone up for a few rounds tonight? **Ranked** if we get four.", 95)
fmsg("601","103","I'm in. Give me *ten minutes*, just finishing dinner", 93, type=19, referenced_message=q, message_reference={"message_id": q["id"]})
fmsg("601","104","Patch notes are up: https://example.com/patch-14\n> Smoke grenades now fade 0.5s sooner\nfinally", 60, embeds=[{"type":"link","title":"Patch 14 notes","url":"https://example.com/patch-14","description":"Balance changes, **two new maps** and a pile of fixes.","color":0x2f9e68,"provider":{"name":"Example Games"}}])
fmsg("601","102","Screenshot from last night", 40, attachments=[{"id":"1","filename":"win.png","content_type":"image/png","size":184320,"width":640,"height":360,"url":"http://127.0.0.1:9100/pic/win/640/360","proxy_url":"http://127.0.0.1:9100/pic/win/640/360","flags":0},{"id":"3","filename":"ending.png","content_type":"image/png","size":90000,"width":640,"height":360,"url":"http://127.0.0.1:9100/pic/end/640/360","proxy_url":"http://127.0.0.1:9100/pic/end/640/360","flags":8},{"id":"2","filename":"replay.zip","content_type":"application/zip","size":2621440,"url":"http://127.0.0.1:9100/pic/x/9/9","flags":0}], reactions=[{"emoji":{"name":"🔥"},"count":3,"me":True},{"emoji":{"id":"900","name":"gg"},"count":2,"me":False}])
fmsg("601","103","<@101> you joining? The boss is ||the dog|| by the way\n```rust\nfn main() { println!(\"gg\"); }\n```", 12, mentions=[FU["101"]], reactions=[{"emoji":{"id":None,"name":n},"count":c,"me":False} for n, c in [("\u2764",31),("🇬🇧",11),("🫶🏼",8),("💦",7),("🇩🇪",6),("🏴󠁧󠁢󠁥󠁮󠁧󠁿",5),("✅",1),("🏳️‍🌈",1)]])
fmsg("601","104","", 8, poll={"question":{"text":"Which map first?"},"answers":[{"answer_id":1,"poll_media":{"text":"Harbour"}},{"answer_id":2,"poll_media":{"text":"Old Mill"}}],"expiry":iso(ago(-600)),"allow_multiselect":False,"results":{"is_finalized":False,"total_votes":5,"answer_counts":[{"id":1,"count":3},{"id":2,"count":2}]}})
fmsg("700","102","hey, got a sec for a call?", 5)
DIRECT = {"614"}; fws = set(); captchas = {}; fvoice = {}
async def fsend(t, d, only=None):
    for w in list(fws):
        if only is None or w is only: w.s += 1; await w.send_json({"op": 0, "t": t, "s": w.s, "d": d})
def member(u, roles=()): return {"user": FU[u], "nick": None, "avatar": None, "roles": list(roles), "joined_at": iso(ago(9999)), "mute": False, "deaf": False}
def vs(u, ch, conn, **k): return {"guild_id": G, "channel_id": ch, "user_id": u, "connection_id": conn, "session_id": "s", "mute": False, "deaf": False, "self_mute": False, "self_deaf": False, "self_video": False, "self_stream": False, "suppress": False, **k}
fvoice["c104"] = vs("104","613","c104"); fvoice["c102"] = vs("102","613","c102",suppress=True,request_to_speak_timestamp="2026-01-01T00:00:00Z")
fvoice["c103"] = vs("103","611","c103"); fvoice["c105"] = vs("105","611","c105", self_mute=True)
def ready():
    for c in FC: c["last_message_id"] = FM[c["id"]][-1]["id"] if c["id"] in FM else None
    DM["last_message_id"] = FM["700"][-1]["id"]
    return {"session_id":"sess","version":1,"user":FU["101"],"users":list(FU.values()),"relationships":[{"id":"102","type":1},{"id":"104","type":1},{"id":"105","type":3}],"private_channels":[DM],"presences":[{"user":{"id":"102"},"status":"online","custom_status":{"text":"looking for a fourth"}},{"user":{"id":"104"},"status":"dnd"},{"user":{"id":"103"},"status":"idle"}],
      "read_states":[{"id":"601","last_message_id":FM["601"][-3]["id"],"mention_count":1},{"id":"700","last_message_id":None,"mention_count":1}],"user_settings":{"guild_positions":[G]},
      "guilds":[{"id":G,"properties":{"id":G,"name":"Night Shift","icon":"ic","owner_id":"102"},"roles":[{"id":G,"name":"@everyone","color":0,"position":0},{"id":"801","name":"Raid lead","color":0xe0a030,"position":2,"hoist":True},{"id":"802","name":"Regular","color":0x50b890,"position":1}],"channels":FC,"emojis":[{"id":"900","name":"gg","animated":False}],"stickers":[],"members":[member("101",["802"]),member("103"),member("105")],"member_count":5,"online_count":3,"voice_states":list(fvoice.values())}]}
async def fgw(req):
    w = web.WebSocketResponse(); await w.prepare(req); w.s = 0
    assert req.query["v"] == "1"
    await w.send_json({"op":10,"d":{"heartbeat_interval":30000}})
    async for m in w:
        if m.type != WSMsgType.TEXT: break
        v = json.loads(m.data); op, d = v["op"], v.get("d"); LOG.append(["fluxer-ws", op, d])
        if op == 1: await w.send_json({"op":11})
        elif op == 2:
            if d["token"] != "flx_good": await w.close(code=4004); break
            fws.add(w); await fsend("READY", ready(), w)
        elif op == 6:
            if d["session_id"] == "sess": fws.add(w); w.s = d["seq"]; await fsend("RESUMED", {}, w)
            else: await w.send_json({"op":9,"d":False})
        elif op == 14:
            for g, o in d["subscriptions"].items():
                for ch in o.get("member_list_channels", {}):
                    await fsend("GUILD_MEMBER_LIST_UPDATE", {"guild_id":g,"id":ch,"channel_id":ch,"member_count":5,"online_count":3,"groups":[],"ops":[{"op":"SYNC","range":[0,99],"items":[{"group":{"id":"online","count":3}}]+[{"member":{**member(u, r),"presence":{"status":st}}} for u,r,st in [("102",["801"],"online"),("103",["801"],"idle"),("104",[],"dnd"),("101",["802"],"online"),("105",[],"offline")]]}]}, w)
        elif op == 4:
            c = d.get("connection_id")
            if d.get("channel_id") is None:
                x = fvoice.pop(c, None)
                if x: await fsend("VOICE_STATE_UPDATE", {**x, "channel_id": None})
            else:
                new = c is None; c = c or f"conn{flake()}"
                if new and d["channel_id"] in DIRECT and d.get("p2p") is not True: await w.send_json({"op":12,"d":{"code":"VOICE_P2P_CONSENT_REQUIRED","message":"x"}}); continue
                fvoice[c] = vs("101", d["channel_id"], c, self_mute=d.get("self_mute"), self_deaf=d.get("self_deaf"), self_stream=d.get("self_stream"), self_video=d.get("self_video"), p2p=d["channel_id"] in DIRECT, suppress=d["channel_id"] == "613"); fvoice[c]["guild_id"] = d.get("guild_id")
                await fsend("VOICE_STATE_UPDATE", fvoice[c])
                if new and d["channel_id"] in DIRECT: await fsend("VOICE_SERVER_UPDATE", {"p2p":True,"ice_servers":[{"urls":["stun:127.0.0.1:3478"]}],"connection_id":c,"channel_id":d["channel_id"]}, w)
                elif new: await fsend("VOICE_SERVER_UPDATE", {"token": lk(f"user_101_{c}", "f"+d["channel_id"]), "endpoint": "ws://127.0.0.1:7880", "connection_id": c, "channel_id": d["channel_id"]}, w)
    fws.discard(w); return w
async def flogin(req):
    b = await req.json(); t = req.headers.get("X-Captcha-Token")
    if not t:
        c = {"parameters":{"algorithm":"PBKDF2/SHA-256","nonce":os.urandom(16).hex(),"salt":os.urandom(16).hex(),"cost":100,"keyLength":32,"keyPrefix":"00"},"signature":"s"}
        captchas["c"] = c; return web.json_response({"code":"CAPTCHA_REQUIRED","message":"Captcha required","captcha_provider":"altcha","altcha_challenge":c}, status=400)
    v = json.loads(base64.b64decode(t)); p = v["challenge"]["parameters"]; assert v["challenge"] == captchas["c"]
    k = hashlib.pbkdf2_hmac("sha256", bytes.fromhex(p["nonce"]) + v["solution"]["counter"].to_bytes(4,"big"), bytes.fromhex(p["salt"]), p["cost"], 32).hex()
    assert k == v["solution"]["derivedKey"] and k.startswith("00")
    if b["password"] != "correct": return web.json_response({"code":"INVALID_FORM_BODY","message":"Invalid form body","errors":[{"path":"login","message":"Wrong email or password."}]}, status=400)
    return web.json_response({"mfa":True,"ticket":"T","allowed_methods":["totp"],"totp":True,"webauthn":False,"backup_codes":False})
async def fapi(req):
    p = req.path.removeprefix("/v1"); m = req.method; q = req.query
    if req.headers.get("Authorization") != "flx_good" and not p.startswith("/auth/"): return web.json_response({"code":"UNAUTHORIZED","message":"Unauthorized"}, status=401)
    if p == "/auth/login": return await flogin(req)
    if p == "/auth/login/mfa/totp": return web.json_response({"token":"flx_good","user_id":"101"})
    if p == "/auth/handoff/initiate": captchas["polls"] = 0; return web.json_response({"code":"ABCDEF123456","expires_at":iso(ago(-5)),"poll_secret":"ps"})
    if p.startswith("/auth/handoff/"):
        assert (await req.json())["poll_secret"] == "ps"; captchas["polls"] += 1
        return web.json_response({"status":"completed","token":"flx_good","user_id":"101"} if captchas["polls"] > 1 else {"status":"pending"})
    s = p.strip("/").split("/")
    data = None
    if m in ("POST","PATCH","PUT") and req.can_read_body:
        if req.content_type.startswith("multipart"):
            # Time to see how far a big upload has got.
            if (req.content_length or 0) > 5_000_000: await asyncio.sleep(3)
            f = await req.post(); data = json.loads(f["payload_json"]); data["_files"] = [x.filename for k, x in f.items() if k.startswith("files[")]
        else: data = await req.json()
    LOG.append(["fluxer", m, p, data])
    if s[0] == "channels" and s[2:] == ["messages"]:
        l = FM.setdefault(s[1], [])
        if m == "GET":
            if "before" in q: l = [x for x in l if int(x["id"]) < int(q["before"])]
            if "around" in q:
                n = int(q["limit"]) // 2; i = int(q["around"])
                return web.json_response(([x for x in l if int(x["id"]) < i][-n:] + [x for x in l if int(x["id"]) >= i][:n+1])[::-1])
            return web.json_response(l[-int(q["limit"]):][::-1])
        if data.get("content") == "fail": return web.json_response({"code":"MISSING_PERMISSIONS","message":"You can't talk here."}, status=403)
        if data.get("content") == "slow" and not captchas.get("limited"): captchas["limited"] = 1; return web.json_response({"code":"RATE_LIMITED","message":"slow","retry_after":0.3}, status=429)
        x = fmsg(s[1], "101", data.get("content",""), 0, nonce=data.get("nonce")); await fsend("MESSAGE_CREATE", {**x, "guild_id": G}); return web.json_response(x)
    if s[0] == "channels" and len(s) > 3 and s[2] == "messages" and s[3] == "pins": return web.json_response({"items":[{"message":q0,"pinned_at":iso(ago(1))} for q0 in [q_msg]],"has_more":False})
    if "reactions" in s: 
        e = s[5].split(":"); await fsend("MESSAGE_REACTION_ADD" if m == "PUT" else "MESSAGE_REACTION_REMOVE", {"channel_id":s[1],"message_id":s[3],"user_id":"101","emoji":{"name":e[0],"id":e[1] if len(e)>1 else None}}); return web.Response(status=204)
    if "answers" in s: await fsend("MESSAGE_POLL_VOTE_ADD", {"channel_id":s[1],"message_id":s[3],"user_id":"101","answer_id":data["answer_ids"][0]}); return web.Response(status=204)
    if s[0] == "guilds" and s[2:3] == ["voice-states"] and m == "PATCH":
        for c, x in fvoice.items():
            if x["user_id"] != ("101" if s[3] == "@me" else s[3]) or x["channel_id"] != data["channel_id"]: continue
            inv = not x["suppress"] and x.get("request_to_speak_timestamp"); r = data.get("request_to_speak_timestamp", 0)
            if data.get("suppress") is True: x.update(suppress=True, request_to_speak_timestamp=None)
            elif data.get("suppress") is False: x.update(suppress=False, request_to_speak_timestamp=None if s[3] == "@me" else iso(ago(0)))
            elif r is None: x.update(suppress=False if inv else x["suppress"], request_to_speak_timestamp=None)
            elif r: x.update(request_to_speak_timestamp=r)
            await fsend("VOICE_STATE_UPDATE", x)
        return web.Response(status=204)
    if p == "/search/messages": return web.json_response({"messages":[x for x in FM[data["channel_id"][0]] if data["content"].lower() in x["content"].lower()][-25:],"total":1})
    if p == "/users/@me": return web.json_response(FU["101"])
    return web.Response(status=204)
q_msg = {**q, "pinned": True}
def wk(_): return web.json_response({"api_code_version":1,"endpoints":{"api":"http://127.0.0.1:9100","api_client":"http://127.0.0.1:9100","api_public":"http://127.0.0.1:9100","gateway":"ws://127.0.0.1:9100","media":"http://127.0.0.1:9100","webapp":"http://127.0.0.1:9100"},"captcha":{"provider":"altcha"}})
async def pic(req): return picture(req.match_info["s"], int(req.match_info.get("w", 160)), int(req.match_info.get("h", 160)))
async def media(req): return picture(req.path)
async def log(_): return web.json_response(LOG)
async def ftalk(req):
    a = await req.json(); u = a.get("user", "102")
    if a.get("type"): await fsend("TYPING_START", {"channel_id":a["channel"],"user_id":u}); return web.Response()
    if a.get("direct"): DIRECT.add("700")
    if a.get("ring"): await fsend("CALL_CREATE", {"channel_id":"700","message_id":"1","region":None,"ringing":["101"],"voice_states":[{**vs("102","700","cx"),"guild_id":None}]}); return web.Response()
    if a.get("stream"): fvoice["c103"]["self_stream"] = True; await fsend("VOICE_STATE_UPDATE", fvoice["c103"]); return web.Response()
    if a.get("drop"):
        for w in list(fws): fws.discard(w); await w.close(code=4000)
        return web.Response()
    x = fmsg(a["channel"], u, a["text"], 0); await fsend("MESSAGE_CREATE", {**x, "guild_id": G, "member": member(u)}); return web.Response()

# ---------------------------------------------------------------- Stoat
U1, U2, U3 = "01HAAAAAAAAAAAAAAAAAAAAAA1", "01HAAAAAAAAAAAAAAAAAAAAAA2", "01HAAAAAAAAAAAAAAAAAAAAAA3"
SV, CH, VC, SD, EM = "01HBBBBBBBBBBBBBBBBBBBBBB1", "01HCCCCCCCCCCCCCCCCCCCCCC1", "01HCCCCCCCCCCCCCCCCCCCCCC2", "01HDDDDDDDDDDDDDDDDDDDDDD1", "01HEEEEEEEEEEEEEEEEEEEEEE1"
def av(i): return {"_id":"av"+i[-1],"tag":"avatars","filename":"a.png","metadata":{"type":"Image","width":160,"height":160},"content_type":"image/png","size":1}
SU = [{"_id":U1,"username":"dave","discriminator":"4242","display_name":"Dave","avatar":av(U1),"relationship":"User","online":True},{"_id":U2,"username":"robin","discriminator":"1111","display_name":"Robin","avatar":av(U2),"relationship":"Friend","online":True,"status":{"text":"modding","presence":"Focus"}},{"_id":U3,"username":"ash","discriminator":"2222","relationship":"None","online":False}]
SM = {}
def smsg(ch, u, text, mins, **k):
    m = {"_id": ulid(ago(mins)), "channel": ch, "author": u, "content": text, **k}; SM.setdefault(ch, []).append(m); return m
r0 = smsg(CH, U2, f"Server's back up. Tell me if anything lags, <@{U1}>", 30, mentions=[U1])
smsg(CH, U3, "Runs fine here :" + EM + ":", 25, replies=[r0["_id"]], reactions={"👍":[U1,U2],EM:[U2]})
smsg(CH, U2, "# Rules\n- Be kind\n- No *backseating*", 20)
smsg(CH, "00000000000000000000000000", None, 15, system={"type":"user_joined","id":U3})
smsg(SD, U2, "sent you the mod pack", 50)
sws = set(); svoice = {}
async def ssend(v):
    for w in list(sws): await w.send_json(v)
async def sgw(req):
    w = web.WebSocketResponse(); await w.prepare(req); assert "token" not in req.query
    async for m in w:
        if m.type != WSMsgType.TEXT: break
        v = json.loads(m.data); LOG.append(["stoat-ws", v["type"], v if v["type"] != "Authenticate" else None])
        if v["type"] == "Authenticate":
            if v["token"] != "st_good": await w.send_json({"type":"Error","data":{"type":"InvalidSession"}}); break
            sws.add(w); await w.send_json({"type":"Authenticated"})
            await w.send_json({"type":"Ready","users":SU,"servers":[{"_id":SV,"owner":U2,"name":"Pixel Forge","description":"","channels":[CH,VC],"categories":[{"id":"x","title":"Main","channels":[CH,VC]}],"roles":{"01HR":{"name":"Builder","rank":0,"colour":"linear-gradient(90deg, #ff8844, #aa44ff)","hoist":True,"permissions":{"a":0,"d":0}}},"default_permissions":0}],
              "channels":[{"channel_type":"TextChannel","_id":CH,"server":SV,"name":"workshop","description":"Mods and maps","last_message_id":SM[CH][-1]["_id"]},{"channel_type":"TextChannel","_id":VC,"server":SV,"name":"Bench","voice":{}},{"channel_type":"DirectMessage","_id":SD,"active":True,"recipients":[U1,U2],"last_message_id":SM[SD][-1]["_id"]}],
              "members":[{"_id":{"server":SV,"user":U1},"joined_at":iso(ago(9)),"roles":[]}],"emojis":[{"_id":EM,"parent":{"type":"Server","id":SV},"creator_id":U2,"name":"nice","animated":False}],"voice_states":[{"id":VC,"participants":[{"id":U2,"joined_at":iso(ago(9)),"is_receiving":True,"is_publishing":True,"screensharing":False,"camera":False}]}],"channel_unreads":[{"_id":{"channel":CH,"user":U1},"last_id":SM[CH][0]["_id"],"mentions":[]}]})
        elif v["type"] == "Ping": await w.send_json({"type":"Pong","data":v["data"]})
    sws.discard(w); return w
async def sapi(req):
    # Like the real ones, both live addresses have no path.
    if req.headers.get("Upgrade", "").lower() == "websocket": return await sgw(req)
    p = req.path; m = req.method; s = p.strip("/").split("/")
    if p == "/": return web.json_response({"stoat":"0.9","ws":"ws://127.0.0.1:9200","app":"http://127.0.0.1:9200","features":{"autumn":{"enabled":True,"url":"http://127.0.0.1:9200/files"},"january":{"enabled":True,"url":"http://127.0.0.1:9200/jan"},"livekit":{"enabled":True,"nodes":[{"name":"bad"},{"name":"local"}]}}})
    if m == "GET" and s[0] == "files": return picture(p)
    if p == "/auth/session/login":
        b = await req.json()
        if b.get("mfa_ticket"): return web.json_response({"result":"Success","_id":"x","user_id":U1,"token":"st_good","name":"n","last_seen":iso(ago(0))} if b["mfa_response"].get("totp_code") == "123456" else {"type":"InvalidToken","location":""}, status=200 if b["mfa_response"].get("totp_code") == "123456" else 401)
        if b["password"] != "correct": return web.json_response({"type":"InvalidCredentials","location":"x"}, status=401)
        return web.json_response({"result":"MFA","ticket":"T","allowed_methods":["Totp"]})
    if req.headers.get("X-Session-Token") != "st_good": return web.json_response({"type":"InvalidSession"}, status=401)
    if s[0] == "files": f = await req.post(); LOG.append(["stoat-upload", f["file"].filename]); return web.json_response({"id":"file1"})
    data = await req.json() if m in ("POST","PATCH","PUT") and req.can_read_body else None
    LOG.append(["stoat", m, p, data])
    if s[0] == "channels" and s[2:] == ["messages"]:
        l = SM.setdefault(s[1], [])
        if m == "GET" and "nearby" in req.query:
            n = int(req.query["limit"]) // 2; i = req.query["nearby"]
            return web.json_response({"messages": [x for x in l if x["_id"] < i][-n:] + [x for x in l if x["_id"] >= i][:n+1], "users": SU, "members": []})
        if m == "GET": return web.json_response({"messages": [x for x in l if x["_id"] < req.query.get("before","Z")][-int(req.query["limit"]):][::-1], "users": SU, "members": []})
        x = smsg(s[1], U1, data["content"], 0, nonce=data["nonce"], replies=[r["id"] for r in data["replies"]]); await ssend({"type":"Message", **x}); return web.json_response(x)
    if s[-1] == "search": return web.json_response({"messages":[x for x in SM[s[1]] if data.get("pinned") or data["query"].lower() in (x["content"] or "").lower()],"users":SU,"members":[]})
    if s[-1] == "members": return web.json_response({"members":[{"_id":{"server":SV,"user":U1},"roles":[]},{"_id":{"server":SV,"user":U2},"roles":["01HR"]},{"_id":{"server":SV,"user":U3},"nickname":"Ash (away)","roles":[]}],"users":SU})
    if s[-1] == "join_call":
        if data["node"] == "bad": return web.json_response({"type":"UnknownNode"}, status=400)
        await ssend({"type":"VoiceChannelJoin","id":s[1],"state":{"id":U1,"joined_at":iso(ago(0)),"is_receiving":True,"is_publishing":True,"screensharing":False,"camera":False}}); return web.json_response({"token":lk(U1,"s"+s[1]),"url":"ws://127.0.0.1:7880"})
    return web.Response(status=204)
async def main():
    f = web.Application(client_max_size=2**26)
    f.add_routes([web.get("/.well-known/fluxer", wk), web.get("/", fgw), web.get("/pic/{s}/{w}/{h}", pic), web.get("/log", log), web.post("/say", ftalk), web.route("*", "/v1/{t:.*}", fapi), web.get("/{t:.*}", media)])
    s = web.Application(client_max_size=2**26); s.add_routes([web.route("*", "/{t:.*}", sapi)])
    for a, p in ((f, 9100), (s, 9200)): r = web.AppRunner(a); await r.setup(); await web.TCPSite(r, "127.0.0.1", p).start()
    print("ready", flush=True); await asyncio.Event().wait()
asyncio.run(main())
