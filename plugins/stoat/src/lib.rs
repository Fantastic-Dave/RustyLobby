//! Stoat (formerly Revolt): finding a server, signing in, requests, uploads and the live connection.

mod read;

use read::{arr, os, s, Mirror, Parse, VideoLimit};
use rl_plugin_kit::{full::*, host, json, plugin, web::{self, next, seg, Error, Live, Next, Queue, Rest, Result, Socket}, Answer, Body, Ev, Plugin, Req, Value, Values};
use std::{cell::RefCell, rc::Rc};

const API: &str = "https://api.stoat.chat";
const READY: &str = "ready=users&ready=servers&ready=channels&ready=members&ready=emojis&ready=voice_states&ready=channel_unreads";

struct Place {
    rest: Rest,
    files: Rest,
    ws: String,
    app: String,
    /// Voice server names, best first.
    nodes: Vec<String>,
    video: VideoLimit,
    parse: Parse,
}

struct Account {
    server: String,
    token: String,
    place: RefCell<Option<Rc<Place>>>,
    out: Queue<Value>,
    me: RefCell<String>,
}

pub struct Stoat(Rc<Account>);
plugin!(Stoat, "plugin.json");

impl Plugin for Stoat {
    fn start(_: Values, account: Option<Values>) -> Self {
        let v = account.unwrap_or_default();
        let get = |k: &str| v.get(k).cloned().unwrap_or_default();
        let a = Rc::new(Account { server: get("server"), token: get("token"), place: RefCell::default(), out: Queue::default(), me: RefCell::default() });
        if !a.token.is_empty() { web::spawn(live(a.clone())) }
        Stoat(a)
    }

    fn ask(&mut self, id: u64, req: Req) -> Option<std::result::Result<Answer, String>> {
        let a = self.0.clone();
        web::answer(id, async move { a.req(req).await.map_err(String::from) });
        None
    }
}

fn tell(e: Event) { host::tell(vec![Ev::Full { event: Box::new(e) }]) }

fn signed_in(v: &Value) -> Result<Outcome> {
    let login = match v["result"].as_str() {
        Some("Success") => Login::Done { token: s(&v["token"]) },
        Some("MFA") => Login::NeedsCode { ticket: s(&v["ticket"]) },
        Some("Disabled") => return Err(Error::new("This account is disabled")),
        _ => return Err(Error::new("The server sent an unexpected sign-in answer")),
    };
    Ok(Outcome::Login { login })
}

