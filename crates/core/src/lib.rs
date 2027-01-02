//! Rusty Lobby's engine: every network behind one [`Client`], with no UI or audio in it.

pub mod altcha;
pub mod catalogue;
pub mod find;
pub mod gaps;
pub mod markup;
pub mod model;
pub mod notice;
pub mod plugin;
pub mod rest;
pub mod settings;
pub mod safety;
pub mod theme;
pub mod vault;

pub use model::*;
pub use rest::{ApiError, Result};
pub use rl_net as net;

use serde_json::Value;
use tokio::sync::mpsc::UnboundedSender;

static RT: std::sync::OnceLock<tokio::runtime::Handle> = std::sync::OnceLock::new();

/// Where background work runs. The app says so once, before anything else here.
pub fn use_runtime(h: tokio::runtime::Handle) { let _ = RT.set(h); }

pub(crate) fn runtime() -> &'static tokio::runtime::Handle {
    // Each test has a runtime that ends with it, and would take the others' connections along.
    #[cfg(test)]
    RT.get_or_init(|| Box::leak(Box::new(tokio::runtime::Runtime::new().unwrap())).handle().clone());
    RT.get_or_init(|| tokio::runtime::Handle::try_current().expect("use_runtime comes first"))
}

pub use bytes::Bytes;

#[derive(Clone, Debug, Default)]
pub struct FilePart {
    pub name: String,
    pub mime: String,
    /// Copies share it, so a big file is in memory once.
    pub data: Bytes,
    pub spoiler: bool,
    /// How much of it has gone out.
    pub sent: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

#[derive(Clone, Debug, Default)]
pub struct OutMessage {
    pub content: String,
    pub nonce: String,
    pub replies: Vec<Id>,
    pub ping_reply: bool,
    pub files: Vec<FilePart>,
}

pub type Page = (Vec<Message>, Vec<User>, Vec<Member>);

/// `chat.example.com` to `https://chat.example.com`. Plain http only for this machine or a home network.
pub fn normalise_origin(o: &str) -> Result<String> {
    let bad = || ApiError::local("That doesn't look like a server address");
    let full = if o.contains("://") { o.to_string() } else { format!("https://{o}") };
    let u = url::Url::parse(&full).map_err(|_| bad())?;
    let local = match u.host().ok_or_else(bad)? {
        url::Host::Domain(d) => d == "localhost" || d.ends_with(".local"),
        url::Host::Ipv4(ip) => ip.is_loopback() || ip.is_private(),
        url::Host::Ipv6(ip) => ip.is_loopback(),
    };
    match u.scheme() {
        "https" => {}
        "http" if local => {}
        "http" => return Err(ApiError::local("Use an https:// address, or your password would be sent unprotected")),
        _ => return Err(bad()),
    }
    Ok(full.trim_end_matches('/').to_string())
}

/// One account on one network, whichever plugin speaks to it. Closes when the last copy goes.
#[derive(Clone)]
pub struct Client(plugin::Session);

use plugin::api::{self, Answer, Can, Req};

fn odd<T>() -> Result<T> { Err(ApiError::local("The plugin gave an unexpected answer")) }

impl Client {
    /// `token`: a full network's session, or the sign-in fields of another as JSON.
    pub fn connect(net: Net, origin: &str, token: &str, events: UnboundedSender<Event>) -> Result<Client> {
        let fields: api::Values = if net.full() {
            [("server".to_string(), if origin.trim().is_empty() { String::new() } else { normalise_origin(origin.trim())? }), ("token".into(), token.into())].into()
        } else { serde_json::from_str(token).map_err(|_| ApiError::local("The saved sign-in is damaged"))? };
        plugin::Session::start(net.id(), Some(fields), events).map(Client)
    }

    /// For signing in: knows the server, but no account yet.
    pub fn visitor(net: Net, origin: &str) -> Result<Client> { Client::connect(net, origin, "", tokio::sync::mpsc::unbounded_channel().0) }

