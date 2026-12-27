//! Stoat (formerly Revolt): discovery, sign-in, REST, uploads and the events socket.

use crate::{fluxer::part, model::*, rest::*, FilePart, Login, OutMessage, Profile};
use futures_util::{SinkExt, StreamExt};
use reqwest::Method;
use serde_json::{json, Value};
use std::{collections::HashMap, time::Duration};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio_tungstenite::tungstenite::Message as Ws;

const API: &str = "https://api.stoat.chat";
const READY: &str = "ready=users&ready=servers&ready=channels&ready=members&ready=emojis&ready=voice_states&ready=channel_unreads";

#[derive(Clone, Debug)]
pub struct Instance {
    pub api: String,
    pub ws: String,
    pub files: String,
    pub proxy: String,
    pub app: String,
    /// Voice server names, best first.
    pub nodes: Vec<String>,
    pub video: VideoLimit,
}

/// How big a video each account may send, in pixels. Stoat removes people from the call for sending more.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoLimit {
    new: u32,
    usual: u32,
    /// How long an account counts as new.
    new_ms: i64,
}

impl VideoLimit {
    fn read(limits: &Value) -> Self {
        // Without an answer, these are what Stoat comes with.
        let size = |v: &Value, or: u32| match arr(&v["video_resolution"]) { [w, h] => (w.as_u64().unwrap_or(0) * h.as_u64().unwrap_or(0)) as u32, _ => or };
        VideoLimit { new: size(&limits["new_user"], 1080 * 720), usual: size(&limits["default"], 1280 * 720), new_ms: limits["global"]["new_user_hours"].as_i64().unwrap_or(72) * 3_600_000 }
    }
    /// 0 is no limit.
    pub fn of(&self, user: &str, now: i64) -> u32 {
        // An hour's margin, as clocks differ.
        if now - ulid_ms(user) <= self.new_ms + 3_600_000 { self.new } else { self.usual }
    }
}

pub async fn discover(http: &reqwest::Client, origin: Option<&str>) -> Result<Instance> {
    let list = match origin.map(str::trim).filter(|s| !s.is_empty()) {
        // Self-hosted servers put the API under /api.
        Some(o) => { let o = crate::normalise_origin(o)?; vec![format!("{o}/api"), o] }
        None => vec![API.to_string()],
    };
    let mut last = ApiError::local("Can't reach Stoat");
    for api in list {
        match Rest::new(http.clone(), &api, &[])?.get("/").await {
            Ok(v) if v["ws"].is_string() => {
                let f = &v["features"];
                for u in [&v["ws"], &f["autumn"]["url"]] { crate::safety::endpoint(&s(u), &api)? }
                return Ok(Instance {
                    ws: s(&v["ws"]),
                    app: s(&v["app"]),
                    files: s(&f["autumn"]["url"]).trim_end_matches('/').into(),
                    proxy: s(&f["january"]["url"]).trim_end_matches('/').into(),
                    nodes: arr(&f["livekit"]["nodes"]).iter().map(|n| s(&n["name"])).collect(),
                    video: VideoLimit::read(&f["limits"]),
                    api,
                });
            }
            Ok(_) => last = ApiError::local("That address isn't a Stoat server"),
            Err(e) => last = e,
        }
    }
    Err(last)
}

fn signed_in(v: &Value) -> Result<Login> {
    match v["result"].as_str() {
        Some("Success") => Ok(Login::Done { token: s(&v["token"]) }),
        Some("MFA") => Ok(Login::NeedsCode { ticket: s(&v["ticket"]) }),
        Some("Disabled") => Err(ApiError::local("This account is disabled")),
        _ => Err(ApiError::local("The server sent an unexpected sign-in answer")),
    }
}

pub async fn login(http: &reqwest::Client, i: &Instance, email: &str, password: &str) -> Result<Login> {
    let rest = Rest::new(http.clone(), &i.api, &[])?;
    signed_in(&rest.call(Method::POST, "/auth/session/login", Some(json!({"email": email, "password": password, "friendly_name": "Rusty Lobby"}))).await?)
}

pub async fn login_code(http: &reqwest::Client, i: &Instance, ticket: &str, code: &str) -> Result<Login> {
    let rest = Rest::new(http.clone(), &i.api, &[])?;
    // Authenticator codes are six digits; recovery codes are longer.
    let key = if code.len() == 6 && code.bytes().all(|b| b.is_ascii_digit()) { "totp_code" } else { "recovery_code" };
    signed_in(&rest.call(Method::POST, "/auth/session/login", Some(json!({"mfa_ticket": ticket, "mfa_response": {key: code}, "friendly_name": "Rusty Lobby"}))).await?)
}

fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}
fn os(v: &Value) -> Option<String> {
    v.as_str().filter(|x| !x.is_empty()).map(String::from)
}
fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// IDs are ULIDs: the first ten characters are the creation time.
pub fn ulid_ms(id: &str) -> i64 {
    const A: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    if id.len() != 26 { return 0 }
    id.bytes().take(10).try_fold(0i64, |t, b| A.iter().position(|a| *a == b.to_ascii_uppercase()).map(|p| t * 32 + p as i64)).unwrap_or(0)
}

#[derive(Clone)]
pub struct Parse {
    pub files: String,
    pub proxy: String,
    pub api: String,
}

