# Roadmap

What Discord's app has and Rusty Lobby doesn't yet, in the order it's planned. What already works is in the [README](../README.md).

Made in January 2027 by going through a list of Discord's features and comparing each with this app's code and with the lists of requests Fluxer and Stoat publish. "On" says where a feature can work:

- **All**: the app does it by itself, so it works on every network, IRC and Mumble included where it makes sense.
- **Fluxer**, **Stoat**: the network has requests for it. Most of them can already be sent by hand from the API console.

Everything here follows the same rules as the rest: written in Rust, few writes to disk, low CPU and memory use, no telemetry, nothing that needs Microsoft Edge.

Ticked ones are done. The first came with 0.6.0.

## 1. Everyday use

The gaps people coming from Discord would notice first.

### Writing

- [x] Keep an unfinished message for each channel, also after a restart. *All*
- [ ] Paste a picture, and drop files on the window. *All, desktop*
- [ ] See a file before it's sent, mark it as a spoiler, and watch the upload's progress. *All*
- [ ] Big uploads in pieces that carry on after a break. *Fluxer*
- [ ] GIF picker. *Fluxer*
- [ ] Sticker picker. *Fluxer*
- [ ] Emoji picker with recently used ones and categories. *All*
- [ ] Voice messages. *All, sent as a sound file where there's nothing better*
- [ ] Polls that last as long as you choose, take several answers, and can be ended early. One answer for a day now. *Fluxer*
- [ ] Count down slow mode, and the characters left. *Fluxer, Stoat*
- [ ] Spell check. *All*
- [ ] Forward a message. *All, as a quote where the network has no forwarding*

### Reading

- [ ] Look at pictures inside the app, with zoom and save. They open in the browser now. *All*
- [ ] Play videos and sounds inside the app. *All*
- [ ] Moving GIFs, emoji, stickers and avatars, with a switch to stop them. They stand still now. *All*
- [ ] Jump to the message a reply, search result or pin belongs to, and back to the newest one. *All*
- [ ] Copy a link to a message, and open such links in the app. *Fluxer, Stoat*
- [ ] See who reacted. *Fluxer, Stoat*
- [ ] Colours in code blocks. *All*
- [ ] Reveal one spoiler with a tap, not the whole message. *All*
- [ ] Pick several messages and delete them together. *Fluxer, Stoat*
- [ ] Ask before showing age-restricted channels. *Fluxer, Stoat*

### Finding things

- [x] Quick switcher (Ctrl+K) for servers, channels and people. *All*
- [x] Keyboard shortcuts, with a list of them. *All, desktop*
- [ ] Search a whole server or everything, by person, date, and what a message has. One channel at a time now. *Fluxer, and Stoat one channel at a time*
- [ ] A page with every mention of you. *Fluxer, and what has arrived since the start elsewhere*
- [ ] The list of messages saved for later. They can be saved now, but not listed. *Fluxer*
- [x] Back and forward. *All*

### Notifications

- [x] All messages, mentions only or nothing, for each server and channel. Kept in the app for now. *All*
- [ ] Use and change the choices made on Fluxer and Stoat themselves, so they're the same everywhere. *Fluxer, Stoat*
- [x] Mute a server or channel for a while or for good. *All*
- [x] Notify for words you choose. *All*
- [x] Quiet hours. *All*
- [x] Hide what the message says. *All*
- [ ] Choose the sound, and vibration on phones. *All*
- [ ] Tap a notification to open that message, and answer from it on Android. *All*
- [ ] Unread count on the app's icon. *All, where the system can show one*

## 2. Calls

- [ ] Push to talk and toggle to talk, with a key that works in other programs. *All, desktop*
- [ ] Push to talk button on phones. *All*
- [ ] Volume for each person, and for everything. *All*
- [ ] How loud you need to be before others hear you, with a live meter. *All*
- [ ] Volume of a shared screen, apart from its owner's voice. *Fluxer, Stoat*
- [ ] Connection quality: delay, lost packets and bit rate, for each person. *All*
- [ ] Adapt camera and screen sharing to a slow connection by itself. *Fluxer, Stoat*
- [ ] Encode and decode video on the graphics card, and newer codecs (H.264, AV1). *Fluxer, Stoat*
- [ ] Pin someone's picture, and follow whoever is talking. *Fluxer, Stoat*
- [ ] Small floating window for a call, and picture-in-picture on Android. *Fluxer, Stoat*
- [ ] Switch to a headset when it's plugged in, without leaving the call. *All*
- [ ] Headset buttons, and calls in Android's own call screen. *All*
- [ ] Turn other programs down while people talk. *All, desktop*
- [ ] Mute, deafen, move and disconnect people as a moderator. Mumble has it. *Fluxer, Stoat*
- [ ] Soundboard. *Fluxer*
- [ ] Sounds when people join and leave, and your own entrance sound on Fluxer. *All*
- [ ] Choose the voice region. *Fluxer*
- [ ] Record a call, with everyone told and asked first. *All*
- [ ] Live captions made on your own device. *All*
- [ ] Compare codes to be sure an encrypted call has nobody in between. *Fluxer, to be looked into*

## 3. Running a server

Creating servers, channels, roles and invites works. Most of what comes after doesn't have a screen.