    fn full(&self) -> bool { self.0.plugin().full() }
    /// Networks with everything answer in the app's own terms.
    pub async fn call(&self, c: Call) -> Result<Outcome> { if self.full() { self.0.call(c).await } else { Err(ApiError::local("This network can't do that")) } }
    async fn run(&self, c: Call) -> Result<()> { self.call(c).await.map(drop) }
    /// A plugin's own requests, such as its menu entries.
    pub async fn ask(&self, r: Req) -> Result<Answer> { self.0.ask(r).await }
    async fn done(&self, r: Req) -> Result<()> { self.ask(r).await.map(drop) }

    /// Whether this network has something.
    pub fn can(&self, st: &State, c: Can) -> bool {
        st.can.as_ref().or(self.0.plugin().manifest.network.as_ref().map(|n| &n.can)).is_some_and(|l| l.contains(&c))
    }

    async fn page(&self, c: Call, or: Req) -> Result<(Page, bool)> {
        if !self.full() { return self.0.page(or).await }
        match self.call(c).await? { Outcome::Page { messages, users, members, end } => Ok(((messages, users, members), end)), _ => odd() }
    }
    /// `true` with it when there's nothing older.
    pub async fn history(&self, channel: &str, before: Option<&str>, limit: usize) -> Result<(Page, bool)> {
        self.page(Call::History { channel: channel.into(), before: before.map(Into::into), limit }, Req::History { channel: channel.into(), before: before.map(Into::into), limit: limit as u32 }).await
    }
    /// Messages on both sides of one, and that one. Only from full networks.
    pub async fn around(&self, channel: &str, id: &str, limit: usize) -> Result<Page> {
        match self.call(Call::Around { channel: channel.into(), id: id.into(), limit }).await? { Outcome::Page { messages, users, members, .. } => Ok((messages, users, members)), _ => odd() }
    }
    pub async fn search(&self, channel: &str, text: &str) -> Result<Page> {
        self.page(Call::Search { channel: channel.into(), text: text.into() }, Req::Search { channel: channel.into(), text: text.into() }).await.map(|p| p.0)
    }
    pub async fn pins(&self, channel: &str) -> Result<Page> {
        match self.call(Call::Pins { channel: channel.into() }).await? { Outcome::Page { messages, users, members, .. } => Ok((messages, users, members)), _ => odd() }
    }
    /// `None` when it was a command that leaves no message.
    pub async fn send(&self, channel: &str, m: OutMessage) -> Result<(Option<Message>, Option<Answer>)> {
        if self.full() {
            let files = self.0.hold(m.files);
            let ids: Vec<u32> = files.iter().map(|f| f.id).collect();
            let r = self.call(Call::Send { channel: channel.into(), content: m.content, nonce: m.nonce, replies: m.replies, ping_reply: m.ping_reply, files }).await;
            self.0.drop_files(&ids);
            return match r? { Outcome::Sent { message } => Ok((Some(*message), None)), _ => odd() };
        }
        match self.ask(Req::Send { channel: channel.into(), text: m.content, reply_to: m.replies.into_iter().next(), nonce: m.nonce }).await? {
            Answer::Sent { message } => Ok((Some(plugin::message(*message)), None)),
            Answer::Done => Ok((None, None)),
            a => Ok((None, Some(a))),
        }
    }
    pub async fn edit(&self, channel: &str, id: &str, text: &str) -> Result<()> { self.done(Req::Edit { channel: channel.into(), id: id.into(), text: text.into() }).await }
    pub async fn delete(&self, channel: &str, id: &str) -> Result<()> { self.done(Req::Delete { channel: channel.into(), id: id.into() }).await }
    pub async fn react(&self, channel: &str, id: &str, key: &str, add: bool) -> Result<()> { self.done(Req::React { channel: channel.into(), id: id.into(), emoji: key.into(), on: add }).await }
    pub async fn pin(&self, channel: &str, id: &str, on: bool) -> Result<()> { self.run(Call::Pin { channel: channel.into(), id: id.into(), on }).await }
    pub async fn typing(&self, channel: &str) -> Result<()> { self.done(Req::Typing { channel: channel.into() }).await }
    pub async fn ack(&self, channel: &str, id: &str) -> Result<()> { self.done(Req::Read { channel: channel.into(), id: id.into() }).await }
    /// Everything after `id` counts as new again.
    pub async fn unread(&self, channel: &str, id: &str) -> Result<()> { if self.full() { self.run(Call::Unread { channel: channel.into(), id: id.into() }).await } else { self.ack(channel, id).await } }
    /// No answers takes the vote back.
    pub async fn vote(&self, channel: &str, id: &str, answers: &[i64]) -> Result<()> { self.run(Call::Vote { channel: channel.into(), id: id.into(), answers: answers.into() }).await }
    pub async fn create_poll(&self, channel: &str, question: &str, answers: &[String], hours: u32, multi: bool) -> Result<()> {
        self.run(Call::CreatePoll { channel: channel.into(), question: question.into(), answers: answers.into(), hours, multi }).await
    }
    pub async fn thread(&self, channel: &str, id: &str, name: &str) -> Result<()> { self.run(Call::Thread { channel: channel.into(), id: id.into(), name: name.into() }).await }
    pub async fn keep(&self, channel: &str, id: &str) -> Result<()> { self.run(Call::Save { channel: channel.into(), id: id.into() }).await }
    pub async fn report(&self, channel: &str, id: &str, why: &str) -> Result<()> { self.run(Call::Report { channel: channel.into(), id: id.into(), why: why.into() }).await }