impl Parse {
    /// Outside images go through Stoat's proxy, so their hosts never see our address.
    fn outside(&self, url: &str) -> Option<String> {
        if url.starts_with(&self.files) { return Some(url.into()) }
        if self.proxy.is_empty() { None } else { Some(format!("{}/proxy?url={}", self.proxy, seg(url))) }
    }

    fn file(&self, v: &Value) -> Option<String> {
        Some(format!("{}/{}/{}", self.files, os(&v["tag"])?, os(&v["_id"])?))
    }

    fn user(&self, v: &Value) -> Option<User> {
        let id = os(&v["_id"])?;
        let online = v["online"].as_bool().unwrap_or(false);
        Some(User {
            username: s(&v["username"]),
            discriminator: s(&v["discriminator"]),
            display: os(&v["display_name"]),
            avatar: self.file(&v["avatar"]).or_else(|| Some(format!("{}/users/{id}/default_avatar", self.api))),
            bot: v["bot"].is_object(),
            presence: match (online, v["status"]["presence"].as_str()) {
                (false, _) | (_, Some("Invisible")) => Presence::Offline,
                (_, Some("Idle")) => Presence::Idle,
                (_, Some("Focus")) => Presence::Focus,
                (_, Some("Busy")) => Presence::Dnd,
                _ => Presence::Online,
            },
            status_text: s(&v["status"]["text"]),
            relation: match v["relationship"].as_str() {
                Some("Friend") => Relation::Friend,
                Some("Incoming") => Relation::Incoming,
                Some("Outgoing") => Relation::Outgoing,
                Some("Blocked") => Relation::Blocked,
                _ => Relation::None,
            },
            id,
        })
    }

    /// A user record is complete here, so presence and relation are set even when they go back to nothing.
    fn user_events(&self, v: &Value) -> Vec<Event> {
        let Some(u) = self.user(v) else { return vec![] };
        let (id, p, t, r) = (u.id.clone(), u.presence, u.status_text.clone(), u.relation);
        vec![Event::User(u), Event::Presence { user: id.clone(), presence: p, status: Some(t) }, Event::Relation { user: id, relation: r }]
    }

    fn member(&self, v: &Value) -> Member {
        Member { user: s(&v["_id"]["user"]), nick: os(&v["nickname"]), avatar: self.file(&v["avatar"]), roles: arr(&v["roles"]).iter().map(s).collect() }
    }

    fn role(&self, id: &str, v: &Value) -> Role {
        // Rank 0 is the highest on Stoat.
        Role { id: id.into(), name: s(&v["name"]), colour: os(&v["colour"]), order: -v["rank"].as_i64().unwrap_or(0), hoist: v["hoist"].as_bool().unwrap_or(false) }
    }

    fn emoji(&self, v: &Value) -> Emoji {
        let id = s(&v["_id"]);
        Emoji { url: format!("{}/emojis/{id}", self.files), id, name: s(&v["name"]), animated: v["animated"].as_bool().unwrap_or(false) }
    }

    fn channel(&self, v: &Value) -> Channel {
        let id = s(&v["_id"]);
        let kind = match v["channel_type"].as_str() {
            Some("SavedMessages") => ChannelKind::Notes,
            Some("DirectMessage") => ChannelKind::Dm,
            Some("Group") => ChannelKind::Group,
            // Older servers have a separate voice type, newer ones a `voice` field on text channels.
            Some("VoiceChannel") => ChannelKind::Voice,
            _ if v["voice"].is_object() => ChannelKind::Voice,
            _ => ChannelKind::Text,
        };
        Channel {
            icon: self.file(&v["icon"]),
            server: os(&v["server"]),
            kind,
            name: s(&v["name"]),
            topic: s(&v["description"]),
            recipients: arr(&v["recipients"]).iter().map(s).collect(),
            owner: os(&v["owner"]),
            last_message: os(&v["last_message_id"]),
            nsfw: v["nsfw"].as_bool().unwrap_or(false),
            slowmode: v["slowmode"].as_u64().unwrap_or(0),
            id,
            ..Default::default()
        }
    }

    fn voice(&self, channel: &str, v: &Value) -> VoiceState {
        let b = |k: &str, d: bool| v[k].as_bool().unwrap_or(d);
        VoiceState { user: s(&v["id"]), channel: channel.into(), connection: None, mute: !b("is_publishing", false), deaf: !b("is_receiving", true), video: b("camera", false), stream: b("screensharing", false), ..Default::default() }
    }

    fn embed(&self, v: &Value) -> Option<Embed> {
        let media = |m: &Value| (os(&m["url"]), m["width"].as_u64().unwrap_or(0) as u32, m["height"].as_u64().unwrap_or(0) as u32);
        let (image, width, height) = match v["type"].as_str()? {
            "Image" => media(v),
            "Website" => media(&v["image"]),
            "Text" => (self.file(&v["media"]), v["media"]["metadata"]["width"].as_u64().unwrap_or(0) as u32, v["media"]["metadata"]["height"].as_u64().unwrap_or(0) as u32),
            _ => return None,
        };
        let image = image.and_then(|u| self.outside(&u));
        Some(Embed { site: s(&v["site_name"]), title: s(&v["title"]), url: os(&v["url"]), text: s(&v["description"]), image, width, height, colour: os(&v["colour"]) })
    }

