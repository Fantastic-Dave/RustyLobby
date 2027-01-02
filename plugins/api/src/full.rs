//! The full picture of a chat network: what the app itself works with. A plugin whose network says
//! `"full": true` sends these in [`crate::Ev::Full`] and gets everything the app can do. Simpler ones
//! can stay with the smaller types next door.

use crate::{Answer, Can, Seat, Span};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

pub type Id = String;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Presence {
    Online,
    Idle,
    Focus,
    Dnd,
    #[default]
    Offline,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Relation {
    #[default]
    None,
    Friend,
    Incoming,
    Outgoing,
    Blocked,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: Id,
    pub username: String,
    pub discriminator: String,
    pub display: Option<String>,
    pub avatar: Option<String>,
    pub bot: bool,
    pub presence: Presence,
    pub status_text: String,
    pub relation: Relation,
}

impl User {
    pub fn name(&self) -> &str {
        self.display.as_deref().filter(|s| !s.is_empty()).unwrap_or(&self.username)
    }
    pub fn tag(&self) -> String {
        match self.discriminator.as_str() {
            "" | "0" | "0000" => self.username.clone(),
            d => format!("{}#{d}", self.username),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Role {
    pub id: Id,
    pub name: String,
    /// CSS colour (`#rrggbb`), if the role has one.
    pub colour: Option<String>,
    /// Higher wins, on both networks (Stoat ranks are negated on import).
    pub order: i64,
    pub hoist: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Member {
    pub user: Id,
    pub nick: Option<String>,
    pub avatar: Option<String>,
    pub roles: Vec<Id>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Emoji {
    pub id: Id,
    pub name: String,
    pub url: String,
    pub animated: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChannelKind {
    #[default]
    Text,
    Voice,
    Stage,
    Announcement,
    Forum,
    Thread,
    Category,
    Link,
    Dm,
    Group,
    Notes,
}

impl ChannelKind {
    pub fn is_private(self) -> bool {
        matches!(self, Self::Dm | Self::Group | Self::Notes)
    }
    pub fn has_voice(self) -> bool {
        matches!(self, Self::Voice | Self::Stage | Self::Dm | Self::Group)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    pub id: Id,
    pub server: Option<Id>,
    pub kind: ChannelKind,
    pub name: String,
    pub topic: String,
    pub icon: Option<String>,
    pub parent: Option<Id>,
    pub position: i64,
    pub recipients: Vec<Id>,
    pub owner: Option<Id>,
    pub last_message: Option<Id>,
    pub nsfw: bool,
    pub slowmode: u64,
    pub url: Option<String>,
    /// How far in it's drawn.
    pub depth: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Server {
    pub id: Id,
    pub name: String,
    pub description: String,
    pub icon: Option<String>,
    pub owner: Id,
    pub roles: HashMap<Id, Role>,
    pub emojis: Vec<Emoji>,
    pub members: HashMap<Id, Member>,
    pub member_count: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MediaKind {
    Image,
    Video,
    Audio,
    #[default]
    File,
}

#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Attachment {
    pub name: String,
    pub url: String,
    pub preview: Option<String>,
    pub kind: MediaKind,
    pub size: u64,
    pub width: u32,
    pub height: u32,
    /// Covered until it's tapped.
    pub spoiler: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Embed {
    pub site: String,
    pub title: String,
    pub url: Option<String>,
    pub text: String,
    pub image: Option<String>,
    pub width: u32,
    pub height: u32,
    pub colour: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Reaction {
    /// What the API expects when reacting: a unicode emoji, `name:id` (Fluxer) or an ID (Stoat).
    pub key: String,
    pub text: String,
    pub image: Option<String>,
    pub count: u32,
    pub me: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct PollAnswer {
    pub id: i64,
    pub text: String,
    pub votes: u32,
    pub me: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Poll {
    pub question: String,
    pub answers: Vec<PollAnswer>,
    pub multi: bool,
    pub closed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Reply {
    pub id: Id,
    pub author: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    pub id: Id,
    pub channel: Id,
    pub author: Id,
    /// Set for webhooks and masquerades, which have no user behind the shown name.
    pub author_name: Option<String>,
    pub author_avatar: Option<String>,
    pub content: String,
    /// The same text with its looks, when they came apart from it.
    pub spans: Vec<Span>,
    /// Unix milliseconds.
    pub time: i64,
    pub edited: bool,
    pub pinned: bool,
    pub system: Option<String>,
    pub attachments: Vec<Attachment>,
    pub embeds: Vec<Embed>,
    pub reactions: Vec<Reaction>,
    pub replies: Vec<Reply>,
    pub mentions: Vec<Id>,
    pub mention_all: bool,
    pub poll: Option<Poll>,
    pub thread: Option<Id>,
    pub nonce: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceState {
    pub user: Id,
    pub channel: Id,
    pub connection: Option<String>,
    pub mute: bool,
    pub deaf: bool,
    pub video: bool,
    pub stream: bool,
    pub p2p: bool,
    pub stage: StageRole,
}

/// Where someone is in a stage channel. Everyone else counts as a speaker.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageRole {
    #[default]
    Speaker,
    Audience,
    HandUp,
    Invited,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReadState {
    pub last: Option<Id>,
    pub mentions: u32,
}

/// Everything a LiveKit connection needs, whichever network granted it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct VoiceGrant {
    pub channel: Id,
    pub url: String,
    pub token: String,
    pub connection: Option<String>,
    pub e2ee_key: Option<String>,
    /// Set when people connect straight to each other: the servers that tell them their own address.
    pub direct: Option<Vec<String>>,
    /// The most pixels this account's video may have. 0 is no limit.
    pub max_pixels: u32,
    /// Set when the plugin carries the sound itself: the most it may take, in bits a second.
    #[serde(skip)]
    pub packets: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Event {
    Connected,
    Disconnected(String),
    /// The session token was refused. Retrying would only get the address banned.
    LoggedOut,
    /// Built by the app from [`World`].
    #[serde(skip)]
    Reset(Box<State>),
    User(User),
    Presence { user: Id, presence: Presence, status: Option<String> },
    Relation { user: Id, relation: Relation },
    Server(Box<Server>),
    ServerPatch { id: Id, name: Option<String>, icon: Option<Option<String>>, description: Option<String>, owner: Option<Id> },
    ServerGone(Id),
    Role { server: Id, role: Role },
    RoleGone { server: Id, role: Id },
    Emojis { server: Id, emojis: Vec<Emoji> },
    Members { server: Id, members: Vec<Member>, users: Vec<User> },
    MemberGone { server: Id, user: Id },
    Channel(Channel),
    ChannelGone(Id),
    Message { msg: Box<Message>, author: Option<User>, member: Option<(Id, Member)> },
    MessageEdit(Box<Message>),
    MessagePatch { channel: Id, id: Id, content: Option<String>, edited: bool, pinned: Option<bool>, embeds: Option<Vec<Embed>>, append: bool },
    MessageGone { channel: Id, ids: Vec<Id> },
    React { channel: Id, id: Id, user: Id, reaction: Reaction, add: bool },
    ReactClear { channel: Id, id: Id, key: Option<String> },
    PollVote { channel: Id, id: Id, user: Id, answer: i64, add: bool },
    Typing { channel: Id, user: Id, on: bool },
    Read { channel: Id, last: Id, mentions: u32 },
    Voice { state: VoiceState, joined: bool },
    /// `None` fields stay as they are.
    VoicePatch { user: Id, channel: Id, mute: Option<bool>, deaf: Option<bool>, video: Option<bool>, stream: Option<bool> },
    VoiceGrant(VoiceGrant),
    VoiceRefused(String),
    /// From [`crate::Ev::Trust`].
    #[serde(skip)]
    Trust { fingerprint: String, changed: bool },
    /// Joining would show our network address to the others in the call.
    VoiceDirectOnly,
    /// From another connection in a direct call.
    VoiceSignal { from: String, user: Id, data: serde_json::Value },
    Ring { channel: Id, from: Id, ringing: bool },
    /// Who is in a channel, on networks where that differs between a server's channels.
    Seats { channel: Id, seats: Vec<Seat>, all: bool },
    SeatGone { channel: Id, user: Id },
    Rewrite { channel: Id, id: Id, text: String, spans: Vec<Span> },
    /// What this account's network can do right now.
    Can(Vec<Can>),
    /// Something a plugin wants the person to see.
    Show(Answer),
    Notify { title: String, text: String },
    /// The account's sign-in changed and has to be saved.
    Account(String),
}

/// Everything an account has when it signs in.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct World {
    pub me: Id,
    pub events: Vec<Event>,
    /// Where a custom emoji's picture is, with `{id}` in it.
    pub emoji_url: String,
    /// The person's own order of their servers. Others follow in the order they came.
    pub order: Vec<Id>,
}

impl World {
    pub fn state(self) -> State {
        let mut st = State { me: self.me, emoji_url: self.emoji_url, ..Default::default() };
        for e in self.events { st.apply(e) }
        st.server_order.sort_by_key(|id| self.order.iter().position(|o| o == id).unwrap_or(usize::MAX));
        st
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum StageChange {
    RaiseHand,
    LowerHand,
    Accept,
    /// Move to the audience. Also turns an invite down.
    Listen,
    /// For someone else, this invites them.
    Speak,
}

/// A file to upload. The app keeps what's in it, and puts it into the request that names `id`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct File { pub id: u32, pub name: String, pub mime: String, pub size: u64, pub spoiler: bool }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile { pub bio: String, pub pronouns: String, pub banner: Option<String> }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Login {
    Done { token: String },
    /// A second factor is on. Ask for the code and send it with [`Call::LoginCode`].
    NeedsCode { ticket: String },
    /// Emailed a link because this address is new. Poll until it's opened.
    CheckEmail { ticket: String },
}

/// What the app asks of a full network, besides the simpler [`crate::Req`]s.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "c", rename_all = "snake_case")]
pub enum Call {
    /// These four answer with [`Outcome::Page`].
    History { channel: Id, before: Option<Id>, limit: usize },
    /// `id` and what was written before and after it.
    Around { channel: Id, id: Id, limit: usize },
    Search { channel: Id, text: String },
    Pins { channel: Id },
    Send { channel: Id, content: String, nonce: String, replies: Vec<Id>, ping_reply: bool, files: Vec<File> },
    Pin { channel: Id, id: Id, on: bool },
    /// No answers takes the vote back.
    Vote { channel: Id, id: Id, answers: Vec<i64> },
    CreatePoll { channel: Id, question: String, answers: Vec<String>, hours: u32, multi: bool },
    Thread { channel: Id, id: Id, name: String },
    Save { channel: Id, id: Id },
    /// Makes everything after `id` unread again.
    Unread { channel: Id, id: Id },
    Report { channel: Id, id: Id, why: String },
    OpenDm { users: Vec<Id> },
    AddFriend { tag: String },
    AcceptFriend { user: Id },
    DropFriend { user: Id },
    Invite { channel: Id },
    CreateServer { name: String },
    RenameServer { server: Id, name: String },
    CreateChannel { server: Id, name: String, voice: bool },
    EditChannel { channel: Id, name: String, topic: String },
    CreateRole { server: Id, name: String },
    SetRoles { server: Id, user: Id, roles: Vec<Id> },
    Timeout { server: Id, user: Id, minutes: i64 },
    /// The person looks at this server. Brings its people list.
    Focus { server: Id, channel: Id },
    Profile { user: Id, server: Option<Id> },
    Status { presence: Presence, text: String },
    /// `ring`: who to call in a private channel. The grant may come as an event instead.
    VoiceJoin { server: Option<Id>, channel: Id, ring: Vec<Id>, mute: bool, deaf: bool, direct: bool },
    VoiceUpdate { mute: bool, deaf: bool, video: bool, stream: bool },
    VoiceSignal { to: String, data: serde_json::Value },
    VoiceLeave,
    Stage { server: Id, channel: Id, user: Option<Id>, change: StageChange },
    DeclineCall { channel: Id, me: Id },
    Logout,
    /// For the API console: `METHOD path group title body query`, one a line, with tabs between.
    Catalogue,
    Raw { method: String, path: String, body: Option<serde_json::Value> },
    /// The rest are asked of a copy that has a server but no `token` yet.
    Login { user: String, password: String },
    LoginCode { ticket: String, code: String },
    /// Both polls answer with [`Outcome::NotYet`] until something happens.
    EmailPoll { ticket: String },
    HandoffStart,
    HandoffPoll { code: String, secret: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "f", rename_all = "snake_case")]
pub enum Outcome {
    Done,
    NotYet,
    Page { messages: Vec<Message>, users: Vec<User>, members: Vec<Member>, end: bool },
    Sent { message: Box<Message> },
    Channel { channel: Channel },
    People { members: Vec<Member>, users: Vec<User> },
    Profile { profile: Profile },
    Grant { grant: VoiceGrant },
    Text { text: String },
    Json { value: serde_json::Value },
    Login { login: Login },
    /// `page`: where to approve the code, and `filled` with the code already in it.
    Handoff { code: String, secret: String, page: String, filled: String },
}

/// Local copy of one account's world, kept current by [`State::apply`].
#[derive(Clone, Debug, Default, PartialEq)]
pub struct State {
    pub me: Id,
    pub online: bool,
    pub users: HashMap<Id, User>,
    pub servers: HashMap<Id, Server>,
    pub server_order: Vec<Id>,
    pub channels: HashMap<Id, Channel>,
    pub messages: HashMap<Id, BTreeMap<OrdId, Message>>,
    /// Channels whose oldest message is loaded.
    pub complete: HashSet<Id>,
    pub reads: HashMap<Id, ReadState>,
    pub voice: HashMap<(Id, String), VoiceState>,
    pub typing: HashMap<Id, HashMap<Id, i64>>,
    pub ringing: HashMap<Id, Id>,
    pub seats: HashMap<Id, HashMap<Id, Seat>>,
    pub emoji_url: String,
    /// Set by a plugin that knows better than its description.
    pub can: Option<Vec<Can>>,
}

/// Orders Fluxer snowflakes (decimal, varying length) and Stoat ULIDs (fixed length) correctly.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OrdId(usize, pub Id);

impl From<&str> for OrdId {
    fn from(s: &str) -> Self {
        OrdId(s.len(), s.to_string())
    }
}

/// Per channel. Older history is fetched again on demand, which keeps memory flat.
const KEEP: usize = 400;

impl State {
    fn voice_key(v: &VoiceState) -> (Id, String) {
        (v.user.clone(), v.connection.clone().unwrap_or_default())
    }

    pub fn apply(&mut self, ev: Event) {
        match ev {
            Event::Connected => self.online = true,
            Event::Disconnected(_) | Event::LoggedOut => self.online = false,
            Event::Reset(new) => {
                *self = *new;
                self.online = true;
            }
            Event::User(u) => self.put_user(u),
            Event::Presence { user, presence, status } => {
                let u = self.users.entry(user.clone()).or_insert_with(|| User { id: user, ..Default::default() });
                u.presence = presence;
                if let Some(s) = status {
                    u.status_text = s;
                }
            }
            Event::Relation { user, relation } => {
                self.users.entry(user.clone()).or_insert_with(|| User { id: user, ..Default::default() }).relation = relation
            }
            Event::Server(s) => {
                if !self.server_order.contains(&s.id) {
                    self.server_order.push(s.id.clone());
                }
                // A resync only carries some members, so the ones already known are kept.
                let mut s = *s;
                if let Some(old) = self.servers.remove(&s.id) {
                    for (k, m) in old.members {
                        s.members.entry(k).or_insert(m);
                    }
                }
                self.servers.insert(s.id.clone(), s);
            }
            Event::ServerPatch { id, name, icon, description, owner } => {
                if let Some(s) = self.servers.get_mut(&id) {
                    if let Some(v) = name { s.name = v }
                    if let Some(v) = icon { s.icon = v }
                    if let Some(v) = description { s.description = v }
                    if let Some(v) = owner { s.owner = v }
                }
            }
            Event::ServerGone(id) => {
                self.servers.remove(&id);
                self.server_order.retain(|s| *s != id);
                let gone: HashSet<Id> = self.channels.values().filter(|c| c.server.as_ref() == Some(&id)).map(|c| c.id.clone()).collect();
                self.channels.retain(|k, _| !gone.contains(k));
                self.messages.retain(|k, _| !gone.contains(k));
                self.voice.retain(|_, v| !gone.contains(&v.channel));
            }
            Event::Role { server, role } => {
                if let Some(s) = self.servers.get_mut(&server) {
                    s.roles.insert(role.id.clone(), role);
                }
            }
            Event::RoleGone { server, role } => {
                if let Some(s) = self.servers.get_mut(&server) {
                    s.roles.remove(&role);
                    s.members.values_mut().for_each(|m| m.roles.retain(|r| *r != role));
                }
            }
            Event::Emojis { server, emojis } => {
                if let Some(s) = self.servers.get_mut(&server) {
                    s.emojis = emojis;
                }
            }
            Event::Members { server, members, users } => {
                users.into_iter().for_each(|u| self.put_user(u));
                if let Some(s) = self.servers.get_mut(&server) {
                    for m in members {
                        s.members.insert(m.user.clone(), m);
                    }
                }
            }
            Event::MemberGone { server, user } => {
                if user == self.me {
                    return self.apply(Event::ServerGone(server));
                }
                if let Some(s) = self.servers.get_mut(&server) {
                    s.members.remove(&user);
                    s.member_count = s.member_count.saturating_sub(1);
                }
            }
            Event::Channel(mut c) => {
                // Not every update repeats it.
                if c.last_message.is_none() { c.last_message = self.channels.get(&c.id).and_then(|o| o.last_message.clone()) }
                self.channels.insert(c.id.clone(), c);
            }
            Event::ChannelGone(id) => {
                self.channels.remove(&id);
                self.seats.remove(&id);
                self.messages.remove(&id);
                self.voice.retain(|_, v| v.channel != id);
            }
            Event::Message { msg, author, member } => {
                if let Some(u) = author {
                    self.put_user(u);
                }
                if let Some((server, m)) = member {
                    if let Some(s) = self.servers.get_mut(&server) {
                        s.members.insert(m.user.clone(), m);
                    }
                }
                let msg = *msg;
                if let Some(t) = self.typing.get_mut(&msg.channel) {
                    t.remove(&msg.author);
                }
                let before = self.channels.get_mut(&msg.channel).and_then(|c| c.last_message.replace(msg.id.clone()));
                let read = self.reads.entry(msg.channel.clone()).or_default();
                if msg.author == self.me {
                    *read = ReadState { last: Some(msg.id.clone()), mentions: 0 };
                } else {
                    // Nothing read here yet, so this one is new.
                    if read.last.is_none() { read.last = Some(before.unwrap_or_else(|| "0".into())) }
                    let private = self.channels.get(&msg.channel).is_some_and(|c| c.kind.is_private());
                    if private || msg.mention_all || msg.mentions.contains(&self.me) {
                        read.mentions += 1;
                    }
                }
                // Channels never opened have no history here; storing one message would hide the gap.
                if let Some(list) = self.messages.get_mut(&msg.channel) {
                    list.insert(OrdId::from(msg.id.as_str()), msg.clone());
                    while list.len() > KEEP {
                        list.pop_first();
                        self.complete.remove(&msg.channel);
                    }
                }
            }
            Event::MessageEdit(m) => {
                if let Some(old) = self.msg_mut(&m.channel, &m.id) {
                    // Edits never carry who reacted from our side reliably, so keep `me`.
                    let mut m = *m;
                    for r in &mut m.reactions {
                        r.me |= old.reactions.iter().any(|o| o.key == r.key && o.me);
                    }
                    *old = m;
                }
            }
            Event::MessagePatch { channel, id, content, edited, pinned, embeds, append } => {
                if let Some(m) = self.msg_mut(&channel, &id) {
                    if let Some(c) = content { m.content = c }
                    if let Some(p) = pinned { m.pinned = p }
                    m.edited |= edited;
                    if let Some(e) = embeds {
                        if append { m.embeds.extend(e) } else { m.embeds = e }
                    }
                }
            }
            Event::MessageGone { channel, ids } => {
                if let Some(l) = self.messages.get_mut(&channel) {
                    for id in ids {
                        l.remove(&OrdId::from(id.as_str()));
                    }
                }
            }
            Event::React { channel, id, user, reaction, add } => {
                let me = user == self.me;
                if let Some(m) = self.msg_mut(&channel, &id) {
                    match m.reactions.iter().position(|r| r.key == reaction.key) {
                        Some(i) => {
                            let r = &mut m.reactions[i];
                            if add {
                                // Our own reaction is shown before the server confirms it.
                                if !(me && r.me) { r.count += 1 }
                                r.me |= me;
                            } else {
                                if !me || r.me { r.count = r.count.saturating_sub(1) }
                                if me { r.me = false }
                                if r.count == 0 { m.reactions.remove(i); }
                            }
                        }
                        None if add => m.reactions.push(Reaction { count: 1, me, ..reaction }),
                        None => {}
                    }
                }
            }
            Event::ReactClear { channel, id, key } => {
                if let Some(m) = self.msg_mut(&channel, &id) {
                    m.reactions.retain(|r| key.as_ref().is_some_and(|k| *k != r.key));
                }
            }
            Event::PollVote { channel, id, user, answer, add } => {
                let me = user == self.me;
                if let Some(a) = self.msg_mut(&channel, &id).and_then(|m| m.poll.as_mut()).and_then(|p| p.answers.iter_mut().find(|a| a.id == answer)) {
                    if !(me && a.me == add) {
                        a.votes = if add { a.votes + 1 } else { a.votes.saturating_sub(1) };
                    }
                    if me { a.me = add }
                }
            }
            Event::Typing { channel, user, on } => {
                if user != self.me {
                    let t = self.typing.entry(channel).or_default();
                    if on {
                        t.insert(user, now_ms() + 9_000);
                    } else {
                        t.remove(&user);
                    }
                }
            }
            Event::Read { channel, last, mentions } => {
                self.reads.insert(channel, ReadState { last: Some(last), mentions });
            }
            Event::Voice { state, joined } => {
                let key = Self::voice_key(&state);
                if joined {
                    self.voice.insert(key, state);
                } else {
                    self.voice.remove(&key);
                }
            }
            Event::VoicePatch { user, channel, mute, deaf, video, stream } => {
                for v in self.voice.values_mut().filter(|v| v.user == user && v.channel == channel) {
                    v.mute = mute.unwrap_or(v.mute);
                    v.deaf = deaf.unwrap_or(v.deaf);
                    v.video = video.unwrap_or(v.video);
                    v.stream = stream.unwrap_or(v.stream);
                }
            }
            Event::Ring { channel, from, ringing } => {
                if ringing {
                    self.ringing.insert(channel, from);
                } else {
                    self.ringing.remove(&channel);
                }
            }
            Event::Seats { channel, seats, all } => {
                let l = self.seats.entry(channel).or_default();
                if all { l.clear() }
                l.extend(seats.into_iter().map(|s| (s.user.clone(), s)));
            }
            Event::SeatGone { channel, user } => { if let Some(l) = self.seats.get_mut(&channel) { l.remove(&user); } }
            Event::Rewrite { channel, id, text, spans } => {
                if let Some(m) = self.msg_mut(&channel, &id) { m.content = text; m.spans = spans; m.edited = true }
            }
            Event::Can(c) => self.can = Some(c),
            Event::Show(_) | Event::Notify { .. } | Event::Account(_) | Event::Trust { .. } => {}
            Event::VoiceGrant(_) | Event::VoiceRefused(_) | Event::VoiceDirectOnly | Event::VoiceSignal { .. } => {}
        }
    }

    pub fn put_user(&mut self, mut u: User) {
        if let Some(old) = self.users.get(&u.id) {
            // Partial users have no presence or relation, so what is known stays.
            if u.presence == Presence::Offline { u.presence = old.presence }
            if u.status_text.is_empty() { u.status_text = old.status_text.clone() }
            if u.relation == Relation::None { u.relation = old.relation }
            if u.username.is_empty() { u.username = old.username.clone() }
        }
        self.users.insert(u.id.clone(), u);
    }

    pub fn msg_mut(&mut self, channel: &str, id: &str) -> Option<&mut Message> {
        self.messages.get_mut(channel)?.get_mut(&OrdId::from(id))
    }

    pub fn msg(&self, channel: &str, id: &str) -> Option<&Message> {
        self.messages.get(channel)?.get(&OrdId::from(id))
    }

    /// Merges a page of history. `reached_start` when the server had nothing older.
    pub fn add_history(&mut self, channel: &str, msgs: Vec<Message>, users: Vec<User>, members: Vec<Member>, reached_start: bool) {
        users.into_iter().for_each(|u| self.put_user(u));
        if let Some(s) = self.channels.get(channel).and_then(|c| c.server.clone()).and_then(|s| self.servers.get_mut(&s)) {
            for m in members {
                s.members.insert(m.user.clone(), m);
            }
        }
        let list = self.messages.entry(channel.to_string()).or_default();
        for m in msgs {
            list.insert(OrdId::from(m.id.as_str()), m);
        }
        if reached_start {
            self.complete.insert(channel.to_string());
        }
    }

    pub fn unread(&self, c: &Channel) -> bool {
        let Some(last) = &c.last_message else { return false };
        match self.reads.get(&c.id).and_then(|r| r.last.as_ref()) {
            Some(read) => OrdId::from(last.as_str()) > OrdId::from(read.as_str()),
            None => false,
        }
    }

    pub fn mentions(&self, channel: &str) -> u32 {
        self.reads.get(channel).map_or(0, |r| r.mentions)
    }

    pub fn server_mentions(&self, server: &str) -> u32 {
        self.channels.values().filter(|c| c.server.as_deref() == Some(server)).map(|c| self.mentions(&c.id)).sum()
    }

    pub fn server_unread(&self, server: &str) -> bool {
        self.channels.values().any(|c| c.server.as_deref() == Some(server) && c.kind != ChannelKind::Category && self.unread(c))
    }

    pub fn channel_name(&self, c: &Channel) -> String {
        if c.kind == ChannelKind::Notes {
            return "Saved notes".into();
        }
        if !c.name.is_empty() {
            return c.name.clone();
        }
        let names: Vec<&str> = c.recipients.iter().filter(|r| **r != self.me).filter_map(|r| self.users.get(r)).map(User::name).collect();
        if names.is_empty() { "Unknown user".into() } else { names.join(", ") }
    }

    /// Categories in order with their channels; the first entry holds uncategorised channels.
    pub fn channel_tree(&self, server: &str) -> Vec<(Option<&Channel>, Vec<&Channel>)> {
        let mut all: Vec<&Channel> = self.channels.values().filter(|c| c.server.as_deref() == Some(server) && c.kind != ChannelKind::Thread).collect();
        all.sort_by_key(|c| (matches!(c.kind, ChannelKind::Voice | ChannelKind::Stage), c.position, OrdId::from(c.id.as_str())));
        let mut cats: Vec<&Channel> = all.iter().copied().filter(|c| c.kind == ChannelKind::Category).collect();
        cats.sort_by_key(|c| c.position);
        let known: HashSet<&str> = cats.iter().map(|c| c.id.as_str()).collect();
        let kids = |p: Option<&str>| -> Vec<&Channel> {
            all.iter().copied().filter(|c| c.kind != ChannelKind::Category && c.parent.as_deref().filter(|x| known.contains(x)) == p).collect()
        };
        let mut out = vec![(None, kids(None))];
        out.extend(cats.iter().map(|c| (Some(*c), kids(Some(&c.id)))));
        out
    }

    /// Private channels, most recent first.
    pub fn private_channels(&self) -> Vec<&Channel> {
        let mut v: Vec<&Channel> = self.channels.values().filter(|c| c.kind.is_private()).collect();
        v.sort_by_key(|c| std::cmp::Reverse(OrdId::from(c.last_message.as_deref().unwrap_or(&c.id))));
        v
    }

    pub fn threads(&self, parent: &str) -> Vec<&Channel> {
        let mut v: Vec<&Channel> = self.channels.values().filter(|c| c.kind == ChannelKind::Thread && c.parent.as_deref() == Some(parent)).collect();
        v.sort_by_key(|c| std::cmp::Reverse(OrdId::from(c.last_message.as_deref().unwrap_or(&c.id))));
        v
    }

    pub fn display_name(&self, server: Option<&str>, user: &str) -> String {
        server.and_then(|s| self.servers.get(s)).and_then(|s| s.members.get(user)).and_then(|m| m.nick.clone())
            .or_else(|| self.users.get(user).map(|u| u.name().to_string()).filter(|s| !s.is_empty()))
            .unwrap_or_else(|| "Unknown user".into())
    }

    pub fn avatar(&self, server: Option<&str>, user: &str) -> Option<String> {
        server.and_then(|s| self.servers.get(s)).and_then(|s| s.members.get(user)).and_then(|m| m.avatar.clone())
            .or_else(|| self.users.get(user).and_then(|u| u.avatar.clone()))
    }

    pub fn name_colour(&self, server: Option<&str>, user: &str) -> Option<String> {
        let s = self.servers.get(server?)?;
        let m = s.members.get(user)?;
        m.roles.iter().filter_map(|r| s.roles.get(r)).filter(|r| r.colour.is_some()).max_by_key(|r| r.order)?.colour.clone()
    }

    pub fn typing_names(&self, channel: &str) -> Vec<String> {
        let server = self.channels.get(channel).and_then(|c| c.server.as_deref());
        let now = now_ms();
        self.typing.get(channel).map(|t| t.iter().filter(|(_, until)| **until > now).map(|(u, _)| self.display_name(server, u)).collect()).unwrap_or_default()
    }

    pub fn voice_in(&self, channel: &str) -> Vec<&VoiceState> {
        let mut v: Vec<&VoiceState> = self.voice.values().filter(|v| v.channel == channel).collect();
        v.sort_by(|a, b| a.user.cmp(&b.user));
        v
    }
}

/// Unix milliseconds. In a plugin, ask the host instead.
pub fn now_ms() -> i64 {
    #[cfg(not(target_arch = "wasm32"))]
    { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64) }
    #[cfg(target_arch = "wasm32")]
    0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> State {
        let mut s = State { me: "1".into(), ..Default::default() };
        s.apply(Event::Channel(Channel { id: "10".into(), server: Some("s".into()), name: "general".into(), ..Default::default() }));
        s.add_history("10", vec![], vec![], vec![], true);
        s
    }
    fn msg(id: &str, author: &str) -> Event {
        Event::Message { msg: Box::new(Message { id: id.into(), channel: "10".into(), author: author.into(), mentions: vec!["1".into()], ..Default::default() }), author: None, member: None }
    }

    #[test]
    fn snowflakes_sort_by_value_not_text() {
        assert!(OrdId::from("999") < OrdId::from("1000"));
        assert!(OrdId::from("01H0000000000000000000000A") < OrdId::from("01J0000000000000000000000A"));
    }

    #[test]
    fn mention_counts_and_own_message_clears() {
        let mut s = base();
        s.apply(Event::Read { channel: "10".into(), last: "5".into(), mentions: 0 });
        s.apply(msg("20", "2"));
        assert_eq!(s.mentions("10"), 1);
        assert!(s.unread(&s.channels["10"]));
        s.apply(msg("21", "1"));
        assert_eq!(s.mentions("10"), 0);
        assert!(!s.unread(&s.channels["10"]));
    }

    #[test]
    fn reactions_do_not_double_count_own_echo() {
        let mut s = base();
        s.apply(msg("20", "2"));
        let r = |add| Event::React { channel: "10".into(), id: "20".into(), user: "1".into(), reaction: Reaction { key: "👍".into(), ..Default::default() }, add };
        s.apply(r(true));
        s.apply(r(true));
        assert_eq!(s.msg("10", "20").unwrap().reactions[0].count, 1);
        s.apply(r(false));
        assert!(s.msg("10", "20").unwrap().reactions.is_empty());
        s.apply(r(false));
        assert!(s.msg("10", "20").unwrap().reactions.is_empty());
    }

    #[test]
    fn unopened_channel_does_not_store_a_gap() {
        let mut s = State { me: "1".into(), ..Default::default() };
        s.apply(msg("20", "2"));
        assert!(!s.messages.contains_key("10"));
    }

    #[test]
    fn leaving_a_server_drops_its_channels() {
        let mut s = base();
        s.apply(Event::Server(Box::new(Server { id: "s".into(), ..Default::default() })));
        s.apply(Event::MemberGone { server: "s".into(), user: "1".into() });
        assert!(s.channels.is_empty() && s.servers.is_empty() && s.server_order.is_empty());
    }
}