impl Account {
    async fn place(&self) -> Result<Rc<Place>> {
        if let Some(p) = &*self.place.borrow() { return Ok(p.clone()) }
        // People's own servers put the API under /api.
        let list = if self.server.is_empty() { vec![API.to_string()] } else { vec![format!("{}/api", self.server), self.server.clone()] };
        let mut last = Error::new("Can't reach Stoat");
        for api in list {
            match Rest::new(&api, &[]).get("/").await {
                Ok(v) if v["ws"].is_string() => {
                    let f = &v["features"];
                    let end = |v: &Value| s(v).trim_end_matches('/').to_string();
                    let (files, proxy) = (end(&f["autumn"]["url"]), end(&f["january"]["url"]));
                    let head = [("X-Session-Token", self.token.as_str())];
                    let head = if self.token.is_empty() { &head[..0] } else { &head[..] };
                    let p = Rc::new(Place {
                        rest: Rest::new(&api, head), files: Rest::new(&files, head), ws: s(&v["ws"]), app: s(&v["app"]),
                        nodes: arr(&f["livekit"]["nodes"]).iter().map(|n| s(&n["name"])).collect(),
                        video: VideoLimit::read(&f["limits"]), parse: Parse { files, proxy, api },
                    });
                    *self.place.borrow_mut() = Some(p.clone());
                    return Ok(p);
                }
                Ok(_) => last = Error::new("That address isn't a Stoat server"),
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
            Req::React { channel, id, emoji, on } => self.go(if on { "PUT" } else { "DELETE" }, format!("/channels/{}/messages/{}/reactions/{}", seg(&channel), seg(&id), seg(&emoji)), None).await,
            Req::Typing { channel } => { self.out.push(json!({"type": "BeginTyping", "channel": channel})); Ok(Answer::Done) }
            Req::Read { channel, id } => self.go("PUT", format!("/channels/{}/ack/{}", seg(&channel), seg(&id)), None).await,
            Req::CloseChannel { channel } => self.go("DELETE", format!("/channels/{}", seg(&channel)), None).await,
            Req::Join { name } => self.go("POST", format!("/invites/{}", seg(&name)), None).await,
            Req::LeaveServer { server } => self.go("DELETE", format!("/servers/{}", seg(&server)), None).await,
            Req::Kick { server, user, .. } => self.go("DELETE", format!("/servers/{}/members/{}", seg(&server), seg(&user)), None).await,
            Req::Ban { server, user, reason, .. } => self.go("PUT", format!("/servers/{}/bans/{}", seg(&server), seg(&user)), Some(if reason.is_empty() { json!({}) } else { json!({"reason": reason}) })).await,
            Req::Block { user, on } => self.go(if on { "PUT" } else { "DELETE" }, format!("/users/{}/block", seg(&user)), None).await,
            Req::Nick { name } => self.go("PATCH", "/users/@me".into(), Some(json!({"display_name": name}))).await,
            Req::Full { call } => self.call(call).await.map(|r| Answer::Full { reply: Box::new(r) }),
            _ => Err(Error::new("Stoat can't do that")),
        }
    }

    fn page(&self, p: &Place, v: &Value, limit: usize) -> Outcome {
        let list = v.as_array().map(Vec::as_slice).unwrap_or_else(|| arr(&v["messages"]));
        let me = self.me.borrow();
        Outcome::Page { messages: list.iter().map(|m| p.parse.message_for(m, &me)).collect(), users: arr(&v["users"]).iter().filter_map(|u| p.parse.user(u)).collect(), members: arr(&v["members"]).iter().map(|m| p.parse.member(m)).collect(), end: list.len() < limit }
    }

    async fn find(&self, p: &Place, channel: &str, text: Option<String>) -> Result<Outcome> {
        let mut body = json!({"limit": 50, "include_users": true, "sort": "Latest"});
        match text { Some(t) => body["query"] = json!(t), None => body["pinned"] = json!(true) }
        Ok(self.page(p, &p.rest.call("POST", &format!("/channels/{}/search", seg(channel)), Some(body)).await?, usize::MAX))
    }

    async fn call(&self, c: Call) -> Result<Outcome> {
        let p = self.place().await?;
        let rest = &p.rest;
        let (m, path, body) = match c {
            Call::History { channel, before, limit } => {
                let mut path = format!("/channels/{}/messages?limit={limit}&include_users=true", seg(&channel));
                if let Some(b) = before { path += &format!("&before={}", seg(&b)) }
                return Ok(self.page(&p, &rest.get(&path).await?, limit));
            }
            Call::Around { channel, id, limit } => {
                let v = rest.get(&format!("/channels/{}/messages?limit={limit}&nearby={}&include_users=true", seg(&channel), seg(&id))).await?;
                return Ok(self.page(&p, &v, 0));
            }
            Call::Pins { channel } => return self.find(&p, &channel, None).await,
            Call::Search { channel, text } => return self.find(&p, &channel, Some(text)).await,
            Call::Send { channel, content, nonce, replies, ping_reply, files } => {
                let mut ids = vec![];
                for f in files {
                    let v = p.files.send("POST", "/attachments", &[], Some(Body::Form { fields: vec![], files: vec![("file".into(), f.id)] })).await?;
                    ids.push(os(&v["id"]).ok_or_else(|| Error::new("The file server didn't return an ID"))?);
                }
                let mut body = json!({"content": content, "nonce": nonce, "replies": replies.iter().map(|r| json!({"id": r, "mention": ping_reply, "fail_if_not_exists": false})).collect::<Vec<_>>()});
                if !ids.is_empty() { body["attachments"] = json!(ids) }
                return Ok(Outcome::Sent { message: Box::new(p.parse.message(&rest.call("POST", &format!("/channels/{}/messages", seg(&channel)), Some(body)).await?)) });
            }
            Call::Pin { channel, id, on } => (if on { "POST" } else { "DELETE" }, format!("/channels/{}/messages/{}/pin", seg(&channel), seg(&id)), None),
            Call::Unread { channel, id } => ("PUT", format!("/channels/{}/ack/{}", seg(&channel), seg(&id)), None),
            Call::Report { id, why, .. } => ("POST", "/safety/report".into(), Some(json!({"content": {"type": "Message", "id": id, "report_reason": "NoneSpecified"}, "additional_context": why}))),
            Call::OpenDm { users } => {
                let v = if let [one] = &users[..] { rest.get(&format!("/users/{}/dm", seg(one))).await? } else { rest.call("POST", "/channels/create", Some(json!({"name": "New group", "users": users}))).await? };
                return Ok(Outcome::Channel { channel: p.parse.channel(&v) });
            }
            Call::AddFriend { tag } => ("POST", "/users/friend".into(), Some(json!({"username": tag}))),
            Call::AcceptFriend { user } => ("PUT", format!("/users/{}/friend", seg(&user)), None),
            Call::DropFriend { user } => ("DELETE", format!("/users/{}/friend", seg(&user)), None),
            Call::Invite { channel } => {
                let v = rest.call("POST", &format!("/channels/{}/invites", seg(&channel)), Some(json!({}))).await?;
                return Ok(Outcome::Text { text: format!("{}/invite/{}", p.app, s(&v["_id"])) });
            }
            Call::CreateServer { name } => ("POST", "/servers/create".into(), Some(json!({"name": name}))),
            Call::RenameServer { server, name } => ("PATCH", format!("/servers/{}", seg(&server)), Some(json!({"name": name}))),
            Call::CreateChannel { server, name, voice } => ("POST", format!("/servers/{}/channels", seg(&server)), Some(json!({"type": if voice { "Voice" } else { "Text" }, "name": name}))),
            Call::EditChannel { channel, name, topic } => ("PATCH", format!("/channels/{}", seg(&channel)), Some(json!({"name": name, "description": topic}))),
            Call::CreateRole { server, name } => ("POST", format!("/servers/{}/roles", seg(&server)), Some(json!({"name": name}))),
            Call::SetRoles { server, user, roles } => ("PATCH", format!("/servers/{}/members/{}", seg(&server), seg(&user)), Some(json!({"roles": roles}))),
            Call::Timeout { server, user, minutes } => ("PATCH", format!("/servers/{}/members/{}", seg(&server), seg(&user)), Some(json!({"timeout": rl_plugin_kit::write_date(host::now() + minutes * 60_000)}))),
            Call::Focus { server, .. } => {
                self.out.push(json!({"type": "Subscribe", "server_id": server}));
                let v = rest.get(&format!("/servers/{}/members", seg(&server))).await?;
                return Ok(Outcome::People { members: arr(&v["members"]).iter().map(|m| p.parse.member(m)).collect(), users: arr(&v["users"]).iter().filter_map(|u| p.parse.user(u)).collect() });
            }
            Call::Profile { user, .. } => {
                let v = rest.get(&format!("/users/{}/profile", seg(&user))).await?;
                return Ok(Outcome::Profile { profile: Profile { bio: s(&v["content"]), pronouns: String::new(), banner: p.parse.file(&v["background"]) } });
            }
            Call::Status { presence, text } => {
                let on = match presence { Presence::Online => "Online", Presence::Idle => "Idle", Presence::Focus => "Focus", Presence::Dnd => "Busy", Presence::Offline => "Invisible" };
                ("PATCH", "/users/@me".into(), Some(if text.is_empty() { json!({"status": {"presence": on}, "remove": ["StatusText"]}) } else { json!({"status": {"presence": on, "text": text}}) }))
            }
            Call::VoiceJoin { channel, ring, .. } => {
                let mut last = Error::new("This server has no voice servers");
                for node in &p.nodes {
                    let mut body = json!({"node": node, "force_disconnect": true});
                    if !ring.is_empty() { body["recipients"] = json!(ring) }
                    match rest.call("POST", &format!("/channels/{}/join_call", seg(&channel)), Some(body)).await {
                        Ok(v) => return Ok(Outcome::Grant { grant: VoiceGrant { url: s(&v["url"]), token: s(&v["token"]), channel, max_pixels: self.video(&p), ..Default::default() } }),
                        Err(e) if e.code == "UnknownNode" || e.status >= 500 => last = e,
                        Err(e) => return Err(e),
                    }
                }
                return Err(last);
            }
            // Stoat reads mute and sharing from the voice server, and only lets people in a call stop it ringing.
            Call::VoiceUpdate { .. } | Call::VoiceSignal { .. } | Call::VoiceLeave | Call::DeclineCall { .. } => return Ok(Outcome::Done),
            Call::Logout => ("POST", "/auth/session/logout".into(), None),
            Call::Catalogue => return Ok(Outcome::Text { text: include_str!("catalogue.tsv").into() }),
            Call::Raw { method, path, body } => return rest.call(&method, &path, body).await.map(|value| Outcome::Json { value }).map_err(Error::whole),
            Call::Login { user, password } => return signed_in(&rest.call("POST", "/auth/session/login", Some(json!({"email": user, "password": password, "friendly_name": "Rusty Lobby"}))).await?),
            Call::LoginCode { ticket, code } => {
                // Authenticator codes are six digits; recovery codes are longer.
                let key = if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) { "totp_code" } else { "recovery_code" };
                return signed_in(&rest.call("POST", "/auth/session/login", Some(json!({"mfa_ticket": ticket, "mfa_response": {key: code}, "friendly_name": "Rusty Lobby"}))).await?);
            }
            Call::Vote { .. } | Call::CreatePoll { .. } => return Err(Error::new("Stoat has no polls")),
            Call::Thread { .. } | Call::Save { .. } | Call::Stage { .. } | Call::EmailPoll { .. } | Call::HandoffStart | Call::HandoffPoll { .. } => return Err(Error::new("Stoat can't do that")),
        };
        rest.call(m, &path, body).await.map(|_| Outcome::Done)
    }