    pub fn message(&self, v: &Value) -> Message {
        let sys = &v["system"];
        let u = |k: &str| format!("<@{}>", s(&sys[k]));
        let system = sys["type"].as_str().map(|t| match t {
            "text" => s(&sys["content"]),
            "user_added" => format!("{} added {}", u("by"), u("id")),
            "user_remove" => format!("{} removed {}", u("by"), u("id")),
            "user_joined" => format!("{} joined", u("id")),
            "user_left" => format!("{} left", u("id")),
            "user_kicked" => format!("{} was kicked", u("id")),
            "user_banned" => format!("{} was banned", u("id")),
            "channel_renamed" => format!("{} renamed this to {}", u("by"), s(&sys["name"])),
            "channel_description_changed" => format!("{} changed the description", u("by")),
            "channel_icon_changed" => format!("{} changed the icon", u("by")),
            "channel_ownership_changed" => format!("{} made {} the owner", u("from"), u("to")),
            "message_pinned" => format!("{} pinned a message", u("by")),
            "message_unpinned" => format!("{} unpinned a message", u("by")),
            "call_started" => if sys["finished_at"].is_string() { format!("{} started a call that has ended", u("by")) } else { format!("{} started a call", u("by")) },
            other => other.replace('_', " "),
        });
        let mask = &v["masquerade"];
        let hook = &v["webhook"];
        let id = s(&v["_id"]);
        Message {
            time: ulid_ms(&id),
            channel: s(&v["channel"]),
            author: s(&v["author"]),
            author_name: os(&mask["name"]).or_else(|| os(&hook["name"])),
            author_avatar: os(&mask["avatar"]).and_then(|a| self.outside(&a)).or_else(|| os(&hook["avatar"]).map(|a| format!("{}/avatars/{a}", self.files))),
            content: s(&v["content"]),
            edited: v["edited"].is_string(),
            pinned: v["pinned"].as_bool().unwrap_or(false),
            system,
            attachments: arr(&v["attachments"]).iter().map(|a| {
                let m = &a["metadata"];
                let kind = match m["type"].as_str() { Some("Image") => MediaKind::Image, Some("Video") => MediaKind::Video, Some("Audio") => MediaKind::Audio, _ => MediaKind::File };
                let base = self.file(a).unwrap_or_default();
                Attachment { name: crate::safety::plain(&s(&a["filename"])), url: format!("{base}/{}", seg(&s(&a["filename"]))), preview: (kind == MediaKind::Image).then(|| base.clone()), kind, size: a["size"].as_u64().unwrap_or(0), width: m["width"].as_u64().unwrap_or(0) as u32, height: m["height"].as_u64().unwrap_or(0) as u32 }
            }).collect(),
            embeds: arr(&v["embeds"]).iter().filter_map(|e| self.embed(e)).collect(),
            reactions: v["reactions"].as_object().map(|o| o.iter().map(|(k, users)| Reaction { count: arr(users).len() as u32, ..self.reaction(k) }).collect()).unwrap_or_default(),
            replies: arr(&v["replies"]).iter().map(|r| Reply { id: s(r), ..Default::default() }).collect(),
            mentions: arr(&v["mentions"]).iter().map(s).collect(),
            mention_all: v["flags"].as_u64().unwrap_or(0) & 6 != 0,
            nonce: os(&v["nonce"]),
            id,
            ..Default::default()
        }
    }

    /// Like [`Parse::message`], and marks which reactions are ours.
    fn message_for(&self, v: &Value, me: &str) -> Message {
        let mut m = self.message(v);
        for r in &mut m.reactions {
            r.me = arr(&v["reactions"][&r.key]).iter().any(|u| u == me);
        }
        m
    }

    fn reaction(&self, key: &str) -> Reaction {
        let custom = key.len() == 26 && key.bytes().all(|b| b.is_ascii_alphanumeric());
        Reaction { key: key.into(), text: if custom { String::new() } else { key.into() }, image: custom.then(|| format!("{}/emojis/{key}", self.files)), ..Default::default() }
    }
}

/// Stoat sends partial updates with a list of cleared fields, so whole records are kept to patch.
struct Mirror {
    p: Parse,
    me: String,
    users: HashMap<Id, Value>,
    servers: HashMap<Id, Value>,
    channels: HashMap<Id, Value>,
    members: HashMap<(Id, Id), Value>,
    emojis: HashMap<Id, Vec<Emoji>>,
}

fn merge(old: &mut Value, data: &Value, clear: &Value) {
    if let (Some(o), Some(d)) = (old.as_object_mut(), data.as_object()) {
        for f in arr(clear) {
            match f.as_str().unwrap_or_default() {
                "StatusText" => { if let Some(st) = o.get_mut("status").and_then(Value::as_object_mut) { st.remove("text"); } }
                "StatusPresence" => { if let Some(st) = o.get_mut("status").and_then(Value::as_object_mut) { st.remove("presence"); } }
                "DisplayName" => { o.remove("display_name"); }
                "SystemMessages" => { o.remove("system_messages"); }
                f => { o.remove(&f.to_lowercase()); }
            }
        }
        for (k, v) in d {
            o.insert(k.clone(), v.clone());
        }
    }
}

