//! What Stoat says, in the app's terms.

use rl_plugin_kit::{full::*, json, plain, web::seg, Value};
use std::collections::HashMap;

/// How big a video each account may send, in pixels. Stoat removes people from the call for sending more.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoLimit {
    new: u32,
    usual: u32,
    /// How long an account counts as new.
    new_ms: i64,
}

impl VideoLimit {
    pub fn read(limits: &Value) -> Self {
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

pub fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}
pub fn os(v: &Value) -> Option<String> {
    v.as_str().filter(|x| !x.is_empty()).map(String::from)
}
pub fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}

/// IDs are ULIDs: the first ten characters are the creation time.
pub fn ulid_ms(id: &str) -> i64 {
    const A: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    if id.len() != 26 { return 0 }
    id.bytes().take(10).try_fold(0i64, |t, b| A.iter().position(|a| *a == b.to_ascii_uppercase()).map(|p| t * 32 + p as i64)).unwrap_or(0)
}

#[derive(Clone, Default)]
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

    pub fn file(&self, v: &Value) -> Option<String> {
        Some(format!("{}/{}/{}", self.files, os(&v["tag"])?, os(&v["_id"])?))
    }

    pub fn user(&self, v: &Value) -> Option<User> {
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

    pub fn member(&self, v: &Value) -> Member {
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

    pub fn channel(&self, v: &Value) -> Channel {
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
                Attachment { name: plain(s(&a["filename"]).trim_start_matches("SPOILER_")), spoiler: s(&a["filename"]).starts_with("SPOILER_"), url: format!("{base}/{}", seg(&s(&a["filename"]))), preview: (kind == MediaKind::Image).then(|| base.clone()), kind, size: a["size"].as_u64().unwrap_or(0), width: m["width"].as_u64().unwrap_or(0) as u32, height: m["height"].as_u64().unwrap_or(0) as u32 }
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
    pub fn message_for(&self, v: &Value, me: &str) -> Message {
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
#[derive(Default)]
pub struct Mirror {
    pub p: Parse,
    pub me: String,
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

    pub fn ready(&mut self, v: &Value) -> World {
        self.users.clear();
        self.servers.clear();
        self.channels.clear();
        self.members.clear();
        self.emojis.clear();
        self.put(v);
        self.me = self.users.values().find(|u| u["relationship"] == "User").map(|u| s(&u["_id"])).unwrap_or_default();
        let mut out = vec![];
        for u in self.users.values() {
            self.p.user_events(u).into_iter().for_each(|e| out.push(e));
        }
        for x in arr(&v["servers"]) {
            self.server(&s(&x["_id"])).into_iter().for_each(|e| out.push(e));
        }
        for id in self.channels.keys().filter(|c| !self.channels[*c]["server"].is_string()) {
            self.chan(id).into_iter().for_each(|e| out.push(e));
        }
        for c in arr(&v["voice_states"]) {
            for p in arr(&c["participants"]) {
                out.push(Event::Voice { state: self.p.voice(&s(&c["id"]), p), joined: true });
            }
        }
        for r in arr(&v["channel_unreads"]) {
            out.push(Event::Read { channel: s(&r["_id"]["channel"]), last: s(&r["last_id"]), mentions: arr(&r["mentions"]).len() as u32 });
        }
        World { me: self.me.clone(), emoji_url: format!("{}/emojis/{{id}}", self.p.files), events: out, order: vec![] }
    }

    pub fn event(&mut self, v: &Value) -> Vec<Event> {
        let id = || s(&v["id"]);
        let user = || s(&v["user"]);
        match v["type"].as_str().unwrap_or_default() {
            "Bulk" => arr(&v["v"]).iter().flat_map(|e| self.event(e)).collect(),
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
            "UserMoveVoiceChannel" => vec![Event::VoiceGrant(VoiceGrant { channel: s(&v["to"]), url: s(&v["node"]), token: s(&v["token"]), packets: None, connection: None, e2ee_key: None, direct: None, max_pixels: 0 })],
            _ => vec![],
        }
    }
}

/// Category IDs are only unique within a server.
fn cat_id(server: &str, cat: &str) -> String {
    format!("cat:{server}:{cat}")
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
        })).state();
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