    fn video(&self, p: &Place) -> u32 { p.video.of(&self.me.borrow(), host::now()) }
}

// ---------------------------------------------------------------- the live connection

/// Whether to try again, or that the account is finished with.
enum Ended { Retry(Option<String>), Stop }

async fn live(a: Rc<Account>) {
    let mut m = Mirror::default();
    let mut wait = 1u64;
    loop {
        let mut ready = false;
        let why = match session(&a, &mut m, &mut ready).await { Ended::Stop => return, Ended::Retry(None) => "Reconnecting to Stoat…".into(), Ended::Retry(Some(e)) => format!("Can't connect: {e}") };
        host::log(&why);
        tell(Event::Disconnected(why));
        wait = if ready { 1 } else { (wait * 2).min(60) };
        web::sleep(wait * 1000 + host::now() as u64 % 700).await;
    }
}

async fn session(a: &Account, m: &mut Mirror, ready: &mut bool) -> Ended {
    let p = match a.place().await { Ok(p) => p, Err(e) => return Ended::Retry(Some(e.to_string())) };
    m.p = p.parse.clone();
    let sock = Socket::open(&format!("{}{}version=1&format=json&{READY}", p.ws, if p.ws.contains('?') { "&" } else if p.ws.split_once("://").is_some_and(|x| x.1.contains('/')) { "?" } else { "/?" }));
    let (mut beat, mut unanswered) = (web::sleep(15_000), 0);
    loop {
        let t = match next(&beat, &a.out, *ready, &sock).await {
            Next::Beat => {
                if unanswered > 2 { return Ended::Retry(None) }
                unanswered += 1;
                beat = web::sleep(15_000);
                sock.send(r#"{"type":"Ping","data":0}"#);
                continue;
            }
            Next::Command(c) => { sock.send(&c.to_string()); continue }
            // In a message, not the address, so the token stays out of server logs.
            Next::Live(Live::Open) => { sock.send(&json!({"type": "Authenticate", "token": a.token}).to_string()); continue }
            Next::Live(Live::Closed(why)) => return Ended::Retry(Some(why).filter(|w| !w.is_empty() && !*ready && !w.starts_with(|c: char| c.is_ascii_digit()))),
            Next::Live(Live::Text(t)) => t,
        };
        unanswered = 0;
        let v: Value = match rl_plugin_kit::from_str(&t) { Ok(v) => v, Err(e) => return Ended::Retry(Some(e.to_string())) };
        match v["type"].as_str() {
            Some("Error") => {
                if matches!(v["data"]["type"].as_str().or(v["error"].as_str()).unwrap_or_default(), "InvalidSession" | "OnboardingNotFinished") { tell(Event::LoggedOut); return Ended::Stop }
                return Ended::Retry(None);
            }
            Some("Logout") => { tell(Event::LoggedOut); return Ended::Stop }
            Some("Ready") => {
                *ready = true;
                let world = m.ready(&v);
                *a.me.borrow_mut() = m.me.clone();
                host::tell(vec![Ev::World { world: Box::new(world) }]);
            }
            _ => host::tell(m.event(&v).into_iter().map(|mut e| {
                if let Event::VoiceGrant(g) = &mut e { g.max_pixels = a.video(&p) }
                Ev::Full { event: Box::new(e) }
            }).collect()),
        }
    }
}