impl Mirror {
    /// The server, its categories and where each channel sits in them.
    fn server(&self, id: &str) -> Vec<Event> {
        let Some(v) = self.servers.get(id) else { return vec![] };
        let mut out = vec![Event::Server(Box::new(Server {
            id: id.into(),
            name: s(&v["name"]),
            description: s(&v["description"]),
            icon: self.p.file(&v["icon"]),
            owner: s(&v["owner"]),
            roles: v["roles"].as_object().map(|o| o.iter().map(|(k, r)| (k.clone(), self.p.role(k, r))).collect()).unwrap_or_default(),
            emojis: self.emojis.get(id).cloned().unwrap_or_default(),
            members: self.members.iter().filter(|((sv, _), _)| sv == id).map(|((_, u), m)| (u.clone(), self.p.member(m))).collect(),
            member_count: v["approximate_member_count"].as_u64().unwrap_or(0) as usize,
        }))];
        for (i, c) in arr(&v["categories"]).iter().enumerate() {
            out.push(Event::Channel(Channel { id: cat_id(id, &s(&c["id"])), server: Some(id.into()), kind: ChannelKind::Category, name: s(&c["title"]), position: i as i64, ..Default::default() }));
        }
        out.extend(arr(&v["channels"]).iter().filter_map(|c| self.chan(c.as_str()?)));
        out
    }

    fn chan(&self, id: &str) -> Option<Event> {
        let v = self.channels.get(id)?;
        let mut c = self.p.channel(v);
        if let Some(sv) = c.server.as_ref().and_then(|x| self.servers.get(x)) {
            let sid = c.server.clone().unwrap_or_default();
            c.position = arr(&sv["channels"]).iter().position(|x| x == id).unwrap_or(999) as i64;
            for cat in arr(&sv["categories"]) {
                if let Some(i) = arr(&cat["channels"]).iter().position(|x| x == id) {
                    c.parent = Some(cat_id(&sid, &s(&cat["id"])));
                    c.position = i as i64;
                }
            }
        }
        Some(Event::Channel(c))
    }

    fn put(&mut self, v: &Value) {
        for u in arr(&v["users"]) { self.users.insert(s(&u["_id"]), u.clone()); }
        for x in arr(&v["servers"]) { self.servers.insert(s(&x["_id"]), x.clone()); }
        for c in arr(&v["channels"]) { self.channels.insert(s(&c["_id"]), c.clone()); }
        for m in arr(&v["members"]) { self.members.insert((s(&m["_id"]["server"]), s(&m["_id"]["user"])), m.clone()); }
        for e in arr(&v["emojis"]) {
            if let Some(id) = os(&e["parent"]["id"]) { self.emojis.entry(id).or_default().push(self.p.emoji(e)) }
        }
    }

    fn ready(&mut self, v: &Value) -> State {
        self.users.clear();
        self.servers.clear();
        self.channels.clear();
        self.members.clear();
        self.emojis.clear();
        self.put(v);
        self.me = self.users.values().find(|u| u["relationship"] == "User").map(|u| s(&u["_id"])).unwrap_or_default();
        let mut st = State { me: self.me.clone(), ..Default::default() };
        for u in self.users.values() {
            self.p.user_events(u).into_iter().for_each(|e| st.apply(e));
        }
        for x in arr(&v["servers"]) {
            self.server(&s(&x["_id"])).into_iter().for_each(|e| st.apply(e));
        }
        for id in self.channels.keys().filter(|c| !self.channels[*c]["server"].is_string()) {
            self.chan(id).into_iter().for_each(|e| st.apply(e));
        }
        for c in arr(&v["voice_states"]) {
            for p in arr(&c["participants"]) {
                st.apply(Event::Voice { state: self.p.voice(&s(&c["id"]), p), joined: true });
            }
        }
        for r in arr(&v["channel_unreads"]) {
            st.apply(Event::Read { channel: s(&r["_id"]["channel"]), last: s(&r["last_id"]), mentions: arr(&r["mentions"]).len() as u32 });
        }
        st
    }

