//! Rusty Lobby's engine: both networks behind one [`Client`], with no UI or audio in it.

pub mod altcha;
pub mod catalogue;
pub mod fluxer;
pub mod markup;
pub mod model;
pub mod plugin;
pub mod rest;
pub mod settings;
pub mod stoat;
pub mod safety;
pub mod theme;
pub mod vault;

pub use model::*;
pub use rest::{ApiError, Result};
pub use rl_net as net;

use reqwest::Method;
use rest::seg;
use serde_json::{json, Value};
use tokio::sync::mpsc::UnboundedSender;

static RT: std::sync::OnceLock<tokio::runtime::Handle> = std::sync::OnceLock::new();

/// Where background work runs. The app says so once, before anything else here.
pub fn use_runtime(h: tokio::runtime::Handle) { let _ = RT.set(h); }

pub(crate) fn runtime() -> &'static tokio::runtime::Handle {
    RT.get_or_init(|| tokio::runtime::Handle::try_current().expect("use_runtime comes first"))
}

/// The time now, as both networks write it.
pub(crate) fn iso_now() -> String { chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true) }

#[derive(Clone, Debug, PartialEq)]
pub enum Login {
    Done { token: String },
    /// A second factor is on. Ask for the code and call `login_code`.
    NeedsCode { ticket: String },
    /// Fluxer emailed a link because this address is new. Poll until it's opened.
    CheckEmail { ticket: String },
}

#[derive(Clone, Debug)]
pub struct FilePart {
    pub name: String,
    pub mime: String,
    pub data: Vec<u8>,
}

