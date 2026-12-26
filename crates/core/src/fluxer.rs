//! Fluxer: instance discovery, sign-in, REST and the gateway.

use crate::{altcha, model::*, rest::*, FilePart, Login, OutMessage, Profile};
use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use serde_json::{json, Value};
use std::{collections::HashMap, sync::{Arc, Mutex}, time::Duration};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message as Ws;

/// Tried in order when no instance is given: the service is moving between these domains.
const ORIGINS: [&str; 4] = ["https://web.fluxer.com", "https://fluxer.com", "https://web.fluxer.app", "https://fluxer.app"];
/// Merge reactions, threads, stages.
const FLAGS: u64 = (1 << 1) | (1 << 2) | (1 << 4);
const FEATURES: (&str, &str) = ("X-Fluxer-Features", "channel_threads,stage_channels");

#[derive(Clone, Debug)]
pub struct Instance {
    pub api: String,
    pub gateway: String,
    pub media: String,
    pub web: String,
}

pub async fn discover(http: &reqwest::Client, origin: Option<&str>) -> Result<Instance> {
    let list: Vec<String> = match origin.map(str::trim).filter(|s| !s.is_empty()) {
        Some(o) => vec![crate::normalise_origin(o)?],
        None => ORIGINS.iter().map(|s| s.to_string()).collect(),
    };
    let mut last = ApiError::local("Can't reach Fluxer");
    for o in list {
        let rest = Rest::new(http.clone(), &o, &[])?;
        match rest.get("/.well-known/fluxer").await {
            Ok(v) if v["endpoints"]["gateway"].is_string() => {
                let e = &v["endpoints"];
                let g = |k: &str| e[k].as_str().unwrap_or_default().trim_end_matches('/').to_string();
                let api = if e["api_public"].is_string() { g("api_public") } else { g("api") };
                for u in [&api, &g("gateway"), &g("media")] { crate::safety::endpoint(u, &o)? }
                return Ok(Instance { api: format!("{api}/v1"), gateway: g("gateway"), media: g("media"), web: g("webapp") });
            }
            Ok(_) => last = ApiError::local("That address isn't a Fluxer instance"),
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// Runs a request, solving the proof-of-work check if the server asks for it.
async fn gated(rest: &Rest, method: Method, path: &str, body: Value) -> Result<Value> {
    let mut token: Option<String> = None;
    for _ in 0..3 {
        let mut r = rest.req(method.clone(), path).json(&body);
        if let Some(t) = &token {
            r = r.header("X-Captcha-Token", t);
        }
        match rest.send(r).await {
            Err(e) if matches!(e.code.as_str(), "CAPTCHA_REQUIRED" | "INVALID_CAPTCHA") => {
                let c = e.body["altcha_challenge"].clone();
                token = tokio::task::spawn_blocking(move || altcha::solve(&c)).await.ok().flatten();
                if token.is_none() {
                    return Err(e);
                }
            }
            other => return other,
        }
    }
    Err(ApiError::local("The server kept asking for a new check. Try again later."))
}

fn signed_in(v: &Value) -> Result<Login> {
    if let Some(t) = v["token"].as_str() {
        return Ok(Login::Done { token: t.into() });
    }
    if v["mfa"].as_bool() == Some(true) || v["ticket"].is_string() {
        return Ok(Login::NeedsCode { ticket: s(&v["ticket"]) });
    }
    Err(ApiError::local("The server sent an unexpected sign-in answer"))
}

pub async fn login(http: &reqwest::Client, i: &Instance, user: &str, password: &str) -> Result<Login> {
    let rest = Rest::new(http.clone(), &i.api, &[])?;
    match gated(&rest, Method::POST, "/auth/login", json!({"login": user, "password": password})).await {
        Ok(v) => signed_in(&v),
        Err(e) if e.code == "IP_AUTHORIZATION_REQUIRED" => Ok(Login::CheckEmail { ticket: s(&e.body["ticket"]) }),
        Err(e) => Err(e),
    }
}

pub async fn login_code(http: &reqwest::Client, i: &Instance, ticket: &str, code: &str) -> Result<Login> {
    let rest = Rest::new(http.clone(), &i.api, &[])?;
    signed_in(&rest.call(Method::POST, "/auth/login/mfa/totp", Some(json!({"ticket": ticket, "code": code}))).await?)
}

/// One poll while the person opens the emailed link. `None` means not yet.
pub async fn poll_email(http: &reqwest::Client, i: &Instance, ticket: &str) -> Result<Option<Login>> {
    let rest = Rest::new(http.clone(), &i.api, &[])?;
    let v = rest.send(rest.req(Method::GET, "/auth/ip-authorization/poll").query(&[("ticket", ticket)])).await?;
    Ok(v["token"].as_str().map(|t| Login::Done { token: t.into() }))
}

pub struct Handoff {
    pub code: String,
    secret: String,
}

/// Sign-in by approving a code on a device that is already signed in. No password reaches this app.
pub async fn handoff_start(http: &reqwest::Client, i: &Instance) -> Result<Handoff> {
    let rest = Rest::new(http.clone(), &i.api, &[])?;
    let v = rest.call(Method::POST, "/auth/handoff/initiate", Some(json!({}))).await?;
    Ok(Handoff { code: s(&v["code"]), secret: s(&v["poll_secret"]) })
}

/// The page where someone signed in to Fluxer approves the code. Its front page has no way there.
/// The code is filled in when there is one.
pub fn handoff_page(i: &Instance, code: Option<&str>) -> Result<String> {
    // The address comes from the server, and goes to the system to open.
    if !i.web.starts_with("https://") && !i.web.starts_with("http://") { return Err(ApiError::local("This server doesn't say where its website is")) }
    let page = format!("{}/login?handoff=1", i.web.trim_end_matches('/'));
    Ok(match code { Some(c) => format!("{page}&code={}", seg(c)), None => page })
}

pub async fn handoff_poll(http: &reqwest::Client, i: &Instance, h: &Handoff) -> Result<Option<Login>> {
    let rest = Rest::new(http.clone(), &i.api, &[])?;
    let v = rest.call(Method::POST, &format!("/auth/handoff/{}/status", seg(&h.code)), Some(json!({"poll_secret": h.secret}))).await;
    let v = match v {
        Ok(v) => v,
        // Phones often lose the connection for a moment while the browser is in front.
        Err(e) if e.status == 0 || e.status == 429 || e.status >= 500 => return Ok(None),
        Err(e) => return Err(e),
    };
    match v["status"].as_str() {
        Some("completed") => signed_in(&v).map(Some),
        Some("denied") => Err(ApiError::local("The sign-in was declined on your other device")),
        Some("expired") => Err(ApiError::local("The code expired. Start again for a new one.")),
        _ => Ok(None),
    }
}

// ---------------------------------------------------------------- parsing

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}
fn os(v: &Value) -> Option<String> {
    v.as_str().filter(|x| !x.is_empty()).map(String::from)
}
fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn time(v: &Value) -> i64 {
    v.as_str().and_then(|t| chrono::DateTime::parse_from_rfc3339(t).ok()).map_or(0, |t| t.timestamp_millis())
}
fn colour(v: &Value) -> Option<String> {
    v.as_i64().filter(|c| *c != 0).map(|c| format!("#{:06x}", c & 0xff_ffff))
}

/// JSON to model. Only needs to know where images live.
#[derive(Clone)]
pub struct Parse {
    pub media: String,
}

impl Parse {
    fn img(&self, kind: &str, owner: &str, hash: &Value, size: u32) -> Option<String> {
        Some(format!("{}/{kind}/{owner}/{}.webp?size={size}", self.media, os(hash)?))
    }

    fn user(&self, v: &Value) -> Option<User> {
        let id = os(&v["id"])?;
        Some(User {
            username: os(&v["username"])?,
            discriminator: s(&v["discriminator"]),
            display: os(&v["global_name"]),
            avatar: self.img("avatars", &id, &v["avatar"], 160),
            bot: v["bot"].as_bool().unwrap_or(false),
            id,
            ..Default::default()
        })
    }

    fn member(&self, guild: &str, v: &Value) -> Option<Member> {
        let user = os(&v["user"]["id"])?;
        let avatar = os(&v["avatar"]).map(|h| format!("{}/guilds/{guild}/users/{user}/avatars/{h}.webp?size=160", self.media));
        Some(Member { user, nick: os(&v["nick"]), avatar, roles: arr(&v["roles"]).iter().map(s).collect() })
    }

    fn role(&self, v: &Value) -> Role {
        Role { id: s(&v["id"]), name: s(&v["name"]), colour: colour(&v["color"]), order: v["position"].as_i64().unwrap_or(0), hoist: v["hoist"].as_bool().unwrap_or(false) }
    }

    fn emoji(&self, v: &Value) -> Emoji {
        let id = s(&v["id"]);
        Emoji { url: format!("{}/emojis/{id}.webp?size=96", self.media), id, name: s(&v["name"]), animated: v["animated"].as_bool().unwrap_or(false) }
    }

    pub fn channel(&self, v: &Value) -> Channel {
        let kind = match v["type"].as_i64().unwrap_or(0) {
            1 => ChannelKind::Dm,
            2 => ChannelKind::Voice,
            3 => ChannelKind::Group,
            4 => ChannelKind::Category,
            5 => ChannelKind::Announcement,
            10..=12 => ChannelKind::Thread,
            13 => ChannelKind::Stage,
            15 | 16 => ChannelKind::Forum,
            998 => ChannelKind::Link,
            999 => ChannelKind::Notes,
            _ => ChannelKind::Text,
        };
        let id = s(&v["id"]);
        Channel {
            icon: self.img("icons", &id, &v["icon"], 160),
            id,
            server: os(&v["guild_id"]),
            kind,
            name: s(&v["name"]),
            topic: s(&v["topic"]),
            parent: os(&v["parent_id"]),
            position: v["position"].as_i64().unwrap_or(0),
            recipients: arr(&v["recipients"]).iter().map(|r| s(&r["id"])).collect(),
            owner: os(&v["owner_id"]),
            last_message: os(&v["last_message_id"]),
            nsfw: v["nsfw"].as_bool().unwrap_or(false),
            slowmode: v["rate_limit_per_user"].as_u64().unwrap_or(0),
            url: os(&v["url"]),
        }
    }

    fn voice(&self, v: &Value) -> VoiceState {
        let b = |k: &str| v[k].as_bool().unwrap_or(false);
        VoiceState { user: s(&v["user_id"]), channel: s(&v["channel_id"]), connection: os(&v["connection_id"]), mute: b("self_mute") || b("mute") || b("suppress"), deaf: b("self_deaf") || b("deaf"), video: b("self_video"), stream: b("self_stream"), p2p: b("p2p"),
            stage: match (b("suppress"), v["request_to_speak_timestamp"].is_string()) { (false, false) => StageRole::Speaker, (true, false) => StageRole::Audience, (true, true) => StageRole::HandUp, (false, true) => StageRole::Invited } }
    }

    /// A guild from Ready, Guild Create or Guild Sync, as the events that rebuild it.
    fn guild(&self, v: &Value) -> Vec<Event> {
        let id = s(&v["id"]);
        if v["unavailable"].as_bool() == Some(true) && !v["properties"].is_object() {
            return vec![];
        }
        let p = &v["properties"];
        let members: HashMap<Id, Member> = arr(&v["members"]).iter().filter_map(|m| self.member(&id, m)).map(|m| (m.user.clone(), m)).collect();
        let mut out: Vec<Event> = arr(&v["members"]).iter().filter_map(|m| self.user(&m["user"])).map(Event::User).collect();
        out.push(Event::Server(Box::new(Server {
            name: s(&p["name"]),
            description: String::new(),
            icon: self.img("icons", &id, &p["icon"], 160),
            owner: s(&p["owner_id"]),
            roles: arr(&v["roles"]).iter().map(|r| self.role(r)).map(|r| (r.id.clone(), r)).collect(),
            emojis: arr(&v["emojis"]).iter().map(|e| self.emoji(e)).collect(),
            members,
            member_count: v["member_count"].as_u64().unwrap_or(0) as usize,
            id: id.clone(),
        })));
        for c in arr(&v["channels"]).iter().chain(arr(&v["threads"])) {
            let mut c = self.channel(c);
            c.server = Some(id.clone());
            out.push(Event::Channel(c));
        }
        out.extend(arr(&v["voice_states"]).iter().map(|x| Event::Voice { state: self.voice(x), joined: true }));
        out
    }

    fn reaction(&self, e: &Value) -> Reaction {
        let name = s(&e["name"]);
        match os(&e["id"]) {
            Some(id) => Reaction { key: format!("{name}:{id}"), text: format!(":{name}:"), image: Some(format!("{}/emojis/{id}.webp?size=48", self.media)), ..Default::default() },
            None => Reaction { key: name.clone(), text: name, ..Default::default() },
        }
    }

    fn embed(&self, e: &Value) -> Embed {
        let m = [&e["image"], &e["thumbnail"], &e["video"]].into_iter().find(|m| m.is_object()).unwrap_or(&Value::Null);
        let mut text = s(&e["description"]);
        for f in arr(&e["fields"]) {
            text.push_str(&format!("\n**{}**\n{}", s(&f["name"]), s(&f["value"])));
        }
        let video_only = m == &e["video"];
        Embed {
            site: os(&e["provider"]["name"]).or_else(|| os(&e["author"]["name"])).unwrap_or_default(),
            title: s(&e["title"]),
            url: os(&e["url"]),
            text: text.trim().to_string(),
            // Only through Fluxer's proxy. Fetching the original would show its owner our address.
            image: if video_only { None } else { os(&m["proxy_url"]) },
            width: m["width"].as_u64().unwrap_or(0) as u32,
            height: m["height"].as_u64().unwrap_or(0) as u32,
            colour: colour(&e["color"]),
        }
    }

    pub fn message(&self, v: &Value) -> Message {
        let a = &v["author"];
        let author = s(&a["id"]);
        let hook = v["webhook_id"].is_string();
        let content = s(&v["content"]);
        let who = os(&a["global_name"]).unwrap_or_else(|| s(&a["username"]));
        let target = arr(&v["mentions"]).first().map(|m| os(&m["global_name"]).unwrap_or_else(|| s(&m["username"])));
        let system = match v["type"].as_i64().unwrap_or(0) {
            1 => Some(format!("{who} added {}", target.unwrap_or_else(|| "someone".into()))),
            2 => Some(match target { Some(t) if t != who => format!("{who} removed {t}"), _ => format!("{who} left") }),
            3 => Some(if v["call"]["ended_timestamp"].is_string() { format!("{who} started a call that has ended") } else { format!("{who} started a call") }),
            4 => Some(format!("{who} renamed this to {content}")),
            5 => Some(format!("{who} changed the icon")),
            6 => Some(format!("{who} pinned a message")),
            7 => Some(format!("{who} joined the server")),
            12 => Some(format!("{who} followed {content} here")),
            18 => Some(format!("{who} started a thread: {content}")),
            27 => Some(format!("{who} started the stage: {content}")),
            28 => Some(format!("The stage ended: {content}")),
            29 => Some(format!("{who} is now a speaker")),
            30 => Some(format!("{who} raised a hand")),
            31 => Some(format!("The stage topic is now {content}")),
            46 => Some("A poll ended".into()),
            _ => None,
        };
        let mut attachments: Vec<Attachment> = arr(&v["attachments"]).iter().map(|a| {
            let ct = s(&a["content_type"]);
            let kind = if ct.starts_with("image/") { MediaKind::Image } else if ct.starts_with("video/") { MediaKind::Video } else if ct.starts_with("audio/") { MediaKind::Audio } else { MediaKind::File };
            Attachment { name: crate::safety::plain(&s(&a["filename"])), preview: if kind == MediaKind::Image { os(&a["proxy_url"]).or_else(|| os(&a["url"])) } else { None }, url: s(&a["url"]), kind, size: a["size"].as_u64().unwrap_or(0), width: a["width"].as_u64().unwrap_or(0) as u32, height: a["height"].as_u64().unwrap_or(0) as u32 }
        }).collect();
        for st in arr(&v["stickers"]) {
            let url = format!("{}/stickers/{}.webp?size=320", self.media, s(&st["id"]));
            attachments.push(Attachment { name: s(&st["name"]), preview: Some(url.clone()), url, kind: MediaKind::Image, width: 160, height: 160, ..Default::default() });
        }
        let r = &v["referenced_message"];
        let replies = if r.is_object() {
            vec![Reply { id: s(&r["id"]), author: os(&r["author"]["global_name"]).unwrap_or_else(|| s(&r["author"]["username"])), text: s(&r["content"]) }]
        } else if v["type"].as_i64() == Some(19) {
            vec![Reply { id: s(&v["message_reference"]["message_id"]), ..Default::default() }]
        } else {
            vec![]
        };
        // Forwarded messages keep their text in a snapshot.
        let snap = &v["message_snapshots"][0];
        let content = if content.is_empty() && snap.is_object() { format!("*Forwarded*\n{}", s(&snap["content"])) } else { content };
        let p = &v["poll"];
        let poll = p.is_object().then(|| {
            let counts = arr(&p["results"]["answer_counts"]);
            let mine = arr(&p["results"]["me_answer_ids"]);
            Poll {
                question: s(&p["question"]["text"]),
                multi: p["allow_multiselect"].as_bool().unwrap_or(false),
                closed: p["results"]["is_finalized"].as_bool().unwrap_or(false),
                answers: arr(&p["answers"]).iter().map(|a| {
                    let id = a["answer_id"].as_i64().unwrap_or(0);
                    let c = counts.iter().find(|c| c["id"].as_i64() == Some(id));
                    PollAnswer { id, text: s(&a["poll_media"]["text"]), votes: c.and_then(|c| c["count"].as_u64()).unwrap_or(0) as u32, me: c.is_some_and(|c| c["me_voted"] == true) || mine.iter().any(|m| m.as_i64() == Some(id)) }
                }).collect(),
            }
        });
        Message {
            id: s(&v["id"]),
            channel: s(&v["channel_id"]),
            author_name: hook.then(|| s(&a["username"])),
            author_avatar: if hook { self.img("avatars", &author, &a["avatar"], 160) } else { None },
            author,
            content,
            time: time(&v["timestamp"]),
            edited: v["edited_timestamp"].is_string(),
            pinned: v["pinned"].as_bool().unwrap_or(false),
            system,
            attachments,
            embeds: arr(&v["embeds"]).iter().map(|e| self.embed(e)).collect(),
            reactions: arr(&v["reactions"]).iter().map(|r| Reaction { count: r["count"].as_u64().unwrap_or(1) as u32, me: r["me"].as_bool().unwrap_or(false), ..self.reaction(&r["emoji"]) }).collect(),
            replies,
            mentions: arr(&v["mentions"]).iter().map(|m| s(&m["id"])).collect(),
            mention_all: v["mention_everyone"].as_bool().unwrap_or(false),
            poll,
            thread: os(&v["thread"]["id"]),
            nonce: os(&v["nonce"]),
        }
    }

    fn presence(&self, v: &Value, user: Id) -> Event {
        let presence = match v["status"].as_str() {
            Some("online") => Presence::Online,
            Some("idle") => Presence::Idle,
            Some("dnd") => Presence::Dnd,
            _ => Presence::Offline,
        };
        Event::Presence { user, presence, status: Some(s(&v["custom_status"]["text"])) }
    }

    fn relation(v: &Value) -> Relation {
        match v["type"].as_i64() {
            Some(1) => Relation::Friend,
            Some(2) => Relation::Blocked,
            Some(3) => Relation::Incoming,
            Some(4) => Relation::Outgoing,
            _ => Relation::None,
        }
    }

    pub fn ready(&self, v: &Value) -> State {
        let mut st = State { me: s(&v["user"]["id"]), ..Default::default() };
        let mut put = |e| st.apply(e);
        for u in arr(&v["users"]).iter().chain([&v["user"]]) {
            if let Some(u) = self.user(u) { put(Event::User(u)) }
        }
        for r in arr(&v["relationships"]) {
            if let Some(u) = self.user(&r["user"]) { put(Event::User(u)) }
            put(Event::Relation { user: s(&r["id"]), relation: Self::relation(r) });
        }
        for c in arr(&v["private_channels"]) {
            for u in arr(&c["recipients"]) {
                if let Some(u) = self.user(u) { put(Event::User(u)) }
            }
            put(Event::Channel(self.channel(c)));
        }
        for g in arr(&v["guilds"]) {
            self.guild(g).into_iter().for_each(&mut put);
        }
        for p in arr(&v["presences"]) {
            put(self.presence(p, s(&p["user"]["id"])));
        }
        put(Event::Presence { user: s(&v["user"]["id"]), presence: Presence::Online, status: None });
        for r in arr(&v["read_states"]) {
            put(Event::Read { channel: s(&r["id"]), last: s(&r["last_message_id"]), mentions: r["mention_count"].as_u64().unwrap_or(0) as u32 });
        }
        // The account's own server order, when it has one.
        let order: Vec<String> = arr(&v["user_settings"]["guild_positions"]).iter().map(s).collect();
        st.server_order.sort_by_key(|id| order.iter().position(|o| o == id).unwrap_or(usize::MAX));
        st
    }

    pub fn dispatch(&self, t: &str, v: &Value) -> Vec<Event> {
        let chan = || s(&v["channel_id"]);
        let guild = || s(&v["guild_id"]);
        let mid = || s(&v["message_id"]);
        match t {
            "READY" => vec![Event::Reset(Box::new(self.ready(v)))],
            "RESUMED" => vec![Event::Connected],
            "USER_UPDATE" => self.user(v).map(Event::User).into_iter().collect(),
            "GUILD_CREATE" | "GUILD_SYNC" => self.guild(v),
            "GUILD_UPDATE" => vec![Event::ServerPatch { id: s(&v["id"]), name: os(&v["name"]), icon: Some(self.img("icons", &s(&v["id"]), &v["icon"], 160)), description: None, owner: os(&v["owner_id"]) }],
            "GUILD_DELETE" if v["unavailable"] != true => vec![Event::ServerGone(s(&v["id"]))],
            "GUILD_ROLE_CREATE" | "GUILD_ROLE_UPDATE" => vec![Event::Role { server: guild(), role: self.role(&v["role"]) }],
            "GUILD_ROLE_UPDATE_BULK" => arr(&v["roles"]).iter().map(|r| Event::Role { server: guild(), role: self.role(r) }).collect(),
            "GUILD_ROLE_DELETE" => vec![Event::RoleGone { server: guild(), role: s(&v["role_id"]) }],
            "GUILD_EMOJIS_UPDATE" => vec![Event::Emojis { server: guild(), emojis: arr(&v["emojis"]).iter().map(|e| self.emoji(e)).collect() }],
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" | "THREAD_CREATE" | "THREAD_UPDATE" => {
                let mut out: Vec<Event> = arr(&v["recipients"]).iter().filter_map(|u| self.user(u)).map(Event::User).collect();
                out.push(Event::Channel(self.channel(v)));
                out
            }
            "CHANNEL_UPDATE_BULK" | "THREAD_LIST_SYNC" => arr(&v["channels"]).iter().chain(arr(&v["threads"])).map(|c| {
                let mut c = self.channel(c);
                c.server = c.server.or_else(|| os(&v["guild_id"]));
                Event::Channel(c)
            }).collect(),
            "CHANNEL_DELETE" | "THREAD_DELETE" => vec![Event::ChannelGone(s(&v["id"]))],
            "RELATIONSHIP_ADD" | "RELATIONSHIP_UPDATE" => {
                let mut out: Vec<Event> = self.user(&v["user"]).map(Event::User).into_iter().collect();
                out.push(Event::Relation { user: s(&v["id"]), relation: Self::relation(v) });
                out
            }
            "RELATIONSHIP_REMOVE" => vec![Event::Relation { user: s(&v["id"]), relation: Relation::None }],
            "GUILD_MEMBER_ADD" | "GUILD_MEMBER_UPDATE" => vec![Event::Members { server: guild(), members: self.member(&guild(), v).into_iter().collect(), users: self.user(&v["user"]).into_iter().collect() }],
            "GUILD_MEMBER_REMOVE" => vec![Event::MemberGone { server: guild(), user: s(&v["user"]["id"]) }],
            "GUILD_MEMBERS_CHUNK" | "GUILD_MEMBER_LIST_UPDATE" => {
                let list: Vec<&Value> = arr(&v["members"]).iter().chain(arr(&v["ops"]).iter().flat_map(|o| arr(&o["items"])).map(|i| &i["member"])).filter(|m| m.is_object()).collect();
                let mut out = vec![Event::Members { server: guild(), members: list.iter().filter_map(|m| self.member(&guild(), m)).collect(), users: list.iter().filter_map(|m| self.user(&m["user"])).collect() }];
                out.extend(list.iter().filter(|m| m["presence"].is_object()).map(|m| self.presence(&m["presence"], s(&m["user"]["id"]))));
                out.extend(arr(&v["presences"]).iter().map(|p| self.presence(p, s(&p["user"]["id"]))));
                out
            }
            "PRESENCE_UPDATE" => vec![self.presence(v, s(&v["user"]["id"]))],
            "PRESENCE_UPDATE_BULK" => arr(&v["presences"]).iter().map(|p| self.presence(p, s(&p["user"]["id"]))).collect(),
            "PASSIVE_UPDATES" => arr(&v["voice_states"]).iter().map(|x| Event::Voice { state: self.voice(x), joined: x["channel_id"].is_string() }).collect(),
            "MESSAGE_CREATE" => {
                let member = os(&v["guild_id"]).and_then(|g| {
                    let mut m = v["member"].clone();
                    m.as_object_mut()?.insert("user".into(), json!({"id": v["author"]["id"]}));
                    self.member(&g, &m).map(|m| (g, m))
                });
                vec![Event::Message { msg: Box::new(self.message(v)), author: if v["webhook_id"].is_string() { None } else { self.user(&v["author"]) }, member }]
            }
            "MESSAGE_UPDATE" => vec![Event::MessageEdit(Box::new(self.message(v)))],
            "MESSAGE_DELETE" => vec![Event::MessageGone { channel: chan(), ids: vec![s(&v["id"])] }],
            "MESSAGE_DELETE_BULK" => vec![Event::MessageGone { channel: chan(), ids: arr(&v["ids"]).iter().map(s).collect() }],
            "MESSAGE_ACK" => vec![Event::Read { channel: chan(), last: mid(), mentions: v["mention_count"].as_u64().unwrap_or(0) as u32 }],
            "MESSAGE_REACTION_ADD" | "MESSAGE_REACTION_REMOVE" => vec![Event::React { channel: chan(), id: mid(), user: s(&v["user_id"]), reaction: self.reaction(&v["emoji"]), add: t.ends_with("ADD") }],
            "MESSAGE_REACTION_ADD_MANY" => arr(&v["reactions"]).iter().flat_map(|r| {
                let users: Vec<String> = match arr(&r["user_ids"]) { [] => vec![s(&r["user_id"])], l => l.iter().map(s).collect() };
                users.into_iter().map(|u| Event::React { channel: chan(), id: mid(), user: u, reaction: self.reaction(&r["emoji"]), add: true }).collect::<Vec<_>>()
            }).collect(),
            "MESSAGE_REACTION_REMOVE_ALL" => vec![Event::ReactClear { channel: chan(), id: mid(), key: None }],
            "MESSAGE_REACTION_REMOVE_EMOJI" => vec![Event::ReactClear { channel: chan(), id: mid(), key: Some(self.reaction(&v["emoji"]).key) }],
            "MESSAGE_POLL_VOTE_ADD" | "MESSAGE_POLL_VOTE_REMOVE" => vec![Event::PollVote { channel: chan(), id: mid(), user: s(&v["user_id"]), answer: v["answer_id"].as_i64().unwrap_or(0), add: t.ends_with("ADD") }],
            "TYPING_START" => vec![Event::Typing { channel: chan(), user: s(&v["user_id"]), on: true }],
            "VOICE_STATE_UPDATE" => vec![Event::Voice { state: self.voice(v), joined: v["channel_id"].is_string() }],
            "VOICE_SIGNAL" => vec![Event::VoiceSignal { from: s(&v["from"]), user: s(&v["user_id"]), data: v["data"].clone() }],
            "VOICE_SERVER_UPDATE" if v["p2p"] == true => vec![Event::VoiceGrant(VoiceGrant { channel: chan(), url: String::new(), token: String::new(), connection: os(&v["connection_id"]), e2ee_key: None,
                direct: Some(arr(&v["ice_servers"]).iter().flat_map(|i| arr(&i["urls"])).map(s).filter(|u| u.starts_with("stun:")).collect()) })],
            "VOICE_SERVER_UPDATE" => match (os(&v["token"]), os(&v["endpoint"])) {
                (Some(token), Some(url)) => vec![Event::VoiceGrant(VoiceGrant { channel: chan(), url, token, connection: os(&v["connection_id"]), e2ee_key: os(&v["e2ee_key"]), direct: None })],
                _ => vec![Event::VoiceRefused("Fluxer's answer for this call couldn't be read".into())],
            },
            "CALL_CREATE" | "CALL_UPDATE" => {
                let mut out: Vec<Event> = arr(&v["voice_states"]).iter().map(|x| Event::Voice { state: self.voice(x), joined: true }).collect();
                // Who rings is filtered by the caller, which knows our own ID.
                out.extend(arr(&v["ringing"]).iter().map(|r| Event::Ring { channel: chan(), from: s(r), ringing: true }));
                if arr(&v["ringing"]).is_empty() { out.push(Event::Ring { channel: chan(), from: String::new(), ringing: false }) }
                out
            }
            "CALL_DELETE" => vec![Event::Ring { channel: chan(), from: String::new(), ringing: false }],
            _ => vec![],
        }
    }
}

// ---------------------------------------------------------------- client

#[derive(Clone)]
pub struct Fluxer {
    pub rest: Rest,
    pub inst: Instance,
    pub parse: Parse,
    ws: UnboundedSender<Value>,
    /// Channel and connection ID of our own voice membership.
    voice: Arc<Mutex<Option<(Option<Id>, Id, Option<String>)>>>,
}

impl Fluxer {
    pub fn start(http: reqwest::Client, inst: Instance, token: String, events: UnboundedSender<Event>) -> Result<Self> {
        let rest = Rest::new(http, &inst.api, &[("Authorization", &token), FEATURES])?;
        let parse = Parse { media: inst.media.clone() };
        let (ws, rx) = unbounded_channel();
        let c = Fluxer { rest, parse: parse.clone(), ws, voice: Default::default(), inst: inst.clone() };
        tokio::spawn(gateway(inst.gateway, token, parse, rx, events, c.voice.clone()));
        Ok(c)
    }

    fn op(&self, op: u8, d: Value) {
        let _ = self.ws.send(json!({"op": op, "d": d}));
    }

    /// Opens a server: turns on its live events and asks for the member list next to `channel`.
    pub fn focus(&self, server: &str, channel: &str) {
        self.op(14, json!({"subscriptions": {server: {"active": true, "typing": true, "member_list_channels": {channel: [[0, 99]]}}}}));
    }

    fn page(&self, v: &Value) -> (Vec<Message>, Vec<User>, Vec<Member>) {
        let list = v.as_array().map(Vec::as_slice).unwrap_or_else(|| arr(&v["messages"]));
        (list.iter().map(|m| self.parse.message(m)).collect(), list.iter().filter(|m| !m["webhook_id"].is_string()).filter_map(|m| self.parse.user(&m["author"])).collect(), vec![])
    }

    pub async fn history(&self, channel: &str, before: Option<&str>, limit: usize) -> Result<(Vec<Message>, Vec<User>, Vec<Member>)> {
        let mut p = format!("/channels/{}/messages?limit={limit}", seg(channel));
        if let Some(b) = before { p += &format!("&before={}", seg(b)) }
        Ok(self.page(&self.rest.get(&p).await?))
    }

    pub async fn pins(&self, channel: &str) -> Result<(Vec<Message>, Vec<User>, Vec<Member>)> {
        let v = self.rest.get(&format!("/channels/{}/messages/pins?limit=50", seg(channel))).await?;
        Ok(self.page(&Value::Array(arr(&v["items"]).iter().map(|i| i["message"].clone()).collect())))
    }

    pub async fn search(&self, channel: &str, text: &str) -> Result<(Vec<Message>, Vec<User>, Vec<Member>)> {
        let v = self.rest.call(Method::POST, "/search/messages", Some(json!({"content": text, "channel_id": [channel], "hits_per_page": 25}))).await?;
        if v["indexing"] == true {
            return Err(ApiError::local("Fluxer is still indexing this channel. Try again in a minute."));
        }
        Ok(self.page(&v))
    }

    pub async fn send(&self, channel: &str, m: OutMessage) -> Result<Message> {
        let mut body = json!({"content": m.content, "nonce": m.nonce});
        if let Some(r) = m.replies.first() {
            body["message_reference"] = json!({"message_id": r, "channel_id": channel});
            if !m.ping_reply { body["allowed_mentions"] = json!({"replied_user": false, "parse": ["users", "roles", "everyone"]}) }
        }
        let path = format!("/channels/{}/messages", seg(channel));
        let v = if m.files.is_empty() {
            self.rest.call(Method::POST, &path, Some(body)).await?
        } else {
            body["attachments"] = Value::Array(m.files.iter().enumerate().map(|(i, f)| json!({"id": i, "filename": f.name})).collect());
            let mut form = reqwest::multipart::Form::new().text("payload_json", body.to_string());
            for (i, f) in m.files.into_iter().enumerate() {
                form = form.part(format!("files[{i}]"), part(f)?);
            }
            self.rest.send(self.rest.req(Method::POST, &path).multipart(form)).await?
        };
        Ok(self.parse.message(&v))
    }

    pub async fn react(&self, channel: &str, id: &str, key: &str, add: bool) -> Result<()> {
        let m = if add { Method::PUT } else { Method::DELETE };
        self.rest.call(m, &format!("/channels/{}/messages/{}/reactions/{}/@me", seg(channel), seg(id), seg(key)), None).await.map(drop)
    }

    pub async fn open_dm(&self, users: &[Id]) -> Result<Channel> {
        let body = if users.len() == 1 { json!({"recipient_id": users[0]}) } else { json!({"recipients": users}) };
        Ok(self.parse.channel(&gated(&self.rest, Method::POST, "/users/@me/channels", body).await?))
    }

    pub async fn create_channel(&self, server: &str, name: &str, voice: bool) -> Result<()> {
        self.rest.call(Method::POST, &format!("/guilds/{}/channels", seg(server)), Some(json!({"name": name, "type": if voice { 2 } else { 0 }}))).await.map(drop)
    }

    pub async fn profile(&self, user: &str, server: Option<&str>) -> Result<Profile> {
        let mut p = format!("/users/{}/profile", seg(user));
        if let Some(g) = server { p += &format!("?guild_id={}", seg(g)) }
        let v = self.rest.get(&p).await?;
        let pr = &v["user_profile"];
        Ok(Profile { bio: s(&pr["bio"]), pronouns: s(&pr["pronouns"]), banner: self.parse.img("banners", user, &pr["banner"], 600) })
    }

    pub async fn set_status(&self, presence: Presence, text: &str) -> Result<()> {
        let st = match presence { Presence::Online => "online", Presence::Idle => "idle", Presence::Dnd | Presence::Focus => "dnd", Presence::Offline => "invisible" };
        let custom = if text.is_empty() { Value::Null } else { json!({"text": text}) };
        self.rest.call(Method::PATCH, "/users/@me/settings", Some(json!({"status": st, "custom_status": custom}))).await?;
        self.op(3, json!({"status": st, "custom_status": custom}));
        Ok(())
    }

    fn voice_op(&self, server: Option<&str>, channel: Option<&str>, conn: Option<&str>, mute: bool, deaf: bool, video: bool, stream: bool) {
        let mut d = json!({"guild_id": server, "channel_id": channel, "self_mute": mute, "self_deaf": deaf, "self_video": video, "self_stream": stream, "is_mobile": cfg!(target_os = "android")});
        if let Some(c) = conn { d["connection_id"] = json!(c) }
        self.op(4, d);
    }

    /// The grant arrives as [`Event::VoiceGrant`]. `direct` agrees to connect straight to the others, if the channel does that.
    pub fn voice_join(&self, server: Option<&str>, channel: &str, mute: bool, deaf: bool, direct: bool) {
        self.voice_leave();
        *self.voice.lock().unwrap() = Some((server.map(String::from), channel.into(), None));
        let mut d = json!({"guild_id": server, "channel_id": channel, "self_mute": mute, "self_deaf": deaf, "self_video": false, "self_stream": false, "is_mobile": cfg!(target_os = "android")});
        if direct { d["p2p"] = json!(true) }
        self.op(4, d);
    }

    /// Passes a message to one other connection in a direct call.
    pub fn voice_signal(&self, to: &str, data: Value) {
        if let Some((g, c, _)) = &*self.voice.lock().unwrap() { self.op(13, json!({"guild_id": g, "channel_id": c, "to": to, "data": data})) }
    }

    /// Moves someone, or us when `user` is `None`, between speaking and listening on a stage.
    pub async fn stage(&self, server: &str, channel: &str, user: Option<&str>, change: StageChange) -> Result<()> {
        let mut b = json!({"channel_id": channel});
        match change {
            StageChange::RaiseHand => b["request_to_speak_timestamp"] = json!(crate::iso_now()),
            StageChange::LowerHand | StageChange::Accept => b["request_to_speak_timestamp"] = Value::Null,
            StageChange::Listen => b["suppress"] = json!(true),
            StageChange::Speak => b["suppress"] = json!(false),
        }
        self.rest.call(Method::PATCH, &format!("/guilds/{}/voice-states/{}", seg(server), user.map_or("@me".into(), seg)), Some(b)).await.map(drop)
    }

    pub fn voice_update(&self, mute: bool, deaf: bool, video: bool, stream: bool) {
        if let Some((g, c, Some(conn))) = self.voice.lock().unwrap().clone() {
            self.voice_op(g.as_deref(), Some(&c), Some(&conn), mute, deaf, video, stream);
        }
    }

    pub fn voice_leave(&self) {
        if let Some((g, _, conn)) = self.voice.lock().unwrap().take() {
            if g.is_none() || conn.is_some() {
                self.voice_op(g.as_deref(), None, conn.as_deref(), false, false, false, false);
            }
        }
    }
}

pub(crate) fn part(f: FilePart) -> Result<reqwest::multipart::Part> {
    reqwest::multipart::Part::bytes(f.data).file_name(f.name).mime_str(&f.mime).map_err(ApiError::from)
}

struct Resume {
    session: String,
    seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StageChange {
    RaiseHand,
    LowerHand,
    Accept,
    /// Move to the audience. Also turns an invite down.
    Listen,
    /// For someone else, this invites them.
    Speak,
}

enum Ended {
    Retry,
    Stop,
}

async fn gateway(url: String, token: String, parse: Parse, mut cmds: UnboundedReceiver<Value>, events: UnboundedSender<Event>, voice: Arc<Mutex<Option<(Option<Id>, Id, Option<String>)>>>) {
    let url = format!("{url}{}v=1&encoding=json", if url.contains('?') { '&' } else { '?' });
    let mut resume: Option<Resume> = None;
    let mut me = String::new();
    let mut wait = 1u64;
    loop {
        let before = resume.as_ref().map(|r| r.seq);
        match session(&url, &token, &parse, &mut cmds, &events, &voice, &mut resume, &mut me).await {
            Ok(Ended::Stop) => return,
            Ok(Ended::Retry) => log::info!("fluxer gateway closed, reconnecting"),
            Err(e) => log::warn!("fluxer gateway: {e}"),
        }
        if events.send(Event::Disconnected("Reconnecting to Fluxer…".into())).is_err() {
            return;
        }
        // Only a connection that did something resets the back-off.
        wait = if resume.as_ref().map(|r| r.seq) != before { 1 } else { (wait * 2).min(60) };
        tokio::time::sleep(Duration::from_millis(wait * 1000 + now_ms() as u64 % 700)).await;
    }
}

#[allow(clippy::too_many_arguments)]
async fn session(url: &str, token: &str, parse: &Parse, cmds: &mut UnboundedReceiver<Value>, events: &UnboundedSender<Event>, voice: &Mutex<Option<(Option<Id>, Id, Option<String>)>>, resume: &mut Option<Resume>, me: &mut String) -> std::result::Result<Ended, Box<dyn std::error::Error + Send + Sync>> {
    let (sock, _) = tokio::time::timeout(Duration::from_secs(20), tokio_tungstenite::connect_async(url)).await??;
    let (mut tx, mut rx) = sock.split();
    let mut beat = tokio::time::interval(Duration::from_secs(3600));
    let mut acked = true;
    let mut ready = false;
    let identify = || {
        let os = match std::env::consts::OS { "android" => "Android", "windows" => "Windows", "macos" => "macOS", _ => "Linux" };
        let mobile = cfg!(target_os = "android");
        json!({"op": 2, "d": {"token": token, "flags": FLAGS, "properties": {"os": os, "browser": "Rusty Lobby", "device": if mobile { "mobile" } else { "desktop" }, "mobile": mobile, "e2ee_capable": true}}})
    };
    loop {
        tokio::select! {
            _ = beat.tick() => {
                if !acked { return Ok(Ended::Retry) }
                acked = false;
                tx.send(Ws::text(json!({"op": 1, "d": resume.as_ref().map(|r| r.seq)}).to_string())).await?;
            }
            c = cmds.recv(), if ready => match c {
                Some(c) => tx.send(Ws::text(c.to_string())).await?,
                // The account was signed out or the app is closing.
                None => { let _ = tx.close().await; return Ok(Ended::Stop) }
            },
            m = rx.next() => {
                let text = match m {
                    Some(Ok(Ws::Text(t))) => t,
                    Some(Ok(Ws::Close(f))) => {
                        let code = f.map_or(0u16, |f| f.code.into());
                        return Ok(match code {
                            4004 => { let _ = events.send(Event::LoggedOut); Ended::Stop }
                            4007 => { *resume = None; Ended::Retry }
                            _ => Ended::Retry,
                        });
                    }
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(e.into()),
                    None => return Ok(Ended::Retry),
                };
                let v: Value = serde_json::from_str(&text)?;
                let d = &v["d"];
                match v["op"].as_u64() {
                    Some(10) => {
                        let every = Duration::from_millis(d["heartbeat_interval"].as_u64().unwrap_or(41_250).max(1000));
                        beat = tokio::time::interval_at(tokio::time::Instant::now() + every, every);
                        let hello = match resume {
                            Some(r) => json!({"op": 6, "d": {"token": token, "session_id": r.session, "seq": r.seq}}),
                            None => identify(),
                        };
                        tx.send(Ws::text(hello.to_string())).await?;
                    }
                    Some(1) => tx.send(Ws::text(json!({"op": 1, "d": resume.as_ref().map(|r| r.seq)}).to_string())).await?,
                    Some(11) => acked = true,
                    Some(7) => return Ok(Ended::Retry),
                    Some(9) => {
                        *resume = None;
                        if ready { return Ok(Ended::Retry) }
                        tx.send(Ws::text(identify().to_string())).await?;
                    }
                    Some(12) if d["code"] == "VOICE_P2P_CONSENT_REQUIRED" => { let _ = events.send(Event::VoiceDirectOnly); }
                    Some(12) => { let _ = events.send(Event::VoiceRefused(voice_error(d["code"].as_str().unwrap_or_default(), d["message"].as_str()))); }
                    Some(0) => {
                        let t = v["t"].as_str().unwrap_or_default();
                        if t == "READY" {
                            *resume = Some(Resume { session: s(&d["session_id"]), seq: 0 });
                            *me = s(&d["user"]["id"]);
                        }
                        if let (Some(r), Some(q)) = (resume.as_mut(), v["s"].as_u64()) { r.seq = q }
                        ready |= matches!(t, "READY" | "RESUMED");
                        if t == "VOICE_SERVER_UPDATE" {
                            if let Some(vs) = voice.lock().unwrap().as_mut() { vs.2 = os(&d["connection_id"]) }
                        }
                        for e in parse.dispatch(t, d) {
                            let e = match e {
                                // The list names who is being rung; only our own entry matters here.
                                Event::Ring { from, ringing: true, .. } if from != *me => continue,
                                Event::Ring { channel, ringing: true, .. } => {
                                    let from = arr(&d["voice_states"]).first().map(|x| s(&x["user_id"])).unwrap_or_default();
                                    Event::Ring { channel, from, ringing: true }
                                }
                                e => e,
                            };
                            if events.send(e).is_err() { return Ok(Ended::Stop) }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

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
        let i = |web: &str| Instance { api: String::new(), gateway: String::new(), media: String::new(), web: web.into() };
        assert_eq!(handoff_page(&i("https://web.fluxer.app/"), Some("ABCDEF-123456")).unwrap(), "https://web.fluxer.app/login?handoff=1&code=ABCDEF-123456");
        assert_eq!(handoff_page(&i("https://a.example"), None).unwrap(), "https://a.example/login?handoff=1");
        for bad in ["", "javascript:alert(1)", "file:///etc"] { assert!(handoff_page(&i(bad), None).is_err()) }
    }
}