    fn event(&mut self, v: &Value) -> Vec<Event> {
        let id = || s(&v["id"]);
        let user = || s(&v["user"]);
        match v["type"].as_str().unwrap_or_default() {
            "Bulk" => arr(&v["v"]).iter().flat_map(|e| self.event(e)).collect(),
            "Ready" => vec![Event::Reset(Box::new(self.ready(v)))],
            "Message" => {
                let author = v["user"].is_object().then(|| self.p.user(&v["user"])).flatten();
                let member = v["member"].is_object().then(|| (s(&v["member"]["_id"]["server"]), self.p.member(&v["member"])));
                vec![Event::Message { msg: Box::new(self.p.message_for(v, &self.me)), author, member }]
            }
            "MessageUpdate" => {
                let d = &v["data"];
                let unpin = arr(&v["clear"]).iter().any(|c| c == "Pinned");
                vec![Event::MessagePatch { channel: s(&v["channel"]), id: id(), content: d["content"].as_str().map(String::from), edited: d["edited"].is_string(), pinned: if unpin { Some(false) } else { d["pinned"].as_bool() }, embeds: d["embeds"].is_array().then(|| arr(&d["embeds"]).iter().filter_map(|e| self.p.embed(e)).collect()), append: false }]
            }
            "MessageAppend" => vec![Event::MessagePatch { channel: s(&v["channel"]), id: id(), content: None, edited: false, pinned: None, embeds: Some(arr(&v["append"]["embeds"]).iter().filter_map(|e| self.p.embed(e)).collect()), append: true }],
            "MessageDelete" => vec![Event::MessageGone { channel: s(&v["channel"]), ids: vec![id()] }],
            "BulkMessageDelete" => vec![Event::MessageGone { channel: s(&v["channel"]), ids: arr(&v["ids"]).iter().map(s).collect() }],
            t @ ("MessageReact" | "MessageUnreact") => vec![Event::React { channel: s(&v["channel_id"]), id: id(), user: s(&v["user_id"]), reaction: self.p.reaction(&s(&v["emoji_id"])), add: t == "MessageReact" }],
            "MessageRemoveReaction" => vec![Event::ReactClear { channel: s(&v["channel_id"]), id: id(), key: Some(s(&v["emoji_id"])) }],
            "ServerCreate" => {
                self.servers.insert(id(), v["server"].clone());
                self.put(&json!({"channels": v["channels"], "emojis": v["emojis"]}));
                let mut out = self.server(&id());
                for c in arr(&v["voice_states"]) {
                    out.extend(arr(&c["participants"]).iter().map(|p| Event::Voice { state: self.p.voice(&s(&c["id"]), p), joined: true }));
                }
                out
            }
            "ServerUpdate" => {
                let Some(x) = self.servers.get_mut(&id()) else { return vec![] };
                let cats = |x: &Value| arr(&x["categories"]).iter().map(|c| s(&c["id"])).collect::<Vec<_>>();
                let old = cats(x);
                merge(x, &v["data"], &v["clear"]);
                let new = cats(x);
                let mut out: Vec<Event> = old.iter().filter(|c| !new.contains(c)).map(|c| Event::ChannelGone(cat_id(&id(), c))).collect();
                out.extend(self.server(&id()));
                out
            }
            "ServerDelete" => {
                self.servers.remove(&id());
                vec![Event::ServerGone(id())]
            }
            "ServerMemberUpdate" => {
                let (sv, us) = (s(&v["id"]["server"]), s(&v["id"]["user"]));
                let m = self.members.entry((sv.clone(), us)).or_insert_with(|| json!({"_id": v["id"]}));
                merge(m, &v["data"], &v["clear"]);
                vec![Event::Members { server: sv, members: vec![self.p.member(m)], users: vec![] }]
            }
            "ServerMemberJoin" => {
                self.members.insert((id(), s(&v["member"]["_id"]["user"])), v["member"].clone());
                vec![Event::Members { server: id(), members: vec![self.p.member(&v["member"])], users: vec![] }]
            }
            "ServerMemberLeave" => {
                self.members.remove(&(id(), user()));
                vec![Event::MemberGone { server: id(), user: user() }]
            }
            "ServerRoleUpdate" => {
                let rid = s(&v["role_id"]);
                let Some(x) = self.servers.get_mut(&id()) else { return vec![] };
                if !x["roles"].is_object() { x["roles"] = json!({}) }
                if !x["roles"][&rid].is_object() { x["roles"][&rid] = json!({}) }
                merge(&mut x["roles"][&rid], &v["data"], &v["clear"]);
                vec![Event::Role { server: id(), role: self.p.role(&rid, &x["roles"][&rid]) }]
            }
            "ServerRoleDelete" => {
                let rid = s(&v["role_id"]);
                if let Some(o) = self.servers.get_mut(&id()).and_then(|x| x["roles"].as_object_mut()) { o.remove(&rid); }
                vec![Event::RoleGone { server: id(), role: rid }]
            }
            "ServerRoleRanksUpdate" => {
                if let Some(x) = self.servers.get_mut(&id()) {
                    for (i, r) in arr(&v["ranks"]).iter().filter_map(Value::as_str).enumerate() {
                        if x["roles"][r].is_object() { x["roles"][r]["rank"] = json!(i) }
                    }
                }
                self.server(&id()).into_iter().take(1).collect()
            }
            "UserUpdate" => {
                let u = self.users.entry(id()).or_insert_with(|| json!({"_id": v["id"]}));
                merge(u, &v["data"], &v["clear"]);
                self.p.user_events(u)
            }
            "UserRelationship" => {
                self.users.insert(s(&v["user"]["_id"]), v["user"].clone());
                self.p.user_events(&v["user"])
            }
            "EmojiCreate" => {
                let Some(sv) = os(&v["parent"]["id"]) else { return vec![] };
                self.put(&json!({"emojis": [v]}));
                vec![Event::Emojis { emojis: self.emojis[&sv].clone(), server: sv }]
            }
            t @ ("EmojiUpdate" | "EmojiDelete") => {
                let Some((sv, list)) = self.emojis.iter_mut().find(|(_, l)| l.iter().any(|e| v["id"] == e.id)) else { return vec![] };
                if t == "EmojiDelete" {
                    list.retain(|e| v["id"] != e.id);
                } else if let (Some(e), Some(n)) = (list.iter_mut().find(|e| v["id"] == e.id), os(&v["data"]["name"])) {
                    e.name = n;
                }
                vec![Event::Emojis { server: sv.clone(), emojis: list.clone() }]
            }
            "ChannelCreate" => {
                let c = s(&v["_id"]);
                self.channels.insert(c.clone(), v.clone());
                if let Some(l) = os(&v["server"]).and_then(|x| self.servers.get_mut(&x)).and_then(|x| x["channels"].as_array_mut()) {
                    if !l.iter().any(|x| *x == c) { l.push(json!(c)) }
                }
                self.chan(&c).into_iter().collect()
            }
            "ChannelUpdate" => {
                if let Some(c) = self.channels.get_mut(&id()) { merge(c, &v["data"], &v["clear"]) }
                self.chan(&id()).into_iter().collect()
            }
            "ChannelDelete" => {
                self.channels.remove(&id());
                vec![Event::ChannelGone(id())]
            }
            t @ ("ChannelGroupJoin" | "ChannelGroupLeave") => {
                if t == "ChannelGroupLeave" && user() == self.me {
                    self.channels.remove(&id());
                    return vec![Event::ChannelGone(id())];
                }
                if let Some(l) = self.channels.get_mut(&id()).and_then(|c| c["recipients"].as_array_mut()) {
                    l.retain(|x| *x != v["user"]);
                    if t == "ChannelGroupJoin" { l.push(v["user"].clone()) }
                }
                self.chan(&id()).into_iter().collect()
            }
            t @ ("ChannelStartTyping" | "ChannelStopTyping") => vec![Event::Typing { channel: id(), user: user(), on: t == "ChannelStartTyping" }],
            "ChannelAck" => vec![Event::Read { channel: id(), last: s(&v["message_id"]), mentions: 0 }],
            "VoiceChannelJoin" => vec![Event::Voice { state: self.p.voice(&id(), &v["state"]), joined: true }, Event::Ring { channel: id(), from: String::new(), ringing: false }],
            "VoiceChannelLeave" => {
                let mut out = vec![Event::Voice { state: VoiceState { user: user(), ..Default::default() }, joined: false }];
                // Only given when Stoat threw someone out.
                if let Some(why) = os(&v["reason"]).filter(|_| user() == self.me) { out.push(Event::VoiceRefused(format!("Stoat ended your call: {}", why.replacen("User", "you", 1)))) }
                out
            }
            "VoiceChannelMove" => vec![Event::Voice { state: self.p.voice(&s(&v["to"]), &v["state"]), joined: true }],
            "UserVoiceStateUpdate" => {
                let d = &v["data"];
                vec![Event::VoicePatch { user: id(), channel: s(&v["channel_id"]), mute: d["is_publishing"].as_bool().map(|b| !b), deaf: d["is_receiving"].as_bool().map(|b| !b), video: d["camera"].as_bool(), stream: d["screensharing"].as_bool() }]
            }
            "VoiceCallUpdate" => {
                let ringing = v["ended"] != true && v["initiator_id"] != self.me;
                vec![Event::Ring { channel: s(&v["channel_id"]), from: s(&v["initiator_id"]), ringing }]
            }
            "UserMoveVoiceChannel" => vec![Event::VoiceGrant(VoiceGrant { channel: s(&v["to"]), url: s(&v["node"]), token: s(&v["token"]), connection: None, e2ee_key: None, direct: None })],
            _ => vec![],
        }
    }
}

