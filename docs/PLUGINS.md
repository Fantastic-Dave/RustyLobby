# Writing a plugin

A plugin is one `.wasm` file that adds a network, such as IRC, or a feature, such as the chat log. People add it in Settings, Plugins. The same file works on Android, Windows and Linux.

Everything the app can talk to is a plugin, Fluxer and Stoat included. The ones that come with it are written with the same kit and run in the same sandbox:

- [`plugins/irc`](../plugins/irc) speaks its protocol over a plain connection: sign-in, channels, private messages, history, menus and commands.
- [`plugins/fluxer`](../plugins/fluxer) and [`plugins/stoat`](../plugins/stoat) are complete networks with voice, video, files and roles, over HTTPS and WebSockets.
- [`plugins/logger`](../plugins/logger) watches messages and keeps files. It's the shorter one to start from.

## The smallest one

This one reminds you five minutes after someone messages you privately, unless you've written something since.

`Cargo.toml`:

```toml
[package]
name = "nudge"
version = "1.0.0"
edition = "2021"

[lib]
crate-type = ["cdylib", "rlib"]

[dependencies]
rl-plugin-kit = { git = "https://github.com/Fantastic-Dave/RustyLobby" }

[profile.release]
opt-level = "s"
lto = true
panic = "abort"
```

`plugin.json`, next to it:

```json
{
  "api": 1,
  "id": "nudge",
  "name": "Nudge",
  "version": "1.0.0",
  "author": "You",
  "about": "Reminds you of private messages you haven't answered.",
  "permissions": { "messages": true, "notify": true }
}
```

`src/lib.rs`:

```rust
use rl_plugin_kit::{host, plugin, Plugin, Seen, SeenKind, Values};

struct Nudge { who: String }

impl Plugin for Nudge {
    fn start(_settings: Values, _account: Option<Values>) -> Self { Nudge { who: String::new() } }

    fn seen(&mut self, what: Seen) {
        if what.kind != SeenKind::New { return }
        // 0 cancels the timer.
        if what.mine { return host::timer(1, 0) }
        if !what.private { return }
        self.who = what.author;
        host::timer(1, 5 * 60 * 1000);
    }

    fn timer(&mut self, _id: u32) { host::notify("Still waiting", &format!("{} wrote to you", self.who)) }
}

plugin!(Nudge, "plugin.json");
```

Build it, then add `target/wasm32-unknown-unknown/release/nudge.wasm` in the app:

```
rustup target add wasm32-unknown-unknown
cargo build --release --target wasm32-unknown-unknown
```

## How it runs

- The app calls the plugin when something happens, one thing at a time, and the plugin asks for things through `host`. It has no clock, files or network of its own.
- A plugin that adds a network runs once for each account, plus once on its own if it also sees messages.
- Settings, and the fields of a sign-in form, are declared in `plugin.json`. The app draws them and passes the values along as text.
- What passes between the two is JSON, apart from the data of connections and voice, which come as plain bytes. All of it is described in [`plugins/api`](../plugins/api/src/lib.rs). Other languages that compile to WebAssembly work too: export `rl_alloc` and `rl_run`, import `rusty_lobby.call` and `rusty_lobby.take`, and put `plugin.json` in a custom section called `rusty-lobby`. The [`plugin!`](../plugins/kit/src/lib.rs) macro shows how.

## Permissions

People see these before a plugin runs, in plain words. Anything else is refused. A new version that asks for more, or any changed file, has to be allowed again.

| In `permissions` | What it allows |
| --- | --- |
| `"connect": ["irc.example.org:6697"]` | Connecting to that server and port |
| `"connect": ["account"]` | Connecting to the server in the account's `server` field, and no other |
| `"web": ["api.example.com", "*.example.net"]` | HTTPS requests and WebSockets to those servers |
| `"web": ["account"]` | The same to the server the person enters, and those it names at the paths in `discover` |
| `"udp": true` | Loose packets (UDP) to and from the servers in `connect`, for voice. Behind a proxy there are none |
| `"voice": true` | Carrying calls: the person's voice while they're in one on this network, already filtered and encoded |
| `"messages": true` | Seeing every message sent or received, on every network |
| `"files": true` | Text files in a folder of its own |
| `"notify": true` | Notifications |

