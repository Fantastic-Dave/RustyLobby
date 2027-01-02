//! Fluxer: finding a server, signing in, requests and the live connection.

mod read;

use read::{arr, os, s, Parse};
use rl_plugin_kit::{full::*, host, json, plugin, web::{self, next, seg, Error, Live, Next, Queue, Rest, Result, Socket}, Answer, Body, Ev, Plugin, Req, Value, Values};
use std::{cell::RefCell, rc::Rc};

/// Tried in order when no server is given: the service is moving between these domains.
const ORIGINS: [&str; 4] = ["https://web.fluxer.com", "https://fluxer.com", "https://web.fluxer.app", "https://fluxer.app"];
/// Merge reactions, threads, stages.
const FLAGS: u64 = (1 << 1) | (1 << 2) | (1 << 4);
const FEATURES: (&str, &str) = ("X-Fluxer-Features", "channel_threads,stage_channels");

struct Place { rest: Rest, gateway: String, web: String, parse: Parse }

/// Channel and connection ID of our own voice membership.
type Voice = Option<(Option<Id>, Id, Option<String>)>;

struct Account {
    server: String,
    token: String,
    place: RefCell<Option<Rc<Place>>>,
    out: Queue<Value>,
    voice: RefCell<Voice>,
}

pub struct Fluxer(Rc<Account>);
plugin!(Fluxer, "plugin.json");

impl Plugin for Fluxer {
    fn start(_: Values, account: Option<Values>) -> Self {
        let v = account.unwrap_or_default();
        let get = |k: &str| v.get(k).cloned().unwrap_or_default();
        let a = Rc::new(Account { server: get("server"), token: get("token"), place: RefCell::default(), out: Queue::default(), voice: RefCell::default() });
        if !a.token.is_empty() { web::spawn(gateway(a.clone())) }
        Fluxer(a)
    }

    fn ask(&mut self, id: u64, req: Req) -> Option<std::result::Result<Answer, String>> {
        let a = self.0.clone();
        web::answer(id, async move { a.req(req).await.map_err(String::from) });
        None
    }
}

fn tell(e: Event) { host::tell(vec![Ev::Full { event: Box::new(e) }]) }

/// The page where someone signed in to Fluxer approves a code. Its front page has no way there.
fn handoff_page(web: &str, code: Option<&str>) -> Result<String> {
    // The address comes from the server, and goes to the system to open.
    if !web.starts_with("https://") && !web.starts_with("http://") { return Err(Error::new("This server doesn't say where its website is")) }
    let page = format!("{}/login?handoff=1", web.trim_end_matches('/'));
    Ok(match code { Some(c) => format!("{page}&code={}", seg(c)), None => page })
}

fn signed_in(v: &Value) -> Result<Outcome> {
    let login = if let Some(t) = v["token"].as_str() { Login::Done { token: t.into() } }
        else if v["mfa"] == true || v["ticket"].is_string() { Login::NeedsCode { ticket: s(&v["ticket"]) } }
        else { return Err(Error::new("The server sent an unexpected sign-in answer")) };
    Ok(Outcome::Login { login })
}

/// Runs a request, solving the proof of work if the server asks for it.
async fn gated(rest: &Rest, method: &str, path: &str, body: Value) -> Result<Value> {
    let mut token: Option<String> = None;
    for _ in 0..3 {
        let more: Vec<(&str, &str)> = token.iter().map(|t| ("X-Captcha-Token", t.as_str())).collect();
        match rest.send(method, path, &more, Some(Body::Json(body.clone()))).await {
            Err(e) if matches!(e.code.as_str(), "CAPTCHA_REQUIRED" | "INVALID_CAPTCHA") => {
                token = web::solve(&e.body["altcha_challenge"]).await;
                if token.is_none() { return Err(e) }
            }
            other => return other,
        }
    }
    Err(Error::new("The server kept asking for a new check. Try again later."))
}