#[derive(Clone, Debug, Default)]
pub struct OutMessage {
    pub content: String,
    pub nonce: String,
    pub replies: Vec<Id>,
    pub ping_reply: bool,
    pub files: Vec<FilePart>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Profile {
    pub bio: String,
    pub pronouns: String,
    pub banner: Option<String>,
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

#[derive(Clone)]
pub enum Client {
    Fluxer(fluxer::Fluxer),
    Stoat(stoat::Stoat),
    Plugin(plugin::Session),
}

use plugin::api::{Answer, Can, Req};
use Client::{Fluxer as F, Plugin as P, Stoat as S};

fn no<T>() -> Result<T> { Err(ApiError::local("This network can't do that")) }

impl Client {
    pub async fn connect(net: Net, origin: Option<&str>, token: String, events: UnboundedSender<Event>) -> Result<Client> {
        if let Net::Plugin(id) = net { return plugin::Session::start(id, Some(&token), events).map(P) }
        let http = rest::http_client(&rest::tag(&token));
        Ok(match net {
            Net::Plugin(_) => return no(),
            Net::Fluxer => F(fluxer::Fluxer::start(http.clone(), fluxer::discover(&http, origin).await?, token, events)?),
            Net::Stoat => S(stoat::Stoat::start(http.clone(), stoat::discover(&http, origin).await?, token, events)?),
        })
    }

    pub fn net(&self) -> Net {
        match self { F(_) => Net::Fluxer, S(_) => Net::Stoat, P(s) => Net::plugin(&s.plugin().manifest.id) }
    }

    /// The most pixels this account's video may have in a call. 0 is no limit.
    pub fn video_limit(&self, me: &str) -> u32 {
        match self { F(_) | P(_) => 0, S(c) => c.video_limit(me) }
    }

    fn rest(&self) -> Result<&rest::Rest> {
        match self { F(c) => Ok(&c.rest), S(c) => Ok(&c.rest), P(_) => no() }
    }

    /// Any API call, signed in as this account. Backs the API console.
    pub async fn raw(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        if !path.starts_with('/') || path.contains("..") {
            return Err(ApiError::local("Paths start with / and can't contain .."));
        }
        self.rest()?.call(method, path, body).await
    }

    async fn go(&self, m: Method, path: String, body: Option<Value>) -> Result<()> {
        self.rest()?.call(m, &path, body).await.map(drop)
    }

    /// `sv` path on the network: `/guilds/ID` or `/servers/ID`.
    fn srv(&self, id: &str) -> String {
        match self { F(_) => format!("/guilds/{}", seg(id)), S(_) | P(_) => format!("/servers/{}", seg(id)) }
    }

    /// `true` with it when there's nothing older.
    pub async fn history(&self, channel: &str, before: Option<&str>, limit: usize, me: &str) -> Result<(Page, bool)> {
        let p = match self { F(c) => c.history(channel, before, limit).await, S(c) => c.history(channel, before, limit, me).await, P(s) => return s.page(Req::History { channel: channel.into(), before: before.map(Into::into), limit: limit as u32 }).await }?;
        let end = p.0.len() < limit;
        Ok((p, end))
    }
    pub async fn search(&self, channel: &str, text: &str, me: &str) -> Result<Page> {
        match self { F(c) => c.search(channel, text).await, S(c) => c.search(channel, Some(text), me).await, P(s) => s.page(Req::Search { channel: channel.into(), text: text.into() }).await.map(|p| p.0) }
    }
    pub async fn pins(&self, channel: &str, me: &str) -> Result<Page> {
        match self { F(c) => c.pins(channel).await, S(c) => c.search(channel, None, me).await, P(_) => no() }
    }
    /// `None` when it was a command that leaves no message.
    pub async fn send(&self, channel: &str, m: OutMessage) -> Result<(Option<Message>, Option<Answer>)> {
        Ok((Some(match self {
            F(c) => c.send(channel, m).await?,
            S(c) => c.send(channel, m).await?,
            P(s) => return match s.ask(Req::Send { channel: channel.into(), text: m.content, reply_to: m.replies.into_iter().next(), nonce: m.nonce }).await? {
                Answer::Sent { message } => Ok((Some(plugin::message(*message)), None)),
                Answer::Done => Ok((None, None)),
                a => Ok((None, Some(a))),
            },
        }), None))
    }
    /// A plugin's own requests, such as its menu entries.
    pub async fn ask(&self, r: Req) -> Result<Answer> { match self { P(s) => s.ask(r).await, _ => no() } }
    async fn done(&self, r: Req) -> Result<()> { self.ask(r).await.map(drop) }
    /// Whether this network has something. The two built in have everything in the list.
    pub fn can(&self, st: &State, c: Can) -> bool {
        match self { P(s) => st.can.as_ref().or(s.plugin().manifest.network.as_ref().map(|n| &n.can)).is_some_and(|l| l.contains(&c)), _ => true }
    }
    pub async fn edit(&self, channel: &str, id: &str, text: &str) -> Result<()> {
        if let P(_) = self { return self.done(Req::Edit { channel: channel.into(), id: id.into(), text: text.into() }).await }
        self.go(Method::PATCH, format!("/channels/{}/messages/{}", seg(channel), seg(id)), Some(json!({"content": text}))).await
    }
    pub async fn delete(&self, channel: &str, id: &str) -> Result<()> {
        if let P(_) = self { return self.done(Req::Delete { channel: channel.into(), id: id.into() }).await }
        self.go(Method::DELETE, format!("/channels/{}/messages/{}", seg(channel), seg(id)), None).await
    }
    pub async fn react(&self, channel: &str, id: &str, key: &str, add: bool) -> Result<()> {
        match self {
            F(c) => c.react(channel, id, key, add).await,
            S(_) => self.go(if add { Method::PUT } else { Method::DELETE }, format!("/channels/{}/messages/{}/reactions/{}", seg(channel), seg(id), seg(key)), None).await,
            P(_) => self.done(Req::React { channel: channel.into(), id: id.into(), emoji: key.into(), on: add }).await,
        }
    }
    pub async fn pin(&self, channel: &str, id: &str, on: bool) -> Result<()> {
        match self {
            F(_) => self.go(if on { Method::PUT } else { Method::DELETE }, format!("/channels/{}/pins/{}", seg(channel), seg(id)), None).await,
            S(_) => self.go(if on { Method::POST } else { Method::DELETE }, format!("/channels/{}/messages/{}/pin", seg(channel), seg(id)), None).await,
            P(_) => no(),
        }
    }
    pub async fn typing(&self, channel: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::POST, format!("/channels/{}/typing", seg(channel)), None).await,
            S(c) => { c.typing(channel, true); Ok(()) }
            P(_) => self.done(Req::Typing { channel: channel.into() }).await,
        }
    }
    pub async fn ack(&self, channel: &str, id: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::POST, format!("/channels/{}/messages/{}/ack", seg(channel), seg(id)), Some(json!({}))).await,
            S(_) => self.go(Method::PUT, format!("/channels/{}/ack/{}", seg(channel), seg(id)), None).await,
            P(_) => self.done(Req::Read { channel: channel.into(), id: id.into() }).await,
        }
    }
    /// `None` takes the vote back.
    pub async fn vote(&self, channel: &str, id: &str, answers: &[i64]) -> Result<()> {
        match self {
            F(_) => self.go(Method::PUT, format!("/channels/{}/polls/{}/answers/@me", seg(channel), seg(id)), Some(json!({"answer_ids": answers}))).await,
            _ => Err(ApiError::local("This network has no polls")),
        }
    }
    pub async fn create_poll(&self, channel: &str, question: &str, answers: &[String], hours: u32, multi: bool) -> Result<()> {
        match self {
            F(_) => self.go(Method::POST, format!("/channels/{}/messages", seg(channel)), Some(json!({"poll": {"question": {"text": question}, "answers": answers.iter().map(|a| json!({"poll_media": {"text": a}})).collect::<Vec<_>>(), "duration": hours, "allow_multiselect": multi}}))).await,
            _ => Err(ApiError::local("This network has no polls")),
        }
    }

    pub async fn open_dm(&self, users: &[Id]) -> Result<Channel> {
        match self { F(c) => c.open_dm(users).await, S(c) => c.open_dm(users).await, P(_) => match self.ask(Req::Dm { user: users.first().cloned().unwrap_or_default() }).await? { Answer::Open { channel } => Ok(Channel { id: channel, ..Default::default() }), _ => no() } }
    }
    pub async fn close_channel(&self, channel: &str) -> Result<()> {
        if let P(_) = self { return self.done(Req::CloseChannel { channel: channel.into() }).await }
        self.go(Method::DELETE, format!("/channels/{}", seg(channel)), None).await
    }
    /// `name` or `name#1234`.
    pub async fn add_friend(&self, tag: &str) -> Result<()> {
        let tag = tag.trim().trim_start_matches('@');
        match self {
            F(_) => {
                let body = match tag.split_once('#') { Some((n, d)) => json!({"username": n, "discriminator": d}), None => json!({"username": tag}) };
                self.go(Method::POST, "/users/@me/relationships".into(), Some(body)).await
            }
            S(_) => self.go(Method::POST, "/users/friend".into(), Some(json!({"username": tag}))).await,
            P(_) => self.done(Req::Friend { user: String::new(), name: tag.into(), on: true }).await,
        }
    }
    pub async fn accept_friend(&self, user: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::PUT, format!("/users/@me/relationships/{}", seg(user)), Some(json!({}))).await,
            S(_) => self.go(Method::PUT, format!("/users/{}/friend", seg(user)), None).await,
            P(_) => no(),
        }
    }
    /// Removes a friend, declines or cancels a request.
    pub async fn drop_friend(&self, user: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::DELETE, format!("/users/@me/relationships/{}", seg(user)), None).await,
            S(_) => self.go(Method::DELETE, format!("/users/{}/friend", seg(user)), None).await,
            P(_) => self.done(Req::Friend { user: user.into(), name: String::new(), on: false }).await,
        }
    }
    pub async fn block(&self, user: &str, on: bool) -> Result<()> {
        match self {
            F(_) if on => self.go(Method::PUT, format!("/users/@me/relationships/{}", seg(user)), Some(json!({"type": 2}))).await,
            F(_) => self.drop_friend(user).await,
            S(_) => self.go(if on { Method::PUT } else { Method::DELETE }, format!("/users/{}/block", seg(user)), None).await,
            P(_) => self.done(Req::Block { user: user.into(), on }).await,
        }
    }

    /// Accepts a bare code or a pasted invite link.
    pub async fn join(&self, invite: &str) -> Result<()> {
        if let P(_) = self { return self.done(Req::Join { name: invite.trim().into() }).await }
        let code = invite.trim().trim_end_matches('/').rsplit('/').next().unwrap_or_default().split(['?', '#']).next().unwrap_or_default();
        if code.is_empty() { return Err(ApiError::local("Paste an invite link or code")) }
        self.go(Method::POST, format!("/invites/{}", seg(code)), None).await
    }
    pub async fn invite(&self, channel: &str) -> Result<String> {
        let v = self.rest()?.call(Method::POST, &format!("/channels/{}/invites", seg(channel)), Some(json!({}))).await?;
        Ok(match self {
            F(c) => format!("{}/invite/{}", c.inst.web, v["code"].as_str().unwrap_or_default()),
            S(c) => format!("{}/invite/{}", c.inst.app, v["_id"].as_str().unwrap_or_default()),
            P(_) => return no(),
        })
    }
    pub async fn create_server(&self, name: &str) -> Result<()> {
        self.go(Method::POST, match self { F(_) => "/guilds".into(), S(_) => "/servers/create".into(), P(_) => return no() }, Some(json!({"name": name}))).await
    }
    pub async fn leave_server(&self, id: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::DELETE, format!("/users/@me/guilds/{}", seg(id)), Some(json!({}))).await,
            S(_) => self.go(Method::DELETE, format!("/servers/{}", seg(id)), None).await,
            P(_) => self.done(Req::LeaveServer { server: id.into() }).await,
        }
    }
    pub async fn rename_server(&self, id: &str, name: &str) -> Result<()> {
        self.go(Method::PATCH, self.srv(id), Some(json!({"name": name}))).await
    }
    pub async fn create_channel(&self, server: &str, name: &str, voice: bool) -> Result<()> {
        match self {
            F(c) => c.create_channel(server, name, voice).await,
            S(_) => self.go(Method::POST, format!("{}/channels", self.srv(server)), Some(if voice { json!({"type": "Voice", "name": name}) } else { json!({"type": "Text", "name": name}) })).await,
            P(_) => no(),
        }
    }
    pub async fn edit_channel(&self, id: &str, name: &str, topic: &str) -> Result<()> {
        let key = match self { F(_) => "topic", S(_) => "description", P(_) => return self.done(Req::Topic { channel: id.into(), topic: topic.into() }).await };
        self.go(Method::PATCH, format!("/channels/{}", seg(id)), Some(json!({"name": name, key: topic}))).await
    }
    pub async fn create_role(&self, server: &str, name: &str) -> Result<()> {
        self.go(Method::POST, format!("{}/roles", self.srv(server)), Some(json!({"name": name}))).await
    }
    pub async fn set_roles(&self, server: &str, user: &str, roles: &[Id]) -> Result<()> {
        self.go(Method::PATCH, format!("{}/members/{}", self.srv(server), seg(user)), Some(json!({"roles": roles}))).await
    }
    /// `channel`: for networks where people are thrown out of one channel, not the whole server.
    pub async fn kick(&self, server: &str, channel: &str, user: &str, reason: &str) -> Result<()> {
        if let P(_) = self { return self.done(Req::Kick { server: server.into(), channel: channel.into(), user: user.into(), reason: reason.into() }).await }
        self.go(Method::DELETE, format!("{}/members/{}", self.srv(server), seg(user)), None).await
    }
    pub async fn ban(&self, server: &str, channel: &str, user: &str, reason: &str) -> Result<()> {
        if let P(_) = self { return self.done(Req::Ban { server: server.into(), channel: channel.into(), user: user.into(), reason: reason.into() }).await }
        let body = if reason.is_empty() { json!({}) } else { json!({"reason": reason}) };
        self.go(Method::PUT, format!("{}/bans/{}", self.srv(server), seg(user)), Some(body)).await
    }
    pub async fn timeout(&self, server: &str, user: &str, minutes: i64) -> Result<()> {
        let until = (chrono::Utc::now() + chrono::Duration::minutes(minutes)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let key = match self { F(_) => "communication_disabled_until", S(_) | P(_) => "timeout" };
        self.go(Method::PATCH, format!("{}/members/{}", self.srv(server), seg(user)), Some(json!({key: until}))).await
    }

    /// Asks for the people list. Fluxer answers with events, Stoat right here.
    pub async fn focus(&self, server: &str, channel: &str) -> Result<Option<Event>> {
        match self {
            F(c) => { c.focus(server, channel); Ok(None) }
            S(c) => {
                c.focus(server);
                let (members, users) = c.members(server).await?;
                Ok(Some(Event::Members { server: server.into(), members, users }))
            }
            P(_) => Ok(None),
        }
    }
    pub async fn profile(&self, user: &str, server: Option<&str>) -> Result<Profile> {
        match self { F(c) => c.profile(user, server).await, S(c) => c.profile(user).await, P(s) => match s.ask(Req::Profile { user: user.into() }).await? { Answer::Text { text, .. } => Ok(Profile { bio: text, ..Default::default() }), _ => Ok(Default::default()) } }
    }
    pub async fn set_status(&self, p: Presence, text: &str) -> Result<()> {
        match self { F(c) => c.set_status(p, text).await, S(c) => c.set_status(p, text).await,
            P(_) => self.done(Req::Status { presence: match p { Presence::Online => plugin::api::Presence::Online, Presence::Idle => plugin::api::Presence::Idle, Presence::Focus | Presence::Dnd => plugin::api::Presence::Busy, Presence::Offline => plugin::api::Presence::Offline }, text: text.into() }).await }
    }
    pub async fn set_display_name(&self, name: &str) -> Result<()> {
        let key = match self { F(_) => "global_name", S(_) => "display_name", P(_) => return self.done(Req::Nick { name: name.into() }).await };
        self.go(Method::PATCH, "/users/@me".into(), Some(json!({key: name}))).await
    }

    /// Fluxer sends the grant as an event, Stoat returns it. `ring` is who to call in a private channel.
    pub async fn voice_join(&self, server: Option<&str>, channel: &str, ring: &[Id], mute: bool, deaf: bool, direct: bool) -> Result<Option<VoiceGrant>> {
        match self {
            F(c) => {
                c.voice_join(server, channel, mute, deaf, direct);
                if server.is_none() && !ring.is_empty() {
                    self.go(Method::POST, format!("/channels/{}/call/ring", seg(channel)), Some(json!({"recipients": ring}))).await?;
                }
                Ok(None)
            }
            S(c) => c.voice_join(channel, ring).await.map(Some),
            P(_) => no(),
        }
    }
    /// Stoat reads mute and sharing from the media server, so only Fluxer is told.
    pub fn voice_update(&self, mute: bool, deaf: bool, video: bool, stream: bool) {
        if let F(c) = self { c.voice_update(mute, deaf, video, stream) }
    }
    pub fn voice_signal(&self, to: &str, data: serde_json::Value) {
        if let F(c) = self { c.voice_signal(to, data) }
    }
    /// Only Fluxer has stages.
    pub async fn stage(&self, server: &str, channel: &str, user: Option<&str>, change: fluxer::StageChange) -> Result<()> {
        match self { F(c) => c.stage(server, channel, user, change).await, _ => Ok(()) }
    }
    pub fn voice_leave(&self) {
        if let F(c) = self { c.voice_leave() }
    }
    pub async fn decline_call(&self, channel: &str, me: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::POST, format!("/channels/{}/call/stop-ringing", seg(channel)), Some(json!({"recipients": [me]}))).await,
            // Stoat only lets people already in the call stop it ringing.
            _ => Ok(()),
        }
    }
    pub async fn logout(&self) -> Result<()> {
        // Its connection closes when the last copy of the client goes.
        if let P(_) = self { return Ok(()) }
        self.go(Method::POST, match self { F(_) => "/auth/logout".into(), _ => "/auth/session/logout".into() }, None).await
    }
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
