//! Rusty Lobby's engine: both networks behind one [`Client`], with no UI or audio in it.

pub mod altcha;
pub mod catalogue;
pub mod fluxer;
pub mod markup;
pub mod model;
pub mod rest;
pub mod settings;
pub mod stoat;
pub mod safety;
pub mod theme;
pub mod vault;

pub use model::*;
pub use rest::{ApiError, Result};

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
}

use Client::{Fluxer as F, Stoat as S};

impl Client {
    pub async fn connect(net: Net, origin: Option<&str>, token: String, events: UnboundedSender<Event>) -> Result<Client> {
        let http = rest::http_client(&rest::tag(&token));
        Ok(match net {
            Net::Fluxer => F(fluxer::Fluxer::start(http.clone(), fluxer::discover(&http, origin).await?, token, events)?),
            Net::Stoat => S(stoat::Stoat::start(http.clone(), stoat::discover(&http, origin).await?, token, events)?),
        })
    }

    pub fn net(&self) -> Net {
        match self { F(_) => Net::Fluxer, S(_) => Net::Stoat }
    }

    /// The most pixels this account's video may have in a call. 0 is no limit.
    pub fn video_limit(&self, me: &str) -> u32 {
        match self { F(_) => 0, S(c) => c.video_limit(me) }
    }

    fn rest(&self) -> &rest::Rest {
        match self { F(c) => &c.rest, S(c) => &c.rest }
    }

    /// Any API call, signed in as this account. Backs the API console.
    pub async fn raw(&self, method: Method, path: &str, body: Option<Value>) -> Result<Value> {
        if !path.starts_with('/') || path.contains("..") {
            return Err(ApiError::local("Paths start with / and can't contain .."));
        }
        self.rest().call(method, path, body).await
    }

    async fn go(&self, m: Method, path: String, body: Option<Value>) -> Result<()> {
        self.rest().call(m, &path, body).await.map(drop)
    }

    /// `sv` path on the network: `/guilds/ID` or `/servers/ID`.
    fn srv(&self, id: &str) -> String {
        match self { F(_) => format!("/guilds/{}", seg(id)), S(_) => format!("/servers/{}", seg(id)) }
    }

