# Rusty Lobby

Fluxer, Stoat, IRC and Mumble in one client, written in Rust. Each network is a plugin, and others can be added. Android first, with Windows and Linux from the same code.

An independent project, not made or endorsed by Fluxer or Stoat.

**Status: 0.5, a pre-release.** Signing in and messages have been used with real accounts on a real phone. Most of the rest has only been run against stand-in servers, a real LiveKit server, a real IRC server and a real Mumble server.

## Installing

Everything is on the [releases page](https://github.com/Fantastic-Dave/RustyLobby/releases).

- **Android**: `RustyLobby-android-arm64.apk`.
- **Windows 10 and 11**: `RustyLobby-windows-x86_64-setup.exe`. It installs for you alone, without administrator rights, updates an earlier version, and can start the app quietly when you sign in. Uninstall it from Windows' list of apps, and it asks whether to delete your sign-ins and settings too. The zip is the same app without installing. The setup program isn't signed, so SmartScreen may warn about it: compare it with `SHA256SUMS.txt` if you want to be sure.
- **Linux**: unpack `RustyLobby-linux-x86_64.tar.gz` and run `rusty-lobby`.

## What it does

- Several accounts on either network, side by side, including self-hosted servers. All direct messages share one list.
- Fluxer sign-in by approving a code in your browser or on another device, which also covers passkeys and single sign-on, or by password. Authenticator codes work on both networks.
- Messages with formatting, replies, edits, reactions, custom emoji, files, pictures, link previews, pins, search, typing, unread marks and mentions. Polls, threads and saved messages on Fluxer.
- Friends, profiles, roles, invites, kicks, bans and time-outs. Creating servers and channels.
- Voice channels and private calls, with your camera, echo cancellation and muting one person just for you.
- Noise cancelling that runs on your device (see below).
- Push to talk with a key or mouse button that also works while a game is in front, a big button for it on the call screen, and a key to mute and unmute. Or be heard only when you're loud enough, set with a live bar. See [when others hear you](#when-others-hear-you).
- A volume for each person, each shared screen and everyone together, up to twice as loud. It stays as you set it.
- Watching and sharing screens, up to 1440p or 60 fps, with the sound of other programs.
- Fluxer's stages, with raising a hand, invites to speak and the moderator's side of both.
- Fluxer's direct (peer-to-peer) calls. The app asks first, because the others can see your IP address.
- A quick switcher for servers, channels and people (Ctrl+K, or the magnifier above the channel list), and [keyboard shortcuts](#keyboard-shortcuts).
- Mute a server or channel for a while or for good, or hear about every message in it. Words of your own that always notify, quiet hours, and notifications that don't say what was written. This is kept in the app and works on every network.
- Pictures open in the app, with zoom, the next and previous ones, and saving. Paste or drop files to attach them, see them before they go out, cover them as spoilers, and watch the upload.
- Spoilers and covered pictures open one at a time. Jump from an answer, pin or search result to where it was said, read on from there, and go back to the newest. Clicking a notification opens its conversation.
- Unfinished messages stay in their channel, also after a restart.
- Notifications after the window is closed. Android runs a small service for this, and desktops keep an icon near the clock.
- 11 themes in the style of Discord, and 12 seasonal looks that change by date. Settings has a switch to turn them off.
- Plugins, each closed off from the rest of the app (see below).
- Proxies, Tor, and keeping to one network interface such as a VPN (see below).
- An API console with every request in both published APIs (Fluxer's admin-only ones left out), for whatever has no screen of its own yet.

## Plugins

Settings, Plugins. Every network runs in a WebAssembly sandbox of its own: it can't see the sign-ins of the others, open other files, or connect anywhere but its own servers. Fluxer and Stoat are on from the start and can be turned off. Anything else is off until you turn it on, and first says what it wants to do.

- **Fluxer** and **Stoat**: everything listed above.

- **IRC**: Libera.Chat, OFTC, any other network, or your own bouncer. Encrypted by default, with account sign-in (SASL), colours, history, replies and reactions where the server has them, channel lists, topics, bans, `/` commands and people you follow.
- **Mumble**: voice and text on any Mumble server, with your choice of noise filter, the server's channels inside channels, private messages, access tokens, and what admins need: moving, muting, kicking and banning people, and creating channels. The app makes a certificate for each account, which is how the server knows you. It's encrypted with your sign-ins, and the plugin never sees it. If you remove the account, it's gone, and so is a name you registered with it. Not there: whispering, positional sound, and using a certificate from the official app.
- **Chat log**: keeps messages from every network in plain text or JSON files on your device. Read and search them in the app. It writes every ten minutes unless you change that.

TeamSpeak and Ventrilo aren't here, because both are closed: only their makers' own apps are meant to connect. How they talk to their servers isn't published, and TeamSpeak's terms forbid taking its software apart to find out.

Only add others from people you trust. [How to write one](docs/PLUGINS.md).

## Keyboard shortcuts

| Keys | |
|---|---|
| Ctrl+K | Go to a server, channel or person |
| Ctrl+F | Search this channel |
| Alt+Up, Alt+Down | Channel above or below. With Shift, only those with something new |
| Ctrl+Alt+Up, Ctrl+Alt+Down | Server above or below |
| Alt+Left, Alt+Right | Back and forward |
| Up, in an empty box | Edit your last message |
| Ctrl+V | Paste text, or attach a picture or files you copied |
| Ctrl+E, Ctrl+Shift+U | Emoji, attach a file |
| Ctrl+Shift+M, Ctrl+Shift+D | Mute and deafen yourself in a call |
| Ctrl+comma, Ctrl+plus, Ctrl+minus | Settings, text size |
| Ctrl+/ | This list, in the app |

They work while the app is in front. On a phone, hold a server or channel for its menu.

## Proxies, Tor and VPNs

Settings, *Proxy, Tor and VPN*. What you choose covers every network, pictures and plugins, and if it isn't working nothing is sent another way.

- **Proxy**: Tor, SOCKS5, SOCKS4a, SOCKS4, HTTP or HTTPS, with a user name and password if needed. Tor has to be running already: Orbot on a phone, or Tor or Tor Browser on a computer. Each account then gets a route of its own.
- **Network interface**: pick your VPN, and everything stops when it drops, calls included.
- Calls can't go through a proxy, so they're off while one is set. You can allow them outside it, which shows your real IP address. Mumble is the exception: its voice goes through the proxy with everything else, a little less smoothly.
- With only an interface chosen, a call's own server is still looked up through your system's DNS.
- Links open in your browser, which has settings of its own.

## When others hear you

Choose it under Settings, or from the menu in a call. The choice counts on every network, Mumble included.

Keys work on Windows and on Linux with X11 whatever program is in front. The app isn't a keyboard hook: during a call it asks the system about the keys you chose and no others, keeps nothing, and the key still does what it does in the game. Two limits:

- Wayland keeps the keys of other programs to itself, so there the key works only while Rusty Lobby is in front.
- Windows can keep keys from the app while a program that runs as administrator is in front.

## Noise cancelling

Pick one in Settings, or in a call from its menu. *Compare filters on my voice* in Settings records six seconds and plays them back through each one, the way others would hear you. The recording never leaves the app's memory.

| Setting | What it is | Delay added | CPU for each second of sound |
| --- | --- | --- | --- |
| Maximum | Strong, then Light on what's left | 40 ms | 58 ms |
| Strong | [DeepFilterNet 3](https://github.com/Rikorose/DeepFilterNet), rewritten here for one voice at a time | 30 ms | 46 ms |
| Balanced | [DTLN](https://github.com/breizhn/DTLN), rewritten here. It works up to 8 kHz, and what's above follows along | 32 ms | 31 ms |
| Light | [RNNoise](https://github.com/jneem/nnnoiseless) | 10 ms | 6 ms |
| Lively | RNNoise with [weights](https://github.com/GregorR/rnnoise-models) trained to keep laughing and other human sounds | 10 ms | 5 ms |
| Gate | Mutes the pauses and leaves your voice exactly as it is | 40 ms | 7 ms |
| Classic | No AI. Learns the steady background and subtracts it | 10 ms | 1 ms |
| Basic | WebRTC's own filter | none | almost none |

Measured on one core of a cloud server. Two noisy recordings with speech 6 to 7 dB over the noise came out like this, in dB, where more is cleaner:

| | Before | Maximum | Strong | Balanced | Light | Lively |
| --- | --- | --- | --- | --- | --- | --- |
| First noise | 6 | 14 | 15 | 15 | 9 | 8 |
| Second noise | 7 | 18 | 16 | 15 | 17 | 13 |

Maximum also takes 25 dB more than Strong out of the pauses. Gate and Classic aren't in the table because they hardly touch noise under speech. Desktops start with Strong and phones with Light. If a device can't keep up during a call, the app switches to an easier one and says so.

## Not there yet

What's planned, and in which order, is in the [roadmap](docs/ROADMAP.md). Besides that:

- Passkeys inside the app itself. Phones only allow those for a site's own apps, so signing in goes through your browser.
- IRC file transfers (DCC) are left out on purpose, because they show your address to the other person.
- IRC, Mumble and the chat log while the app is swiped away on Android. They stay on while it's only in the background.
- Notifications through Google's push service. That needs a server run by the app's maker.

## Your data

The app talks only to the servers you sign in to and their voice and picture servers. The address check in the connection settings also asks the Tor Project's website, and only when you press it. If you pick a network interface, server names are looked up through Cloudflare or Quad9 over HTTPS on computers. There is no telemetry.

Files are in `~/.config/rusty-lobby` on Linux and `%APPDATA%\rusty-lobby` on Windows, readable only by your user:

- `settings.json`: your choices. No sign-ins.
- `vault.json`: your sign-ins, proxy password and unfinished messages, encrypted with XChaCha20-Poly1305.
- `plugins`: plugins you added, and what they keep. The chat log isn't encrypted.

Unless you turn on the chat log, messages, pictures and logs are kept in memory and never written to disk. The two files are written only when something in them changes, and quick changes are combined into one write.

## Security

- The vault key is kept by the system: Android Keystore, Windows Credential Manager, or the Secret Service (GNOME Keyring, KWallet) on Linux. If there is none, sign-ins last until you close the app unless you set an app password.
- An optional app password (Settings, Security) encrypts the vault with a key made from it by Argon2id. Without the password, a copy of your files is useless.
- On Android 11 and later, *Unlock with fingerprint* wraps the vault key with a key in the phone's secure hardware that works once after each fingerprint, trusted face or screen lock. It isn't only a cover: without it, nothing on the phone can read the sign-ins. The app covers itself again after a minute away, or whenever you choose, and keeps its picture out of the recent apps list. The background service gets the vault key in memory while you're unlocked, so notifications keep coming.
- On Windows, any program running as you can ask Credential Manager for the key, so set an app password if account stealers worry you.
- Links that hide their real address, imitate a known site or use look-alike letters are flagged before they open. So are files that can run code.
- Hidden and text-reversing characters are removed from names and file names.
- Most Mumble servers make their own certificate. The app shows you its fingerprint the first time, accepts only that one from then on, and warns you if it changes.
- A plugin that carries voice only gets your microphone while you're in a call on its network, and never the raw sound of anything else.
- Sign-ins are only sent over HTTPS, and never follow a redirect to another site.
- No client can protect you from malware that is already running as you while the app is unlocked. If you think that has happened, sign out everywhere from a clean device and change your password.

## Building

Any push to `main` builds all three on GitHub Actions. Pushing a tag such as `v0.2.0` also publishes a pre-release.

Locally: `rustup target add wasm32-unknown-unknown` for the included plugins, then `cargo run --release -p rusty-lobby`. Linux needs clang 21 or later in `CC` and `CXX`, because WebRTC does.

To sign Android builds with your own key, so updates install over each other, add the secrets `ANDROID_KEYSTORE_BASE64` (or `ANDROID_KEY`) and `ANDROID_KEYSTORE_PASSWORD`. `ANDROID_KEY_ALIAS` is only needed if the keystore holds more than one key.

## Layout

| Folder | What's in it |
| --- | --- |
| `crates/core` | The plugin sandbox, one client for every network, themes, formatting and settings |
| `crates/net` | Every connection: proxies, Tor, interfaces |
| `plugins` | Fluxer, Stoat, IRC, Mumble, the chat log, and the kit to write others |
| `crates/voice` | Calls, camera and screen sharing, over LiveKit, directly, or through a plugin |
| `crates/denoise` | Noise cancelling |
| `crates/app` | The interface (Slint) and app logic |
| `android` | The small Java part Android requires for permissions, cameras, screen capture and the background service |
| `packaging` | The Windows setup program |
| `vendor/webrtc-sys` | LiveKit's WebRTC bindings with small changes, listed in its `CHANGED.md` |
| `tests/mock` | Stand-in Fluxer and Stoat servers for trying the app offline |

## Licence

MIT. The interface uses [Slint](https://slint.dev) under its royalty-free licence. The networks in `crates/denoise/model` are DeepFilterNet's and DTLN's, both under MIT, and one of the rnnoise-models, whose author says they aren't subject to copyright. `vendor/webrtc-sys` is LiveKit's, under Apache-2.0.