    pub async fn open_dm(&self, users: &[Id]) -> Result<Channel> {
        if self.full() { return match self.call(Call::OpenDm { users: users.into() }).await? { Outcome::Channel { channel } => Ok(channel), _ => odd() } }
        match self.ask(Req::Dm { user: users.first().cloned().unwrap_or_default() }).await? { Answer::Open { channel } => Ok(Channel { id: channel, kind: ChannelKind::Dm, ..Default::default() }), _ => odd() }
    }
    pub async fn close_channel(&self, channel: &str) -> Result<()> { self.done(Req::CloseChannel { channel: channel.into() }).await }
    /// `name` or `name#1234`.
    pub async fn add_friend(&self, tag: &str) -> Result<()> {
        let tag: String = tag.trim().trim_start_matches('@').into();
        if self.full() { self.run(Call::AddFriend { tag }).await } else { self.done(Req::Friend { user: String::new(), name: tag, on: true }).await }
    }
    pub async fn accept_friend(&self, user: &str) -> Result<()> { self.run(Call::AcceptFriend { user: user.into() }).await }
    /// Removes a friend, declines or cancels a request.
    pub async fn drop_friend(&self, user: &str) -> Result<()> {
        if self.full() { self.run(Call::DropFriend { user: user.into() }).await } else { self.done(Req::Friend { user: user.into(), name: String::new(), on: false }).await }
    }
    pub async fn block(&self, user: &str, on: bool) -> Result<()> { self.done(Req::Block { user: user.into(), on }).await }