/// Category IDs are only unique within a server.
fn cat_id(server: &str, cat: &str) -> String {
    format!("cat:{server}:{cat}")
}

#[derive(Clone)]
pub struct Stoat {
    pub rest: Rest,
    pub inst: Instance,
    pub parse: Parse,
    ws: UnboundedSender<Value>,
}

impl Stoat {
    pub fn start(http: reqwest::Client, inst: Instance, token: String, events: UnboundedSender<Event>) -> Result<Self> {
        let rest = Rest::new(http, &inst.api, &[("X-Session-Token", &token)])?;
        let parse = Parse { files: inst.files.clone(), proxy: inst.proxy.clone(), api: inst.api.clone() };
        let (ws, rx) = unbounded_channel();
        tokio::spawn(socket(inst.ws.clone(), token, parse.clone(), rx, events));
        Ok(Stoat { rest, inst, parse, ws })
    }

    pub fn typing(&self, channel: &str, on: bool) {
        let _ = self.ws.send(json!({"type": if on { "BeginTyping" } else { "EndTyping" }, "channel": channel}));
    }

    pub fn focus(&self, server: &str) {
        let _ = self.ws.send(json!({"type": "Subscribe", "server_id": server}));
    }

    fn page(&self, v: &Value, me: &str) -> (Vec<Message>, Vec<User>, Vec<Member>) {
        let list = v.as_array().map(Vec::as_slice).unwrap_or_else(|| arr(&v["messages"]));
        (list.iter().map(|m| self.parse.message_for(m, me)).collect(), arr(&v["users"]).iter().filter_map(|u| self.parse.user(u)).collect(), arr(&v["members"]).iter().map(|m| self.parse.member(m)).collect())
    }

    pub async fn history(&self, channel: &str, before: Option<&str>, limit: usize, me: &str) -> Result<(Vec<Message>, Vec<User>, Vec<Member>)> {
        let mut p = format!("/channels/{}/messages?limit={limit}&include_users=true", seg(channel));
        if let Some(b) = before { p += &format!("&before={}", seg(b)) }
        Ok(self.page(&self.rest.get(&p).await?, me))
    }

