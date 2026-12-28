//! Everything that passes between Rusty Lobby and a plugin, as JSON. A plugin is told things with
//! [`In`] and asks for things with [`Op`]. New fields always have a default, so old plugins keep working.

pub mod full;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Goes up only when old plugins would stop working.
pub const API: u32 = 1;

pub type Values = BTreeMap<String, String>;

// ---------------------------------------------------------------- the manifest

/// `plugin.json`, kept inside the plugin's own file.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Manifest {
    pub api: u32,
    /// Lower-case letters, digits and dashes.
    pub id: String,
    pub name: String,
    pub version: String,
    pub author: String,
    pub about: String,
    pub permissions: Permissions,
    /// Present when the plugin adds a network people can sign in to.
    pub network: Option<Network>,
    pub settings: Vec<Field>,
    pub menus: Vec<Menu>,
}

/// Shown to the person before the plugin runs. Anything not asked for here is refused.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Permissions {
    /// `host:port`, or `account` for the one server named in the account's `server` field.
    pub connect: Vec<String>,
    /// Sees every message that arrives or is sent, on every network.
    pub messages: bool,
    /// Servers it may ask for things over HTTPS, such as `api.example.com` or `*.example.com`, or
    /// `account` for the one the person enters and those it names in turn.
    pub web: Vec<String>,
    /// Loose packets (UDP) to and from the servers in `connect`.
    pub udp: bool,
    /// Carries voice: gets the microphone while the person is in a call on its network, already encoded.
    pub voice: bool,
    /// Keeps files in a folder of its own.
    pub files: bool,
    pub notify: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Network {
    /// One or two letters for the badge on its servers.
    pub tag: String,
    /// The badge's colour, `#rrggbb`.
    pub colour: String,
    pub about: String,
    /// What signing in asks for.
    pub fields: Vec<Field>,
    /// What this network can do, from [`Can`]. Everything else is left out of the menus.
    pub can: Vec<Can>,
    /// Speaks [`full`], and has everything the app can do unless `can` leaves it out.
    pub full: bool,
    /// Works when it's signed in twice, so Android's small background service can take over from the app.
    pub parallel: bool,
    /// How to read the time from a message's ID: `millis` for the first 13 digits, `ulid`, or
    /// `snowflake:` and the Unix milliseconds it counts from.
    pub ids: String,
    /// Paths on the person's own server that name its other servers.
    pub discover: Vec<String>,
    /// Shows its sign-in as an email or user name with a password, and what the first is called.
    pub login: String,
    /// How a role, and a custom emoji in text and as a reaction, are written: `<@&{id}>`,
    /// `<{a}:{name}:{id}>`, `{name}:{id}`. `{a}` is an `a` when it moves.
    pub role_mark: String,
    pub emoji_mark: String,
    pub emoji_key: String,
    /// Offers signing in by approving a code on another device.
    pub handoff: bool,
    /// `/` commands offered while typing.
    pub commands: Vec<Command>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Can {
    Reply, React, Edit, Delete, Typing, Search, Dm, Topic, Kick, Ban, Block, Friend, Profile, Status, Nick, Join, Leave, LeaveChannel,
    /// On a network that isn't full this needs the `voice` permission, see [`Req::VoiceJoin`].
    Voice,
    // These need a full network.
    Files, Stage, Poll, Thread, Save, Console,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Command {
    pub name: String,
    pub args: String,
    pub about: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FieldKind {
    #[default]
    Text,
    /// Hidden while typing. An account's fields are all stored encrypted, whatever their kind.
    Secret,
    /// `1` or empty.
    Toggle,
    /// One of `choices`.
    Choice,
    /// Free text, with `choices` as suggestions.
    Suggest,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Field {
    pub id: String,
    pub label: String,
    pub note: String,
    pub hint: String,
    pub kind: FieldKind,
    pub choices: Vec<String>,
    pub default: String,
    pub required: bool,
    /// Kept out of the way until someone asks for more options.
    pub advanced: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Place {
    /// The plugin's own page.
    #[default]
    Plugin,
    Server,
    Channel,
    User,
    Message,
}

/// An entry the plugin adds to a menu. A network plugin's entries show on its own network, and a
/// plugin that sees messages has them everywhere.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Menu {
    pub id: String,
    pub label: String,
    pub at: Place,
    pub danger: bool,
    pub note: String,
    /// Asked for first.
    pub form: Vec<Field>,
}

/// What goes along with [`Op::Http`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Body {
    Json(serde_json::Value),
    /// A form: plain fields, then files the app was given to send, by the name of their field.
    Form { fields: Vec<(String, String)>, files: Vec<(String, u32)> },
}

/// Big things come to a plugin as they are, not wrapped in JSON. They start with one of these instead
/// of `{`, then the connection or request as four bytes, little end first.
pub const RAW_DATA: u8 = 1;
/// Two more bytes hold the status, and the rest is the answer. Status 0 means it never got there, and
/// the rest says why.
pub const RAW_HTTP: u8 = 2;
/// Something said, the plugin's to pass on or from it for the speakers. Who as four bytes, which is the
/// user's ID as a number and 0 for ourselves; when as four bytes, in steps of 10 ms; a byte that is 1 when
/// they stop talking after it; then Opus.
pub const RAW_VOICE: u8 = 3;
/// From a plugin only: a connection as four bytes, then what to write to it.
pub const RAW_WRITE: u8 = 4;

// ---------------------------------------------------------------- the world

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence { Online, Idle, Busy, #[default] Offline }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct User {
    pub id: String,
    pub name: String,
    pub presence: Presence,
    pub status: String,
    pub bot: bool,
    pub friend: bool,
    pub blocked: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Server { pub id: String, pub name: String, pub about: String }

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChannelKind { #[default] Text, Dm, Group, Category, /** People can talk in it, and write. */ Voice }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Channel {
    pub id: String,
    pub server: Option<String>,
    pub kind: ChannelKind,
    pub name: String,
    pub topic: String,
    pub parent: Option<String>,
    pub position: i64,
    /// How far in it's drawn, on networks with channels inside channels.
    pub depth: u8,
    /// Who a private channel is with.
    pub people: Vec<String>,
}

/// Someone in a channel. Higher ranks are listed first, under their group's name.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seat { pub user: String, pub rank: i64, pub group: String }

/// A stretch of text that looks the same throughout. Links are found by the app.
#[derive(Clone, Debug, Default, PartialEq, Hash, Serialize, Deserialize)]
#[serde(default)]
pub struct Span {
    #[serde(rename = "s")] pub text: String,
    #[serde(rename = "b", skip_serializing_if = "no")] pub bold: bool,
    #[serde(rename = "i", skip_serializing_if = "no")] pub italic: bool,
    #[serde(rename = "u", skip_serializing_if = "no")] pub underline: bool,
    #[serde(rename = "x", skip_serializing_if = "no")] pub strike: bool,
    #[serde(rename = "m", skip_serializing_if = "no")] pub mono: bool,
    /// `#rrggbb`. The app changes it when it couldn't be read on the theme.
    #[serde(rename = "c", skip_serializing_if = "Option::is_none")] pub colour: Option<String>,
}
fn no(b: &bool) -> bool { !b }

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Message {
    /// Later messages need later IDs. The kit's `message_id` makes them.
    pub id: String,
    pub channel: String,
    pub author: String,
    /// Shown when the author isn't a user the app was told about.
    pub author_name: Option<String>,
    pub text: String,
    /// The same text with its looks. Empty when it has none.
    pub spans: Vec<Span>,
    /// Unix milliseconds.
    pub time: i64,
    /// A line about what happened, such as someone joining, rather than something said.
    pub system: bool,
    pub edited: bool,
    pub reply_to: Option<String>,
    pub mentions_me: bool,
    pub reactions: Vec<Reaction>,
    /// From [`Req::Send`], so the app knows which of its messages this is.
    pub nonce: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Reaction { pub emoji: String, pub count: u32, pub me: bool }

// ---------------------------------------------------------------- app to plugin

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "t", rename_all = "snake_case")]
pub enum In {
    /// First of all. `account` holds the sign-in fields when this copy runs one account.
    Start { settings: Values, account: Option<Values> },
    Settings { settings: Values },
    /// A timer set with [`Op::Timer`] ran out.
    Timer { id: u32 },
    Opened { conn: u32 },
    /// `cert`: when the server's certificate was the only trouble, its SHA-256 fingerprint. See [`Ev::Trust`].
    Closed { conn: u32, why: String, #[serde(default)] cert: String },
    /// From [`Op::Solve`].
    Solved { id: u32, answer: Option<String> },
    /// Answer with [`Op::Answer`], now or later.
    Ask { id: u64, req: Req },
    /// For plugins with the `messages` permission.
    Seen { what: Box<Seen> },
    /// The person signs out, or the app closes. Nothing runs after this.
    Stop { reason: String },
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Seen {
    pub kind: SeenKind,
    /// Which account it came to, as `name on Network`.
    pub account: String,
    pub network: String,
    /// Empty in a private conversation.
    pub server: String,
    pub channel: String,
    pub channel_id: String,
    pub private: bool,
    pub id: String,
    pub author: String,
    pub text: String,
    pub time: i64,
    pub mine: bool,
    pub system: bool,
    /// Names and addresses of attached files.
    pub files: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SeenKind { #[default] New, Edited, Deleted }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "r", rename_all = "snake_case")]
pub enum Req {
    /// Newest first page when `before` is empty. Answer with [`Answer::Page`].
    History { channel: String, before: Option<String>, limit: u32 },
    /// Answer with [`Answer::Sent`], or [`Answer::Done`] for something that leaves no message.
    Send { channel: String, text: String, reply_to: Option<String>, nonce: String },
    Edit { channel: String, id: String, text: String },
    Delete { channel: String, id: String },
    React { channel: String, id: String, emoji: String, on: bool },
    Typing { channel: String },
    Read { channel: String, id: String },
    Search { channel: String, text: String },
    /// Answer with [`Answer::Open`].
    Dm { user: String },
    CloseChannel { channel: String },
    Join { name: String },
    LeaveServer { server: String },
    Topic { channel: String, topic: String },
    Kick { server: String, channel: String, user: String, reason: String },
    Ban { server: String, channel: String, user: String, reason: String },
    Block { user: String, on: bool },
    Friend { user: String, name: String, on: bool },
    /// Answer with [`Answer::Text`].
    Profile { user: String },
    Status { presence: Presence, text: String },
    Nick { name: String },
    /// Answer with [`Answer::Voice`] once others can hear us, after an [`Ev::Voice`] about ourselves.
    VoiceJoin { channel: String, mute: bool, deaf: bool },
    VoiceUpdate { mute: bool, deaf: bool },
    VoiceLeave,
    /// Only for a network that is [`full`].
    Full { call: full::Call },
    /// Something from [`Manifest::menus`].
    Menu { id: String, target: Target, values: Values },
}

/// What a menu was opened on.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Target {
    pub account: String,
    pub network: String,
    pub server: String,
    pub server_name: String,
    pub channel: String,
    pub channel_name: String,
    pub user: String,
    pub user_name: String,
    pub message: String,
}

// ---------------------------------------------------------------- plugin to app

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "o", rename_all = "snake_case")]
pub enum Op {
    Answer { id: u64, ok: Option<Answer>, err: Option<String> },
    /// Network plugins: what changed in the world.
    Tell { events: Vec<Ev> },
    /// Fires once. The same `id` replaces an earlier timer, and 0 ms cancels it.
    Timer { id: u32, ms: u64 },
    /// `pin`: accept exactly the certificate with this SHA-256 fingerprint.
    /// `identity`: show the server a certificate that is this account's alone. The app makes and keeps it.
    Connect { conn: u32, host: String, port: u16, tls: bool, pin: String, #[serde(default)] identity: bool },
    /// Loose packets to and from one server. Each comes as a [`RAW_DATA`].
    Udp { conn: u32, host: String, port: u16 },
    /// An HTTPS request. What comes back is a [`RAW_HTTP`]. Short rate limits are waited out first.
    Http { id: u32, method: String, url: String, headers: Vec<(String, String)>, body: Option<Body> },
    /// A WebSocket. What it says comes as [`RAW_DATA`].
    Socket { conn: u32, url: String },
    WriteText { conn: u32, text: String },
    /// An ALTCHA proof of work, which would take ages in here.
    Solve { id: u32, challenge: serde_json::Value },
    /// Base64.
    Write { conn: u32, data: String },
    Close { conn: u32 },
    Log { text: String },
    Notify { title: String, text: String },
    /// Changes what is kept for this account, sign-in fields included. Stored encrypted.
    SaveAccount { fields: Values },
    /// Small things to remember, up to 256 KB in all. Not a place for secrets.
    Put { key: String, value: String },
    /// Collected in memory and written together now and then.
    Append { file: String, text: String },
    /// How often appended text goes to disk at the latest, 30 to 3600 seconds.
    FlushEvery { secs: u32 },
    DeleteFile { file: String },
    // These give something back straight away.
    Now,
    /// `os` and whether it's `mobile`.
    Device,
    Random { bytes: u32 },
    Get { key: String },
    /// Minutes to add to UTC for the person's own clock at `time`.
    Offset { time: i64 },
    Files,
    /// The last `max` bytes of a file, from the start of a line.
    Tail { file: String, max: u32 },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "a", rename_all = "snake_case")]
pub enum Answer {
    Done,
    Sent { message: Box<Message> },
    Page { messages: Vec<Message>, users: Vec<User>, end: bool },
    Open { channel: String },
    Toast { text: String },
    Full { reply: Box<full::Outcome> },
    /// A page of text to read.
    Text { title: String, text: String },
    /// A list to choose from.
    Pick { title: String, items: Vec<Choice> },
    /// The most the network takes, in bits a second.
    Voice { bitrate: u32 },
}

/// Choosing it runs one of the plugin's menu entries again, with these values.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Choice { pub label: String, pub menu: String, pub values: Values }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "e", rename_all = "snake_case")]
pub enum Ev {
    /// Connected and ready. `user` is who we are.
    Online { user: User },
    /// Shown next to the account's name until it's online again.
    Offline { why: String },
    /// The sign-in was refused, and trying again won't help.
    SignedOut { why: String },
    Users { users: Vec<User> },
    Server { server: Server },
    ServerGone { id: String },
    Channel { channel: Channel },
    ChannelGone { id: String },
    /// Everyone in a channel, replacing what was known.
    Seats { channel: String, seats: Vec<Seat> },
    Seat { channel: String, seat: Seat },
    SeatGone { channel: String, user: String },
    Message { message: Box<Message> },
    Edit { channel: String, id: String, text: String, spans: Vec<Span> },
    Delete { channel: String, id: String },
    React { channel: String, id: String, user: String, emoji: String, on: bool },
    Typing { channel: String, user: String, on: bool },
    Read { channel: String, id: String },
    /// Someone is in a voice channel, or something about them there changed. They're in one at a time.
    /// Only about ourselves while in a call. Another channel than before means we were moved.
    Voice { user: String, channel: String, mute: bool, deaf: bool },
    /// They left voice. About ourselves: the call is over.
    VoiceGone { user: String },
    /// Nobody vouches for the server's certificate, or it `changed`. The person is asked, and if they trust
    /// it, it goes into the account's `pin` field and the plugin starts again.
    Trust { fingerprint: String, changed: bool },
    /// Replaces [`Network::can`] for this account.
    Can { can: Vec<Can> },
    Toast { text: String },
    /// Everything there is, from a network that is [`full`]. Replaces what was known.
    World { world: Box<full::World> },
    Full { event: Box<full::Event> },
    /// Something was answered later than its question, such as a list.
    Show { answer: Answer },
}