    /// Accepts a bare code or a pasted invite link.
    pub async fn join(&self, invite: &str) -> Result<()> {
        if !self.full() { return self.done(Req::Join { name: invite.trim().into() }).await }
        let code = invite.trim().trim_end_matches('/').rsplit('/').next().unwrap_or_default().split(['?', '#']).next().unwrap_or_default();
        if code.is_empty() { return Err(ApiError::local("Paste an invite link or code")) }
        self.done(Req::Join { name: code.into() }).await
    }
    pub async fn invite(&self, channel: &str) -> Result<String> { match self.call(Call::Invite { channel: channel.into() }).await? { Outcome::Text { text } => Ok(text), _ => odd() } }
    pub async fn create_server(&self, name: &str) -> Result<()> { self.run(Call::CreateServer { name: name.into() }).await }
    pub async fn leave_server(&self, id: &str) -> Result<()> { self.done(Req::LeaveServer { server: id.into() }).await }
    pub async fn rename_server(&self, id: &str, name: &str) -> Result<()> { self.run(Call::RenameServer { server: id.into(), name: name.into() }).await }
    pub async fn create_channel(&self, server: &str, name: &str, voice: bool) -> Result<()> { self.run(Call::CreateChannel { server: server.into(), name: name.into(), voice }).await }
    pub async fn edit_channel(&self, id: &str, name: &str, topic: &str) -> Result<()> {
        if self.full() { self.run(Call::EditChannel { channel: id.into(), name: name.into(), topic: topic.into() }).await } else { self.done(Req::Topic { channel: id.into(), topic: topic.into() }).await }
    }
    pub async fn create_role(&self, server: &str, name: &str) -> Result<()> { self.run(Call::CreateRole { server: server.into(), name: name.into() }).await }
    pub async fn set_roles(&self, server: &str, user: &str, roles: &[Id]) -> Result<()> { self.run(Call::SetRoles { server: server.into(), user: user.into(), roles: roles.into() }).await }
    /// `channel`: for networks where people are thrown out of one channel, not the whole server.
    pub async fn kick(&self, server: &str, channel: &str, user: &str, reason: &str) -> Result<()> { self.done(Req::Kick { server: server.into(), channel: channel.into(), user: user.into(), reason: reason.into() }).await }
    pub async fn ban(&self, server: &str, channel: &str, user: &str, reason: &str) -> Result<()> { self.done(Req::Ban { server: server.into(), channel: channel.into(), user: user.into(), reason: reason.into() }).await }
    pub async fn timeout(&self, server: &str, user: &str, minutes: i64) -> Result<()> { self.run(Call::Timeout { server: server.into(), user: user.into(), minutes }).await }

    /// Asks for the people list. It comes as events, or right here.
    pub async fn focus(&self, server: &str, channel: &str) -> Result<Option<Event>> {
        if !self.full() { return Ok(None) }
        Ok(match self.call(Call::Focus { server: server.into(), channel: channel.into() }).await? { Outcome::People { members, users } => Some(Event::Members { server: server.into(), members, users }), _ => None })
    }
    pub async fn profile(&self, user: &str, server: Option<&str>) -> Result<Profile> {
        if self.full() { return match self.call(Call::Profile { user: user.into(), server: server.map(Into::into) }).await? { Outcome::Profile { profile } => Ok(profile), _ => odd() } }
        match self.ask(Req::Profile { user: user.into() }).await? { Answer::Text { text, .. } => Ok(Profile { bio: text, ..Default::default() }), _ => Ok(Profile::default()) }
    }
    pub async fn set_status(&self, p: Presence, text: &str) -> Result<()> {
        if self.full() { return self.run(Call::Status { presence: p, text: text.into() }).await }
        self.done(Req::Status { presence: match p { Presence::Online => api::Presence::Online, Presence::Idle => api::Presence::Idle, Presence::Focus | Presence::Dnd => api::Presence::Busy, Presence::Offline => api::Presence::Offline }, text: text.into() }).await
    }
    pub async fn set_display_name(&self, name: &str) -> Result<()> { self.done(Req::Nick { name: name.into() }).await }