    pub async fn search(&self, channel: &str, text: Option<&str>, me: &str) -> Result<(Vec<Message>, Vec<User>, Vec<Member>)> {
        let mut body = json!({"limit": 50, "include_users": true, "sort": "Latest"});
        match text { Some(t) => body["query"] = json!(t), None => body["pinned"] = json!(true) }
        Ok(self.page(&self.rest.call(Method::POST, &format!("/channels/{}/search", seg(channel)), Some(body)).await?, me))
    }

    pub async fn upload(&self, tag: &str, f: FilePart) -> Result<String> {
        let form = reqwest::multipart::Form::new().part("file", part(f)?);
        let files = Rest { base: self.inst.files.clone(), ..self.rest.clone() };
        let v = files.send(files.req(Method::POST, &format!("/{tag}")).multipart(form)).await?;
        os(&v["id"]).ok_or_else(|| ApiError::local("The file server didn't return an ID"))
    }

    pub async fn send(&self, channel: &str, m: OutMessage) -> Result<Message> {
        let mut ids = vec![];
        for f in m.files { ids.push(self.upload("attachments", f).await?) }
        let mut body = json!({"content": m.content, "nonce": m.nonce, "replies": m.replies.iter().map(|r| json!({"id": r, "mention": m.ping_reply, "fail_if_not_exists": false})).collect::<Vec<_>>()});
        if !ids.is_empty() { body["attachments"] = json!(ids) }
        Ok(self.parse.message(&self.rest.call(Method::POST, &format!("/channels/{}/messages", seg(channel)), Some(body)).await?))
    }

    pub async fn open_dm(&self, users: &[Id]) -> Result<Channel> {
        let v = if users.len() == 1 { self.rest.get(&format!("/users/{}/dm", seg(&users[0]))).await? } else { self.rest.call(Method::POST, "/channels/create", Some(json!({"name": "New group", "users": users}))).await? };
        Ok(self.parse.channel(&v))
    }

    pub async fn members(&self, server: &str) -> Result<(Vec<Member>, Vec<User>)> {
        let v = self.rest.get(&format!("/servers/{}/members", seg(server))).await?;
        Ok((arr(&v["members"]).iter().map(|m| self.parse.member(m)).collect(), arr(&v["users"]).iter().filter_map(|u| self.parse.user(u)).collect()))
    }

    pub async fn profile(&self, user: &str) -> Result<Profile> {
        let v = self.rest.get(&format!("/users/{}/profile", seg(user))).await?;
        Ok(Profile { bio: s(&v["content"]), pronouns: String::new(), banner: self.parse.file(&v["background"]) })
    }

    pub async fn set_status(&self, presence: Presence, text: &str) -> Result<()> {
        let p = match presence { Presence::Online => "Online", Presence::Idle => "Idle", Presence::Focus => "Focus", Presence::Dnd => "Busy", Presence::Offline => "Invisible" };
        let body = if text.is_empty() { json!({"status": {"presence": p}, "remove": ["StatusText"]}) } else { json!({"status": {"presence": p, "text": text}}) };
        self.rest.call(Method::PATCH, "/users/@me", Some(body)).await.map(drop)
    }

    pub fn video_limit(&self, me: &str) -> u32 { self.inst.video.of(me, now_ms()) }

    pub async fn voice_join(&self, channel: &str, ring: &[Id]) -> Result<VoiceGrant> {
        let mut last = ApiError::local("This server has no voice servers");
        for node in &self.inst.nodes {
            let mut body = json!({"node": node, "force_disconnect": true});
            if !ring.is_empty() { body["recipients"] = json!(ring) }
            match self.rest.call(Method::POST, &format!("/channels/{}/join_call", seg(channel)), Some(body)).await {
                Ok(v) => return Ok(VoiceGrant { channel: channel.into(), url: s(&v["url"]), token: s(&v["token"]), connection: None, e2ee_key: None, direct: None }),
                Err(e) if e.code == "UnknownNode" || e.status >= 500 => last = e,
                Err(e) => return Err(e),
            }
        }
        Err(last)
    }
}

async fn socket(url: String, token: String, p: Parse, mut cmds: UnboundedReceiver<Value>, events: UnboundedSender<Event>) {
    let mut m = Mirror { p, me: String::new(), users: HashMap::new(), servers: HashMap::new(), channels: HashMap::new(), members: HashMap::new(), emojis: HashMap::new() };
    let mut wait = 1u64;
    loop {
        let mut got_ready = false;
        let mut why = String::from("Reconnecting to Stoat…");
        match session(&url, &token, &mut m, &mut cmds, &events, &mut got_ready).await {
            Ok(true) => return,
            Ok(false) => log::info!("stoat socket closed, reconnecting"),
            Err(e) => { log::warn!("stoat socket: {e}"); why = format!("Can't connect: {e}") }
        }
        if events.send(Event::Disconnected(why)).is_err() { return }
        wait = if got_ready { 1 } else { (wait * 2).min(60) };
        tokio::time::sleep(Duration::from_millis(wait * 1000 + now_ms() as u64 % 700)).await;
    }
}