- [ ] Server settings: icon, banner, description, and deleting or handing over a server. *Fluxer, Stoat; handing over on Fluxer*
- [ ] Role editor: colour, order, what each may do. Roles can be created and given out now. *Fluxer, Stoat*
- [ ] Permissions for each channel. *Fluxer, Stoat*
- [ ] See what a person or role can really do, and hide buttons that wouldn't work. *Fluxer, Stoat*
- [ ] Move channels and categories by dragging. *Fluxer, Stoat*
- [ ] Slow mode, age restriction and person limits for channels. *Fluxer, Stoat where it has them*
- [ ] Add, rename and remove emoji, stickers and sounds. *Fluxer, and emoji on Stoat*
- [ ] List and withdraw invites, with an end date or a number of uses. *Fluxer, and listing and withdrawing on Stoat*
- [ ] List of bans, with unban. *Fluxer, Stoat*
- [ ] Audit log with filters. *Fluxer, Stoat*
- [ ] Any length of time-out. Ten minutes or a day now. *Fluxer, Stoat*
- [ ] Nicknames. *Fluxer, Stoat*
- [ ] Webhooks. *Fluxer, Stoat*
- [ ] Follow announcement channels, and publish to those who follow. *Fluxer*
- [ ] Forums: new posts, tags, sorting and older posts. Reading and answering works. *Fluxer*
- [ ] Threads: list, join, leave, archive. *Fluxer*
- [ ] Find public servers, and look around before joining. *Fluxer*
- [ ] Roles people give themselves. *Fluxer*

## 4. You and your friends

- [ ] Edit your profile: picture, banner, about me, pronouns, colour. *Fluxer, Stoat where it has them*
- [ ] Profile cards with banner, badges, roles, and servers and friends in common. Text only now. *Fluxer, Stoat*
- [ ] A private note about someone. *Fluxer, and kept in the app elsewhere*
- [ ] Create a group, and add and remove people. Groups can be read, renamed and left now. *Fluxer, Stoat*
- [ ] Pin conversations, and sort servers and put them in folders. *All*
- [ ] Emoji and an end time for your status message. *Fluxer*
- [ ] Turn idle by itself. *Fluxer, Stoat*
- [ ] Devices that are signed in, and signing them out. *Fluxer, Stoat*
- [ ] Change password and email, and set up two-step sign-in. *Fluxer, Stoat*
- [ ] Linked accounts. *Fluxer*
- [ ] Who may write to you or add you. *Fluxer*
- [ ] Ask for a copy of your data. *Fluxer*
- [ ] Report people and servers too, with the network's own questions. Messages can be reported now. *Fluxer, Stoat*
- [ ] Keep choices the same on all your devices, if you want that. *Fluxer, Stoat*

## 5. The app itself

- [ ] Say when there's a new version, and update on request. Off unless you agree, as it asks GitHub. *All*
- [ ] Closer rows, and a layout like a classic chat program. *All*
- [ ] Make your own theme, and share it as a file. *All*
- [ ] Follow the system's light or dark setting. *All*
- [ ] Work fully with a screen reader, more contrast, less movement. Buttons have names for screen readers now. *All*
- [ ] Other languages. *All*
- [ ] Change the width of the columns, and remember the window's size and place. *All, desktop*
- [ ] Open a channel or shared screen in a window of its own. *All, desktop*
- [ ] Links that open the app, for invites and messages. *All*
- [ ] Share to the app from other Android apps. *All*
- [ ] Less data on mobile networks: pictures and videos only on Wi-Fi. *All*
- [ ] Downloads with progress, inside the app. *All*
- [ ] Send messages written without a connection once it's back. *All*
- [ ] A page to find out why a connection or call doesn't work, and a log to send along that leaves out anything private. *All*
- [ ] What's new, after an update. *All*
- [ ] Start with everything optional turned off, for when something's broken. *All*
- [ ] A signed Windows setup program, so SmartScreen doesn't warn. Needs a certificate, which costs money.
- [ ] macOS and iOS. Need Apple hardware and a paid developer account.

## 6. Games

- [ ] Show what you're playing. Needs looking into: neither network's list has a request for it, so it may have to go in the status message. *Fluxer, Stoat*
- [ ] Who's talking, on top of a game. Only as a normal window that stays in front. Drawing inside the game, as Discord does, can look like cheating to anti-cheat software.

## Up to the networks

Discord has these, but neither Fluxer nor Stoat publishes a request for them. They can come if that changes.

- Scheduled events, welcome questions, server templates and server statistics
- Slash commands, buttons and forms of bots
- Scheduled messages (possible only while the app is running)
- Inviting people to play or watch something together
- Edit history of a message
- Roles from linked accounts, such as Steam

## Not planned

- **Shops, subscriptions, boosts and gifts.** Paying belongs on the network's own website. What you've bought there keeps working as far as the network allows.
- **Games and websites running inside the app.** On Windows that means Microsoft Edge's WebView, and it would undo much of the protection against account stealers.
- **Keeping messages and pictures on disk.** It wears drives and leaves private conversations behind. The chat log is there for those who want it.
- **Uploading your contacts, telemetry, experiments and sales prompts.**
- **Signing in to Discord.** Its rules forbid other apps from using a normal account, and accounts get closed for it.