    /// The grant comes as an event, or right here. `ring` is who to call in a private channel.
    pub async fn voice_join(&self, server: Option<&str>, channel: &str, ring: &[Id], mute: bool, deaf: bool, direct: bool) -> Result<Option<VoiceGrant>> {
        if !self.full() {
            return match self.ask(Req::VoiceJoin { channel: channel.into(), mute, deaf }).await? { Answer::Voice { bitrate } => Ok(Some(VoiceGrant { channel: channel.into(), packets: Some(bitrate), ..Default::default() })), _ => odd() }
        }
        Ok(match self.call(Call::VoiceJoin { server: server.map(Into::into), channel: channel.into(), ring: ring.into(), mute, deaf, direct }).await? { Outcome::Grant { grant } => Some(grant), _ => None })
    }
    /// Something that needs no answer.
    fn mention(&self, c: Call) { if self.full() { let s = self.0.clone(); runtime().spawn(async move { let _ = s.call(c).await; }); } }
    pub fn voice_update(&self, mute: bool, deaf: bool, video: bool, stream: bool) {
        if !self.full() { return self.tell(Req::VoiceUpdate { mute, deaf }) }
        self.mention(Call::VoiceUpdate { mute, deaf, video, stream })
    }
    fn tell(&self, r: Req) { let s = self.0.clone(); runtime().spawn(async move { let _ = s.ask(r).await; }); }
    /// The sound of a call whose plugin carries it: where what others say goes, and what we say.
    pub fn hear(&self, h: Option<plugin::Hear>) { self.0.hear(h) }
    pub fn say(&self, at: u32, last: bool, opus: &[u8]) { self.0.say(at, last, opus) }
    pub fn voice_signal(&self, to: &str, data: Value) { self.mention(Call::VoiceSignal { to: to.into(), data }) }
    pub fn voice_leave(&self) { if !self.full() { self.0.hear(None); return self.tell(Req::VoiceLeave) } self.mention(Call::VoiceLeave) }
    pub async fn stage(&self, server: &str, channel: &str, user: Option<&str>, change: StageChange) -> Result<()> { self.run(Call::Stage { server: server.into(), channel: channel.into(), user: user.map(Into::into), change }).await }
    pub async fn decline_call(&self, channel: &str, me: &str) -> Result<()> { self.run(Call::DeclineCall { channel: channel.into(), me: me.into() }).await }
    /// Other networks end when their connection does.
    pub async fn logout(&self) -> Result<()> { if self.full() { self.run(Call::Logout).await } else { Ok(()) } }

    /// Any API call, signed in as this account. Backs the API console.
    pub async fn raw(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        if !path.starts_with('/') || path.contains("..") { return Err(ApiError::local("Paths start with / and can't contain ..")) }
        match self.call(Call::Raw { method: method.into(), path: path.into(), body }).await? { Outcome::Json { value } => Ok(value), _ => Ok(Value::Null) }
    }
    pub async fn catalogue(&self) -> Result<Vec<catalogue::Endpoint>> { match self.call(Call::Catalogue).await? { Outcome::Text { text } => Ok(catalogue::read(&text)), _ => odd() } }

    // ---- signing in, from a visitor
    pub async fn login(&self, user: &str, password: &str) -> Result<Login> { self.logged(Call::Login { user: user.into(), password: password.into() }).await?.map_or_else(odd, Ok) }
    pub async fn login_code(&self, ticket: &str, code: &str) -> Result<Login> { self.logged(Call::LoginCode { ticket: ticket.into(), code: code.into() }).await?.map_or_else(odd, Ok) }
    /// One poll. `None` means not yet.
    pub async fn logged(&self, c: Call) -> Result<Option<Login>> { match self.call(c).await? { Outcome::Login { login } => Ok(Some(login)), Outcome::NotYet => Ok(None), _ => odd() } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn origins() {
        assert_eq!(normalise_origin("chat.example.com/").unwrap(), "https://chat.example.com");
        assert_eq!(normalise_origin("http://192.168.1.5:8080").unwrap(), "http://192.168.1.5:8080");
        assert!(normalise_origin("http://chat.example.com").is_err());
        assert!(normalise_origin("ftp://x").is_err());
    }
}