A plugin never gets the sign-ins of another plugin, and can't reach other files, the clipboard or the screen, and the microphone only as described under `voice`. It doesn't learn the device's address on the network either: its connections are made by the app, through whatever proxy or VPN is set.

`messages` together with `connect` or `web` means a plugin could pass on what it reads. The app says so when someone turns it on.

## Limits

| | |
| --- | --- |
| Memory | 96 MB, or 256 MB for a network that is `full` |
| Work for each call | A few seconds, then it's stopped and started again. After five failures in ten minutes it stays off |
| Connections | 4 at a time, and 8 requests |
| Answer to one request | 32 MB |
| Size of the file | 16 MB |
| Remembered with `host::put` | 256 KB |
| Files | 2 GB |

Text given to `host::append` waits in memory and is written together, every 10 minutes unless the plugin asks for something else, to spare the drive.

## Adding a network

Put a `network` part in `plugin.json` with the sign-in form, what the network can do and its `/` commands. Then:

1. `start` gets the filled-in form. Call `host::connect`, and handle `opened`, `data` and `closed`.
2. Tell the app what there is with `host::tell`: `Ev::Online`, `Ev::Server`, `Ev::Channel`, `Ev::Seats`, `Ev::Message` and so on.
3. Answer what people do in `ask`: `Req::Send`, `Req::History`, `Req::Menu` and the rest. Return the answer, or `None` and call `host::answer` later.

Message IDs have to sort by age. `rl_plugin_kit::message_id` makes them from the time.

### Voice

The app does the microphone, the noise filter, Opus, evening out the network's delays and the speakers. A plugin only moves packets, so it needs the `voice` permission and `"voice"` in `can`:

1. Tell the app about channels of the kind `Voice`, and with `Ev::Voice` and `Ev::VoiceGone` who is in them. People's IDs have to be numbers.
2. `Req::VoiceJoin`: join, tell the app with `Ev::Voice` that we're there, and answer `Answer::Voice` with the most bits a second the network takes.
3. `said` gets each piece of the person's voice, 20 ms of Opus. Give what others say to `host::play`.
4. `Req::VoiceUpdate` and `Req::VoiceLeave` say when to go quiet and when it's over. After a lost connection the app joins again by itself once the plugin says `Ev::Online`.

`host::udp` opens a connection of loose packets. Always have another way for voice, because a proxy or a strict network stops those.

### Servers that know people by certificate

`host::connect_as_me` shows the server a certificate that belongs to this account. The app makes it, keeps it encrypted, and never gives it to the plugin. When a server's own certificate isn't vouched for by anyone, `untrusted` is called with its fingerprint. Send `Ev::Trust` and the app asks the person. If they agree, the fingerprint is in the account's `pin` field the next time the plugin starts.

[`plugins/mumble`](../plugins/mumble/src/lib.rs) uses all of this.

### Networks with everything

IRC gets by with the simple types. For roles, polls, stages, uploads and calls, set `"full": true` in `network` and use [`full`](../plugins/api/src/full.rs), the types the app itself works with:

- Send `Ev::World` once signed in, and `Ev::Full` for each change after that.
- Answer `Req::Full` with an `Outcome`. The simple requests, such as `Req::Edit`, come as they do for everyone.
- `web` in the kit has requests, WebSockets, timers and `spawn` as ordinary `async` code.
- Files stay with the app. `Call::Send` names them, and `Body::Form` puts them in a request by number, so large uploads never pass through the plugin.
- For a call, answer with a `VoiceGrant` holding a LiveKit address and token. The app does the rest.
- The person's session is in the account's `token` field, and their own server in `server`, empty for the usual one. A copy with no `token` is only there to sign someone in.
- Set `parallel` if being signed in twice does no harm. Android's background service then runs the plugin while the app is closed.

## Testing

Off WebAssembly, `host` only records what was asked, so ordinary `cargo test` works. `host::test::said()`, `events()` and `written()` give back what the plugin did, and [`plugins/irc/src/tests.rs`](../plugins/irc/src/tests.rs) has examples. `tests/irc.sh` and `tests/mumble.sh` run the compiled plugins in the app's sandbox against real servers.