impl Account {
    async fn place(&self) -> Result<Rc<Place>> {
        if let Some(p) = &*self.place.borrow() { return Ok(p.clone()) }
        let list: Vec<&str> = if self.server.is_empty() { ORIGINS.to_vec() } else { vec![&self.server] };
        let mut last = Error::new("Can't reach Fluxer");
        for o in list {
            match Rest::new(o, &[]).get("/.well-known/fluxer").await {
                Ok(v) if v["endpoints"]["gateway"].is_string() => {
                    let e = &v["endpoints"];
                    let g = |k: &str| e[k].as_str().unwrap_or_default().trim_end_matches('/').to_string();
                    let api = format!("{}/v1", if e["api_public"].is_string() { g("api_public") } else { g("api") });
                    let rest = if self.token.is_empty() { Rest::new(&api, &[]) } else { Rest::new(&api, &[("Authorization", &self.token), FEATURES]) };
                    let p = Rc::new(Place { rest, gateway: g("gateway"), web: g("webapp"), parse: Parse { media: g("media") } });
                    *self.place.borrow_mut() = Some(p.clone());
                    return Ok(p);
                }
                Ok(_) => last = Error::new("That address isn't a Fluxer server"),
                Err(e) => last = e,
            }
        }
        Err(last)
    }

    async fn go(&self, method: &str, path: String, body: Option<Value>) -> Result<Answer> { self.place().await?.rest.call(method, &path, body).await.map(|_| Answer::Done) }

    async fn req(&self, r: Req) -> Result<Answer> {
        match r {
            Req::Edit { channel, id, text } => self.go("PATCH", format!("/channels/{}/messages/{}", seg(&channel), seg(&id)), Some(json!({"content": text}))).await,
            Req::Delete { channel, id } => self.go("DELETE", format!("/channels/{}/messages/{}", seg(&channel), seg(&id)), None).await,
            Req::React { channel, id, emoji, on } => self.go(if on { "PUT" } else { "DELETE" }, format!("/channels/{}/messages/{}/reactions/{}/@me", seg(&channel), seg(&id), seg(&emoji)), None).await,
            Req::Typing { channel } => self.go("POST", format!("/channels/{}/typing", seg(&channel)), None).await,
            Req::Read { channel, id } => self.go("POST", format!("/channels/{}/messages/{}/ack", seg(&channel), seg(&id)), Some(json!({}))).await,
            Req::CloseChannel { channel } => self.go("DELETE", format!("/channels/{}", seg(&channel)), None).await,
            Req::Join { name } => self.go("POST", format!("/invites/{}", seg(&name)), None).await,
            Req::LeaveServer { server } => self.go("DELETE", format!("/users/@me/guilds/{}", seg(&server)), Some(json!({}))).await,
            Req::Kick { server, user, .. } => self.go("DELETE", format!("/guilds/{}/members/{}", seg(&server), seg(&user)), None).await,
            Req::Ban { server, user, reason, .. } => self.go("PUT", format!("/guilds/{}/bans/{}", seg(&server), seg(&user)), Some(if reason.is_empty() { json!({}) } else { json!({"reason": reason}) })).await,
            Req::Block { user, on } => self.go(if on { "PUT" } else { "DELETE" }, format!("/users/@me/relationships/{}", seg(&user)), on.then(|| json!({"type": 2}))).await,
            Req::Nick { name } => self.go("PATCH", "/users/@me".into(), Some(json!({"global_name": name}))).await,
            Req::Full { call } => self.call(call).await.map(|r| Answer::Full { reply: Box::new(r) }),
            _ => Err(Error::new("Fluxer can't do that")),
        }
    }

    fn page(&self, p: &Place, v: &Value, limit: usize) -> Outcome {
        let list = v.as_array().map(Vec::as_slice).unwrap_or_else(|| arr(&v["messages"]));
        Outcome::Page { messages: list.iter().map(|m| p.parse.message(m)).collect(), users: list.iter().filter(|m| !m["webhook_id"].is_string()).filter_map(|m| p.parse.user(&m["author"])).collect(), members: vec![], end: list.len() < limit }
    }