    pub async fn history(&self, channel: &str, before: Option<&str>, limit: usize, me: &str) -> Result<Page> {
        match self { F(c) => c.history(channel, before, limit).await, S(c) => c.history(channel, before, limit, me).await }
    }
    pub async fn search(&self, channel: &str, text: &str, me: &str) -> Result<Page> {
        match self { F(c) => c.search(channel, text).await, S(c) => c.search(channel, Some(text), me).await }
    }
    pub async fn pins(&self, channel: &str, me: &str) -> Result<Page> {
        match self { F(c) => c.pins(channel).await, S(c) => c.search(channel, None, me).await }
    }
    pub async fn send(&self, channel: &str, m: OutMessage) -> Result<Message> {
        match self { F(c) => c.send(channel, m).await, S(c) => c.send(channel, m).await }
    }
    pub async fn edit(&self, channel: &str, id: &str, text: &str) -> Result<()> {
        self.go(Method::PATCH, format!("/channels/{}/messages/{}", seg(channel), seg(id)), Some(json!({"content": text}))).await
    }
    pub async fn delete(&self, channel: &str, id: &str) -> Result<()> {
        self.go(Method::DELETE, format!("/channels/{}/messages/{}", seg(channel), seg(id)), None).await
    }
    pub async fn react(&self, channel: &str, id: &str, key: &str, add: bool) -> Result<()> {
        match self {
            F(c) => c.react(channel, id, key, add).await,
            S(_) => self.go(if add { Method::PUT } else { Method::DELETE }, format!("/channels/{}/messages/{}/reactions/{}", seg(channel), seg(id), seg(key)), None).await,
        }
    }
    pub async fn pin(&self, channel: &str, id: &str, on: bool) -> Result<()> {
        match self {
            F(_) => self.go(if on { Method::PUT } else { Method::DELETE }, format!("/channels/{}/pins/{}", seg(channel), seg(id)), None).await,
            S(_) => self.go(if on { Method::POST } else { Method::DELETE }, format!("/channels/{}/messages/{}/pin", seg(channel), seg(id)), None).await,
        }
    }
    pub async fn typing(&self, channel: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::POST, format!("/channels/{}/typing", seg(channel)), None).await,
            S(c) => { c.typing(channel, true); Ok(()) }
        }
    }
    pub async fn ack(&self, channel: &str, id: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::POST, format!("/channels/{}/messages/{}/ack", seg(channel), seg(id)), Some(json!({}))).await,
            S(_) => self.go(Method::PUT, format!("/channels/{}/ack/{}", seg(channel), seg(id)), None).await,
        }
    }
    /// `None` takes the vote back.
    pub async fn vote(&self, channel: &str, id: &str, answers: &[i64]) -> Result<()> {
        match self {
            F(_) => self.go(Method::PUT, format!("/channels/{}/polls/{}/answers/@me", seg(channel), seg(id)), Some(json!({"answer_ids": answers}))).await,
            S(_) => Err(ApiError::local("Stoat has no polls")),
        }
    }
    pub async fn create_poll(&self, channel: &str, question: &str, answers: &[String], hours: u32, multi: bool) -> Result<()> {
        match self {
            F(_) => self.go(Method::POST, format!("/channels/{}/messages", seg(channel)), Some(json!({"poll": {"question": {"text": question}, "answers": answers.iter().map(|a| json!({"poll_media": {"text": a}})).collect::<Vec<_>>(), "duration": hours, "allow_multiselect": multi}}))).await,
            S(_) => Err(ApiError::local("Stoat has no polls")),
        }
    }

    pub async fn open_dm(&self, users: &[Id]) -> Result<Channel> {
        match self { F(c) => c.open_dm(users).await, S(c) => c.open_dm(users).await }
    }
    pub async fn close_channel(&self, channel: &str) -> Result<()> {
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
        }
    }
    pub async fn accept_friend(&self, user: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::PUT, format!("/users/@me/relationships/{}", seg(user)), Some(json!({}))).await,
            S(_) => self.go(Method::PUT, format!("/users/{}/friend", seg(user)), None).await,
        }
    }
    /// Removes a friend, declines or cancels a request.
    pub async fn drop_friend(&self, user: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::DELETE, format!("/users/@me/relationships/{}", seg(user)), None).await,
            S(_) => self.go(Method::DELETE, format!("/users/{}/friend", seg(user)), None).await,
        }
    }
    pub async fn block(&self, user: &str, on: bool) -> Result<()> {
        match self {
            F(_) if on => self.go(Method::PUT, format!("/users/@me/relationships/{}", seg(user)), Some(json!({"type": 2}))).await,
            F(_) => self.drop_friend(user).await,
            S(_) => self.go(if on { Method::PUT } else { Method::DELETE }, format!("/users/{}/block", seg(user)), None).await,
        }
    }

    /// Accepts a bare code or a pasted invite link.
    pub async fn join(&self, invite: &str) -> Result<()> {
        let code = invite.trim().trim_end_matches('/').rsplit('/').next().unwrap_or_default().split(['?', '#']).next().unwrap_or_default();
        if code.is_empty() { return Err(ApiError::local("Paste an invite link or code")) }
        self.go(Method::POST, format!("/invites/{}", seg(code)), None).await
    }
    pub async fn invite(&self, channel: &str) -> Result<String> {
        let v = self.rest().call(Method::POST, &format!("/channels/{}/invites", seg(channel)), Some(json!({}))).await?;
        Ok(match self {
            F(c) => format!("{}/invite/{}", c.inst.web, v["code"].as_str().unwrap_or_default()),
            S(c) => format!("{}/invite/{}", c.inst.app, v["_id"].as_str().unwrap_or_default()),
        })
    }
    pub async fn create_server(&self, name: &str) -> Result<()> {
        self.go(Method::POST, match self { F(_) => "/guilds".into(), S(_) => "/servers/create".into() }, Some(json!({"name": name}))).await
    }
    pub async fn leave_server(&self, id: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::DELETE, format!("/users/@me/guilds/{}", seg(id)), Some(json!({}))).await,
            S(_) => self.go(Method::DELETE, format!("/servers/{}", seg(id)), None).await,
        }
    }
    pub async fn rename_server(&self, id: &str, name: &str) -> Result<()> {
        self.go(Method::PATCH, self.srv(id), Some(json!({"name": name}))).await
    }
    pub async fn create_channel(&self, server: &str, name: &str, voice: bool) -> Result<()> {
        match self {
            F(c) => c.create_channel(server, name, voice).await,
            S(_) => self.go(Method::POST, format!("{}/channels", self.srv(server)), Some(if voice { json!({"type": "Voice", "name": name}) } else { json!({"type": "Text", "name": name}) })).await,
        }
    }
    pub async fn edit_channel(&self, id: &str, name: &str, topic: &str) -> Result<()> {
        let key = match self { F(_) => "topic", S(_) => "description" };
        self.go(Method::PATCH, format!("/channels/{}", seg(id)), Some(json!({"name": name, key: topic}))).await
    }
    pub async fn create_role(&self, server: &str, name: &str) -> Result<()> {
        self.go(Method::POST, format!("{}/roles", self.srv(server)), Some(json!({"name": name}))).await
    }
    pub async fn set_roles(&self, server: &str, user: &str, roles: &[Id]) -> Result<()> {
        self.go(Method::PATCH, format!("{}/members/{}", self.srv(server), seg(user)), Some(json!({"roles": roles}))).await
    }
    pub async fn kick(&self, server: &str, user: &str) -> Result<()> {
        self.go(Method::DELETE, format!("{}/members/{}", self.srv(server), seg(user)), None).await
    }
    pub async fn ban(&self, server: &str, user: &str, reason: &str) -> Result<()> {
        let body = if reason.is_empty() { json!({}) } else { json!({"reason": reason}) };
        self.go(Method::PUT, format!("{}/bans/{}", self.srv(server), seg(user)), Some(body)).await
    }
    pub async fn timeout(&self, server: &str, user: &str, minutes: i64) -> Result<()> {
        let until = (chrono::Utc::now() + chrono::Duration::minutes(minutes)).to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
        let key = match self { F(_) => "communication_disabled_until", S(_) => "timeout" };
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
        }
    }
    pub async fn profile(&self, user: &str, server: Option<&str>) -> Result<Profile> {
        match self { F(c) => c.profile(user, server).await, S(c) => c.profile(user).await }
    }
    pub async fn set_status(&self, p: Presence, text: &str) -> Result<()> {
        match self { F(c) => c.set_status(p, text).await, S(c) => c.set_status(p, text).await }
    }
    pub async fn set_display_name(&self, name: &str) -> Result<()> {
        let key = match self { F(_) => "global_name", S(_) => "display_name" };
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
        match self { F(c) => c.stage(server, channel, user, change).await, S(_) => Ok(()) }
    }
    pub fn voice_leave(&self) {
        if let F(c) = self { c.voice_leave() }
    }
    pub async fn decline_call(&self, channel: &str, me: &str) -> Result<()> {
        match self {
            F(_) => self.go(Method::POST, format!("/channels/{}/call/stop-ringing", seg(channel)), Some(json!({"recipients": [me]}))).await,
            // Stoat only lets people already in the call stop it ringing.
            S(_) => Ok(()),
        }
    }
    pub async fn logout(&self) -> Result<()> {
        self.go(Method::POST, match self { F(_) => "/auth/logout".into(), S(_) => "/auth/session/logout".into() }, None).await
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
