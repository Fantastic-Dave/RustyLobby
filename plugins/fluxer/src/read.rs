//! What Fluxer says, in the app's terms.

use rl_plugin_kit::{full::*, json, plain, Value};
use std::collections::HashMap;

pub fn s(v: &Value) -> String {
    v.as_str().unwrap_or_default().to_string()
}
pub fn os(v: &Value) -> Option<String> {
    v.as_str().filter(|x| !x.is_empty()).map(String::from)
}
pub fn arr(v: &Value) -> &[Value] {
    v.as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn time(v: &Value) -> i64 {
    v.as_str().and_then(rl_plugin_kit::parse_date).unwrap_or(0)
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
    pub fn img(&self, kind: &str, owner: &str, hash: &Value, size: u32) -> Option<String> {
        Some(format!("{}/{kind}/{owner}/{}.webp?size={size}", self.media, os(hash)?))
    }

    pub fn user(&self, v: &Value) -> Option<User> {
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
            depth: 0,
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
            Attachment { name: plain(s(&a["filename"]).trim_start_matches("SPOILER_")), spoiler: s(&a["filename"]).starts_with("SPOILER_") || a["flags"].as_u64().unwrap_or(0) & 8 != 0, preview: if kind == MediaKind::Image { os(&a["proxy_url"]).or_else(|| os(&a["url"])) } else { None }, url: s(&a["url"]), kind, size: a["size"].as_u64().unwrap_or(0), width: a["width"].as_u64().unwrap_or(0) as u32, height: a["height"].as_u64().unwrap_or(0) as u32 }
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
            spans: vec![],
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

    pub fn ready(&self, v: &Value) -> World {
        let mut events = vec![];
        let mut put = |e| events.push(e);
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
        World { me: s(&v["user"]["id"]), emoji_url: format!("{}/emojis/{{id}}.webp?size=96", self.media), order: arr(&v["user_settings"]["guild_positions"]).iter().map(s).collect(), events }
    }

    pub fn dispatch(&self, t: &str, v: &Value) -> Vec<Event> {
        let chan = || s(&v["channel_id"]);
        let guild = || s(&v["guild_id"]);
        let mid = || s(&v["message_id"]);
        match t {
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
            "VOICE_SERVER_UPDATE" if v["p2p"] == true => vec![Event::VoiceGrant(VoiceGrant { packets: None, channel: chan(), url: String::new(), token: String::new(), connection: os(&v["connection_id"]), e2ee_key: None, max_pixels: 0,
                direct: Some(arr(&v["ice_servers"]).iter().flat_map(|i| arr(&i["urls"])).map(s).filter(|u| u.starts_with("stun:")).collect()) })],
            "VOICE_SERVER_UPDATE" => match (os(&v["token"]), os(&v["endpoint"])) {
                (Some(token), Some(url)) => vec![Event::VoiceGrant(VoiceGrant { packets: None, channel: chan(), url, token, connection: os(&v["connection_id"]), e2ee_key: os(&v["e2ee_key"]), direct: None, max_pixels: 0 })],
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