    async fn call(&self, c: Call) -> Result<Outcome> {
        let p = self.place().await?;
        let rest = &p.rest;
        let (m, path, body) = match c {
            Call::History { channel, before, limit } => {
                let mut path = format!("/channels/{}/messages?limit={limit}", seg(&channel));
                if let Some(b) = before { path += &format!("&before={}", seg(&b)) }
                return Ok(self.page(&p, &rest.get(&path).await?, limit));
            }
            Call::Around { channel, id, limit } => {
                let v = rest.get(&format!("/channels/{}/messages?limit={limit}&around={}", seg(&channel), seg(&id))).await?;
                return Ok(self.page(&p, &v, 0));
            }
            Call::Pins { channel } => {
                let v = rest.get(&format!("/channels/{}/messages/pins?limit=50", seg(&channel))).await?;
                return Ok(self.page(&p, &Value::Array(arr(&v["items"]).iter().map(|i| i["message"].clone()).collect()), usize::MAX));
            }
            Call::Search { channel, text } => {
                let v = rest.call("POST", "/search/messages", Some(json!({"content": text, "channel_id": [channel], "hits_per_page": 25}))).await?;
                if v["indexing"] == true { return Err(Error::new("Fluxer is still indexing this channel. Try again in a minute.")) }
                return Ok(self.page(&p, &v, usize::MAX));
            }
            Call::Send { channel, content, nonce, replies, ping_reply, files } => {
                let mut body = json!({"content": content, "nonce": nonce});
                if let Some(r) = replies.first() {
                    body["message_reference"] = json!({"message_id": r, "channel_id": channel});
                    if !ping_reply { body["allowed_mentions"] = json!({"replied_user": false, "parse": ["users", "roles", "everyone"]}) }
                }
                let body = if files.is_empty() { Body::Json(body) } else {
                    body["attachments"] = Value::Array(files.iter().enumerate().map(|(i, f)| if f.spoiler { json!({"id": i, "filename": f.name, "flags": 8}) } else { json!({"id": i, "filename": f.name}) }).collect());
                    Body::Form { fields: vec![("payload_json".into(), body.to_string())], files: files.iter().enumerate().map(|(i, f)| (format!("files[{i}]"), f.id)).collect() }
                };
                let v = rest.send("POST", &format!("/channels/{}/messages", seg(&channel)), &[], Some(body)).await?;
                return Ok(Outcome::Sent { message: Box::new(p.parse.message(&v)) });
            }
            Call::Pin { channel, id, on } => (if on { "PUT" } else { "DELETE" }, format!("/channels/{}/pins/{}", seg(&channel), seg(&id)), None),
            Call::Vote { channel, id, answers } => ("PUT", format!("/channels/{}/polls/{}/answers/@me", seg(&channel), seg(&id)), Some(json!({"answer_ids": answers}))),
            Call::CreatePoll { channel, question, answers, hours, multi } => ("POST", format!("/channels/{}/messages", seg(&channel)), Some(json!({"poll": {"question": {"text": question}, "answers": answers.iter().map(|a| json!({"poll_media": {"text": a}})).collect::<Vec<_>>(), "duration": hours, "allow_multiselect": multi}}))),
            Call::Thread { channel, id, name } => ("POST", format!("/channels/{}/messages/{}/threads", seg(&channel), seg(&id)), Some(json!({"name": name}))),
            Call::Save { channel, id } => ("POST", "/users/@me/saved-messages".into(), Some(json!({"channel_id": channel, "message_id": id}))),
            // Going backwards is ignored unless it says that was on purpose.
            Call::Unread { channel, id } => ("POST", format!("/channels/{}/messages/{}/ack", seg(&channel), seg(&id)), Some(json!({"manual": true, "mention_count": 0}))),
            Call::Report { channel, id, why } => ("POST", "/reports/message".into(), Some(json!({"channel_id": channel, "message_id": id, "category": "other", "additional_info": why}))),
            Call::OpenDm { users } => {
                let body = if let [one] = &users[..] { json!({"recipient_id": one}) } else { json!({"recipients": users}) };
                return Ok(Outcome::Channel { channel: p.parse.channel(&gated(rest, "POST", "/users/@me/channels", body).await?) });
            }
            Call::AddFriend { tag } => ("POST", "/users/@me/relationships".into(), Some(match tag.split_once('#') { Some((n, d)) => json!({"username": n, "discriminator": d}), None => json!({"username": tag}) })),
            Call::AcceptFriend { user } => ("PUT", format!("/users/@me/relationships/{}", seg(&user)), Some(json!({}))),
            Call::DropFriend { user } => ("DELETE", format!("/users/@me/relationships/{}", seg(&user)), None),
            Call::Invite { channel } => {
                let v = rest.call("POST", &format!("/channels/{}/invites", seg(&channel)), Some(json!({}))).await?;
                return Ok(Outcome::Text { text: format!("{}/invite/{}", p.web, s(&v["code"])) });
            }
            Call::CreateServer { name } => ("POST", "/guilds".into(), Some(json!({"name": name}))),
            Call::RenameServer { server, name } => ("PATCH", format!("/guilds/{}", seg(&server)), Some(json!({"name": name}))),
            Call::CreateChannel { server, name, voice } => ("POST", format!("/guilds/{}/channels", seg(&server)), Some(json!({"name": name, "type": if voice { 2 } else { 0 }}))),
            Call::EditChannel { channel, name, topic } => ("PATCH", format!("/channels/{}", seg(&channel)), Some(json!({"name": name, "topic": topic}))),
            Call::CreateRole { server, name } => ("POST", format!("/guilds/{}/roles", seg(&server)), Some(json!({"name": name}))),
            Call::SetRoles { server, user, roles } => ("PATCH", format!("/guilds/{}/members/{}", seg(&server), seg(&user)), Some(json!({"roles": roles}))),
            Call::Timeout { server, user, minutes } => ("PATCH", format!("/guilds/{}/members/{}", seg(&server), seg(&user)), Some(json!({"communication_disabled_until": rl_plugin_kit::write_date(host::now() + minutes * 60_000)}))),
            // Turns on the server's live events and asks for the member list next to the channel. It comes as events.
            Call::Focus { server, channel } => { self.op(14, json!({"subscriptions": {server: {"active": true, "typing": true, "member_list_channels": {channel: [[0, 99]]}}}})); return Ok(Outcome::Done) }
            Call::Profile { user, server } => {
                let mut path = format!("/users/{}/profile", seg(&user));
                if let Some(g) = server { path += &format!("?guild_id={}", seg(&g)) }
                let v = rest.get(&path).await?;
                let pr = &v["user_profile"];
                return Ok(Outcome::Profile { profile: Profile { bio: s(&pr["bio"]), pronouns: s(&pr["pronouns"]), banner: p.parse.img("banners", &user, &pr["banner"], 600) } });
            }
            Call::Status { presence, text } => {
                let st = match presence { Presence::Online => "online", Presence::Idle => "idle", Presence::Dnd | Presence::Focus => "dnd", Presence::Offline => "invisible" };
                let custom = if text.is_empty() { Value::Null } else { json!({"text": text}) };
                rest.call("PATCH", "/users/@me/settings", Some(json!({"status": st, "custom_status": custom}))).await?;
                self.op(3, json!({"status": st, "custom_status": custom}));
                return Ok(Outcome::Done);
            }
            Call::VoiceJoin { server, channel, ring, mute, deaf, direct } => {
                self.voice_leave();
                *self.voice.borrow_mut() = Some((server.clone(), channel.clone(), None));
                let mut d = json!({"guild_id": server, "channel_id": channel, "self_mute": mute, "self_deaf": deaf, "self_video": false, "self_stream": false, "is_mobile": host::device().1});
                // Agrees to connect straight to the others, if the channel does that.
                if direct { d["p2p"] = json!(true) }
                self.op(4, d);
                if server.is_some() || ring.is_empty() { return Ok(Outcome::Done) }
                ("POST", format!("/channels/{}/call/ring", seg(&channel)), Some(json!({"recipients": ring})))
            }
            Call::VoiceUpdate { mute, deaf, video, stream } => {
                if let Some((g, c, Some(conn))) = self.voice.borrow().clone() { self.voice_op(g.as_deref(), Some(&c), Some(&conn), mute, deaf, video, stream) }
                return Ok(Outcome::Done);
            }
            Call::VoiceSignal { to, data } => {
                if let Some((g, c, _)) = &*self.voice.borrow() { self.op(13, json!({"guild_id": g, "channel_id": c, "to": to, "data": data})) }
                return Ok(Outcome::Done);
            }
            Call::VoiceLeave => { self.voice_leave(); return Ok(Outcome::Done) }
            Call::Stage { server, channel, user, change } => {
                let mut b = json!({"channel_id": channel});
                match change {
                    StageChange::RaiseHand => b["request_to_speak_timestamp"] = json!(rl_plugin_kit::write_date(host::now())),
                    StageChange::LowerHand | StageChange::Accept => b["request_to_speak_timestamp"] = Value::Null,
                    StageChange::Listen => b["suppress"] = json!(true),
                    StageChange::Speak => b["suppress"] = json!(false),
                }
                ("PATCH", format!("/guilds/{}/voice-states/{}", seg(&server), user.map_or("@me".into(), |u| seg(&u))), Some(b))
            }
            Call::DeclineCall { channel, me } => ("POST", format!("/channels/{}/call/stop-ringing", seg(&channel)), Some(json!({"recipients": [me]}))),
            Call::Logout => ("POST", "/auth/logout".into(), None),
            Call::Catalogue => return Ok(Outcome::Text { text: include_str!("catalogue.tsv").into() }),
            Call::Raw { method, path, body } => return rest.call(&method, &path, body).await.map(|value| Outcome::Json { value }).map_err(Error::whole),
            Call::Login { user, password } => return match gated(rest, "POST", "/auth/login", json!({"login": user, "password": password})).await {
                Ok(v) => signed_in(&v),
                Err(e) if e.code == "IP_AUTHORIZATION_REQUIRED" => Ok(Outcome::Login { login: Login::CheckEmail { ticket: s(&e.body["ticket"]) } }),
                Err(e) => Err(e),
            },
            Call::LoginCode { ticket, code } => return signed_in(&rest.call("POST", "/auth/login/mfa/totp", Some(json!({"ticket": ticket, "code": code}))).await?),
            Call::EmailPoll { ticket } => {
                let v = rest.get(&format!("/auth/ip-authorization/poll?ticket={}", seg(&ticket))).await?;
                return Ok(v["token"].as_str().map_or(Outcome::NotYet, |t| Outcome::Login { login: Login::Done { token: t.into() } }));
            }
            Call::HandoffStart => {
                let v = rest.call("POST", "/auth/handoff/initiate", Some(json!({}))).await?;
                let (code, secret) = (s(&v["code"]), s(&v["poll_secret"]));
                return Ok(Outcome::Handoff { page: handoff_page(&p.web, None)?, filled: handoff_page(&p.web, Some(&code))?, code, secret });
            }
            Call::HandoffPoll { code, secret } => {
                let v = match rest.call("POST", &format!("/auth/handoff/{}/status", seg(&code)), Some(json!({"poll_secret": secret}))).await {
                    Ok(v) => v,
                    // Phones often lose the connection for a moment while the browser is in front.
                    Err(e) if e.status == 0 || e.status == 429 || e.status >= 500 => return Ok(Outcome::NotYet),
                    Err(e) => return Err(e),
                };
                return match v["status"].as_str() {
                    Some("completed") => signed_in(&v),
                    Some("denied") => Err(Error::new("The sign-in was declined on your other device")),
                    Some("expired") => Err(Error::new("The code expired. Start again for a new one.")),
                    _ => Ok(Outcome::NotYet),
                };
            }
        };
        rest.call(m, &path, body).await.map(|_| Outcome::Done)
    }

