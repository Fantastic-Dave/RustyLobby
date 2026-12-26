# Rusty Lobby

Fluxer and Stoat in one client, written in Rust. Android first, with Windows and Linux from the same code.

An independent project, not made or endorsed by Fluxer or Stoat.

**Status: 0.2, untested.** It has been run against stand-in servers that follow both networks' published protocols and a real LiveKit server. It has not yet been used with real accounts or on a real phone.

## What it does

- Several accounts on either network, side by side, including self-hosted servers. All direct messages share one list.
- Fluxer sign-in by approving a code in your browser or on another device, which also covers passkeys and single sign-on, or by password. Authenticator codes work on both networks.
- Messages with formatting, replies, edits, reactions, custom emoji, files, pictures, link previews, pins, search, typing, unread marks and mentions. Polls, threads and saved messages on Fluxer.
- Friends, profiles, roles, invites, kicks, bans and time-outs. Creating servers and channels.
- Voice channels and private calls, with your camera, echo cancellation and muting one person just for you.
- Noise cancelling that runs on your device (see below).
- Watching and sharing screens, up to 1440p or 60 fps, with the sound of other programs.
- Fluxer's stages, with raising a hand, invites to speak and the moderator's side of both.
- Fluxer's direct (peer-to-peer) calls. The app asks first, because the others can see your IP address.
- Notifications after the window is closed. Android runs a small service for this, and desktops keep an icon near the clock.
- 11 themes in the style of Discord, and 12 seasonal looks that change by date. Settings has a switch to turn them off.
- An API console with every request in both published APIs (Fluxer's admin-only ones left out), for whatever has no screen of its own yet.

## Noise cancelling

| Setting | What it is | Delay added | CPU for each second of sound |
| --- | --- | --- | --- |
| Strong | [DeepFilterNet 3](https://github.com/Rikorose/DeepFilterNet), rewritten here for one voice at a time | 30 ms | 43 ms |
| Light | [RNNoise](https://github.com/jneem/nnnoiseless) | 10 ms | 6 ms |
| Basic | WebRTC's own filter | none | almost none |

Measured on one core of a cloud server. On a recording with speech at 6 dB over noise, Light reached 15 dB and Strong 20 dB. Desktops start with Strong and phones with Light. If a device can't keep up with Strong during a call, the app switches to Light and says so.

## Not there yet

- Passkeys inside the app itself. Phones only allow those for a site's own apps, so signing in goes through your browser.
- Notifications through Google's push service. That needs a server run by the app's maker.

## Your data

The app talks only to the servers you sign in to and their voice and picture servers. There is no telemetry.

Files are in `~/.config/rusty-lobby` on Linux and `%APPDATA%\rusty-lobby` on Windows, readable only by your user:

- `settings.json`: your choices. No sign-ins.
- `vault.json`: your sign-ins, encrypted with XChaCha20-Poly1305.

Messages, pictures and logs are kept in memory and never written to disk. The two files are written only when something in them changes, and quick changes are combined into one write.

## Security

- The vault key is kept by the system: Android Keystore, Windows Credential Manager, or the Secret Service (GNOME Keyring, KWallet) on Linux. If there is none, sign-ins last until you close the app unless you set an app password.
- An optional app password (Settings, Security) encrypts the vault with a key made from it by Argon2id. Without the password, a copy of your files is useless.
- On Windows, any program running as you can ask Credential Manager for the key, so set an app password if account stealers worry you.
- Links that hide their real address, imitate a known site or use look-alike letters are flagged before they open. So are files that can run code.
- Hidden and text-reversing characters are removed from names and file names.
- Sign-ins are only sent over HTTPS, and never follow a redirect to another site.
- No client can protect you from malware that is already running as you while the app is unlocked. If you think that has happened, sign out everywhere from a clean device and change your password.

## Building

Any push to `main` builds all three on GitHub Actions. Pushing a tag such as `v0.2.0` also publishes a pre-release.

Locally: `cargo run --release -p rusty-lobby`. Linux needs clang 21 or later in `CC` and `CXX`, because WebRTC does.

To sign Android builds with your own key, so updates install over each other, add the secrets `ANDROID_KEYSTORE_BASE64`, `ANDROID_KEYSTORE_PASSWORD` and `ANDROID_KEY_ALIAS`.

## Layout

| Folder | What's in it |
| --- | --- |
| `crates/core` | Both networks behind one client, plus themes, formatting and settings |
| `crates/voice` | Calls, camera and screen sharing, over LiveKit or directly |
| `crates/denoise` | Noise cancelling |
| `crates/app` | The interface (Slint) and app logic |
| `android` | The small Java part Android requires for permissions, cameras, screen capture and the background service |
| `vendor/webrtc-sys` | LiveKit's WebRTC bindings with small changes, listed in its `CHANGED.md` |
| `tests/mock` | Stand-in Fluxer and Stoat servers for trying the app offline |

## Licence

MIT. The interface uses [Slint](https://slint.dev) under its royalty-free licence. The network in `crates/denoise/model` is DeepFilterNet's, under MIT, and `vendor/webrtc-sys` is LiveKit's, under Apache-2.0.