/// `true` when the account is finished with, `false` to reconnect.
async fn session(url: &str, token: &str, m: &mut Mirror, cmds: &mut UnboundedReceiver<Value>, events: &UnboundedSender<Event>, got_ready: &mut bool) -> std::result::Result<bool, Box<dyn std::error::Error + Send + Sync>> {
    let sock = crate::rest::socket(url, &format!("version=1&format=json&{READY}"), &crate::rest::tag(token)).await?;
    let (mut tx, mut rx) = sock.split();
    // In a message, not the address, so the token stays out of server logs.
    tx.send(Ws::text(json!({"type": "Authenticate", "token": token}).to_string())).await?;
    let mut beat = tokio::time::interval(Duration::from_secs(15));
    let mut unanswered = 0;
    loop {
        tokio::select! {
            _ = beat.tick() => {
                if unanswered > 2 { return Ok(false) }
                unanswered += 1;
                tx.send(Ws::text(json!({"type": "Ping", "data": 0}).to_string())).await?;
            }
            c = cmds.recv(), if *got_ready => match c {
                Some(c) => tx.send(Ws::text(c.to_string())).await?,
                None => { let _ = tx.close().await; return Ok(true) }
            },
            msg = rx.next() => {
                let text = match msg {
                    Some(Ok(Ws::Text(t))) => t,
                    Some(Ok(Ws::Close(_))) | None => return Ok(false),
                    Some(Ok(_)) => continue,
                    Some(Err(e)) => return Err(e.into()),
                };
                unanswered = 0;
                let v: Value = serde_json::from_str(&text)?;
                match v["type"].as_str() {
                    Some("Error") => {
                        let kind = v["data"]["type"].as_str().or(v["error"].as_str()).unwrap_or_default();
                        if matches!(kind, "InvalidSession" | "OnboardingNotFinished") {
                            let _ = events.send(Event::LoggedOut);
                            return Ok(true);
                        }
                        return Ok(false);
                    }
                    Some("Logout") => { let _ = events.send(Event::LoggedOut); return Ok(true) }
                    t => {
                        *got_ready |= t == Some("Ready");
                        for e in m.event(&v) {
                            if events.send(e).is_err() { return Ok(true) }
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_limits() {
        let old = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let made = ulid_ms(old);
        let v = VideoLimit::read(&json!({"global": {"new_user_hours": 72}, "new_user": {"video_resolution": [1080, 720]}, "default": {"video_resolution": [1920, 1080]}}));
        assert_eq!((v.of(old, made + 3_600_000), v.of(old, made + 80 * 3_600_000)), (777_600, 2_073_600));
        let none = VideoLimit::read(&Value::Null);
        assert_eq!((none.of(old, made), none.of(old, i64::MAX / 2)), (777_600, 921_600));
        assert_eq!(VideoLimit::read(&json!({"default": {"video_resolution": [0, 0]}})).usual, 0);
    }

    fn mirror() -> Mirror {
        Mirror { p: Parse { files: "https://f".into(), proxy: "https://j".into(), api: "https://a".into() }, me: String::new(), users: HashMap::new(), servers: HashMap::new(), channels: HashMap::new(), members: HashMap::new(), emojis: HashMap::new() }
    }

    #[test]
    fn categories_place_channels_and_partial_updates_merge() {
        let mut m = mirror();
        let mut st = m.ready(&json!({
            "users": [{"_id": "U1", "username": "dave", "relationship": "User", "online": true, "status": {"text": "hi", "presence": "Busy"}}],
            "servers": [{"_id": "S", "owner": "U1", "name": "Lobby", "channels": ["A", "B"], "categories": [{"id": "c1", "title": "Voice", "channels": ["B"]}], "roles": {"R": {"name": "Mod", "rank": 1, "colour": "#ff0000"}}}],
            "channels": [{"channel_type": "TextChannel", "_id": "A", "server": "S", "name": "general"}, {"channel_type": "TextChannel", "_id": "B", "server": "S", "name": "vc", "voice": {}}],
            "members": [{"_id": {"server": "S", "user": "U1"}, "roles": ["R"]}]
        }));
        assert_eq!(st.me, "U1");
        let tree = st.channel_tree("S");
        assert_eq!(tree[0].1[0].name, "general");
        assert_eq!(tree[1].0.unwrap().name, "Voice");
        assert_eq!(tree[1].1[0].kind, ChannelKind::Voice);
        assert_eq!(st.name_colour(Some("S"), "U1").as_deref(), Some("#ff0000"));
        assert_eq!(st.users["U1"].presence, Presence::Dnd);
        for e in m.event(&json!({"type": "UserUpdate", "id": "U1", "data": {"online": false}, "clear": ["StatusText"]})) { st.apply(e) }
        assert_eq!((st.users["U1"].presence, st.users["U1"].status_text.as_str()), (Presence::Offline, ""));
        assert_eq!(st.users["U1"].username, "dave");
        for e in m.event(&json!({"type": "ServerUpdate", "id": "S", "data": {"categories": []}, "clear": []})) { st.apply(e) }
        assert_eq!(st.channel_tree("S").len(), 1);
    }

    #[test]
    fn ulid_time() {
        assert_eq!(ulid_ms("01ARZ3NDEKTSV4RRFFQ69G5FAV"), 1469922850259);
        assert_eq!(ulid_ms("short"), 0);
    }

    #[test]
    fn own_reactions_are_marked() {
        let m = mirror().p.message_for(&json!({"_id": "01ARZ3NDEKTSV4RRFFQ69G5FAV", "channel": "A", "author": "U2", "reactions": {"👍": ["U1", "U2"]}}), "U1");
        assert!(m.reactions[0].me && m.reactions[0].count == 2);
    }
}