    fn op(&self, op: u8, d: Value) { self.out.push(json!({"op": op, "d": d})) }

    #[allow(clippy::too_many_arguments)]
    fn voice_op(&self, server: Option<&str>, channel: Option<&str>, conn: Option<&str>, mute: bool, deaf: bool, video: bool, stream: bool) {
        let mut d = json!({"guild_id": server, "channel_id": channel, "self_mute": mute, "self_deaf": deaf, "self_video": video, "self_stream": stream, "is_mobile": host::device().1});
        if let Some(c) = conn { d["connection_id"] = json!(c) }
        self.op(4, d);
    }

    fn voice_leave(&self) {
        if let Some((g, _, conn)) = self.voice.borrow_mut().take() {
            if g.is_none() || conn.is_some() { self.voice_op(g.as_deref(), None, conn.as_deref(), false, false, false, false) }
        }
    }
}

// ---------------------------------------------------------------- the live connection

#[derive(Default)]
struct Session { resume: Option<(String, u64)>, me: String }

/// Whether to try again, or that the account is finished with.
enum Ended { Retry(Option<String>), Stop }

async fn gateway(a: Rc<Account>) {
    let mut st = Session::default();
    let mut wait = 1u64;
    loop {
        let before = st.resume.as_ref().map(|r| r.1);
        let why = match session(&a, &mut st).await { Ended::Stop => return, Ended::Retry(None) => "Reconnecting to Fluxer…".into(), Ended::Retry(Some(e)) => format!("Can't connect: {e}") };
        host::log(&why);
        tell(Event::Disconnected(why));
        // Only a connection that did something resets the back-off.
        wait = if st.resume.as_ref().map(|r| r.1) != before { 1 } else { (wait * 2).min(60) };
        web::sleep(wait * 1000 + host::now() as u64 % 700).await;
    }
}

async fn session(a: &Account, st: &mut Session) -> Ended {
    let p = match a.place().await { Ok(p) => p, Err(e) => return Ended::Retry(Some(e.to_string())) };
    let (parse, sock) = (&p.parse, Socket::open(&format!("{}{}v=1&encoding=json", at_root(&p.gateway), if p.gateway.contains('?') { "&" } else { "?" })));
    let (mut beat, mut every, mut acked, mut ready) = (web::sleep(3_600_000), 3_600_000, true, false);
    let send = |v: Value| sock.send(&v.to_string());
    let identify = || {
        let (os, mobile) = host::device();
        json!({"op": 2, "d": {"token": a.token, "flags": FLAGS, "properties": {"os": os, "browser": "Rusty Lobby", "device": if mobile { "mobile" } else { "desktop" }, "mobile": mobile, "e2ee_capable": true}}})
    };
    loop {
        let v = match next(&beat, &a.out, ready, &sock).await {
            Next::Beat => {
                if !acked { return Ended::Retry(None) }
                acked = false;
                beat = web::sleep(every);
                send(json!({"op": 1, "d": st.resume.as_ref().map(|r| r.1)}));
                continue;
            }
            Next::Command(c) => { send(c); continue }
            Next::Live(Live::Open) => continue,
            Next::Live(Live::Closed(why)) => return match why.split(' ').next().unwrap_or_default() {
                "4004" => { tell(Event::LoggedOut); Ended::Stop }
                "4007" => { st.resume = None; Ended::Retry(None) }
                n if n.parse::<u16>().is_ok() => Ended::Retry(None),
                _ => Ended::Retry(Some(why).filter(|w| !w.is_empty() && !ready)),
            },
            Next::Live(Live::Text(t)) => match rl_plugin_kit::from_str::<Value>(&t) { Ok(v) => v, Err(e) => return Ended::Retry(Some(e.to_string())) },
        };
        let d = &v["d"];
        match v["op"].as_u64() {
            Some(10) => {
                every = d["heartbeat_interval"].as_u64().unwrap_or(41_250).max(1000);
                beat = web::sleep(every);
                send(match &st.resume { Some((id, seq)) => json!({"op": 6, "d": {"token": a.token, "session_id": id, "seq": seq}}), None => identify() });
            }
            Some(1) => send(json!({"op": 1, "d": st.resume.as_ref().map(|r| r.1)})),
            Some(11) => acked = true,
            Some(7) => return Ended::Retry(None),
            Some(9) => {
                st.resume = None;
                if ready { return Ended::Retry(None) }
                send(identify());
            }
            Some(12) if d["code"] == "VOICE_P2P_CONSENT_REQUIRED" => tell(Event::VoiceDirectOnly),
            Some(12) => tell(Event::VoiceRefused(voice_error(d["code"].as_str().unwrap_or_default(), d["message"].as_str()))),
            Some(0) => {
                let t = v["t"].as_str().unwrap_or_default();
                if t == "READY" { st.resume = Some((s(&d["session_id"]), 0)); st.me = s(&d["user"]["id"]); }
                if let (Some(r), Some(q)) = (st.resume.as_mut(), v["s"].as_u64()) { r.1 = q }
                ready |= matches!(t, "READY" | "RESUMED");
                if t == "READY" { host::tell(vec![Ev::World { world: Box::new(parse.ready(d)) }]); continue }
                if t == "VOICE_SERVER_UPDATE" { if let Some(vs) = a.voice.borrow_mut().as_mut() { vs.2 = os(&d["connection_id"]) } }
                let l = parse.dispatch(t, d).into_iter().filter_map(|e| match e {
                    // The list names who is being rung; only our own entry matters here.
                    Event::Ring { from, ringing: true, .. } if from != st.me => None,
                    Event::Ring { channel, ringing: true, .. } => Some(Event::Ring { channel, from: arr(&d["voice_states"]).first().map(|x| s(&x["user_id"])).unwrap_or_default(), ringing: true }),
                    e => Some(e),
                });
                host::tell(l.map(|e| Ev::Full { event: Box::new(e) }).collect());
            }
            _ => {}
        }
    }
}

/// What the server published usually has no path. It needs at least a `/`, or the request is malformed.
fn at_root(u: &str) -> String { if u.split_once("://").is_some_and(|x| !x.1.contains(['/', '?'])) { format!("{u}/") } else { u.into() } }

fn voice_error(code: &str, message: Option<&str>) -> String {
    match code {
        "VOICE_PERMISSION_DENIED" => "You don't have permission to join this voice channel",
        "VOICE_CHANNEL_FULL" | "STAGE_FULL" => "This voice channel is full",
        "VOICE_CONNECTION_LIMIT_REACHED" => "You're already in this channel on too many devices",
        "VOICE_MEMBER_TIMED_OUT" => "You're timed out in this server",
        "VOICE_P2P_UNAVAILABLE" => "Fluxer can't set up a direct call for you in this channel right now",
        _ => return message.filter(|m| !m.is_empty()).map_or_else(|| format!("Couldn't join voice ({code})"), String::from),
    }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_page() {
        assert_eq!(handoff_page("https://web.fluxer.app/", Some("ABCDEF-123456")).unwrap(), "https://web.fluxer.app/login?handoff=1&code=ABCDEF-123456");
        assert_eq!(handoff_page("https://a.example", None).unwrap(), "https://a.example/login?handoff=1");
        for bad in ["", "javascript:alert(1)", "file:///etc"] { assert!(handoff_page(bad, None).is_err()) }
    }
    #[test]
    fn live_addresses_always_have_a_path() {
        for (a, b) in [("wss://a.b", "wss://a.b/"), ("wss://a.b/ws", "wss://a.b/ws"), ("wss://a.b?x=2", "wss://a.b?x=2")] { assert_eq!(at_root(a), b) }
    }
}
