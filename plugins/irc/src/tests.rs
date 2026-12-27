use super::{host::test::*, *};

fn irc(more: &[(&str, &str)]) -> Irc {
    let mut a: Values = [("server", "irc.example.com"), ("nick", "dave"), ("tls", "1")].map(|(k, v)| (k.to_string(), v.to_string())).into();
    for (k, v) in more { a.insert(k.to_string(), v.to_string()); }
    let s: Values = [("joins", "In small channels"), ("quit", "bye"), ("ctcp", "1")].map(|(k, v)| (k.to_string(), v.to_string())).into();
    let mut i = Irc::start(s, Some(a));
    i.opened(1);
    i
}
fn hears(i: &mut Irc, l: &str) { i.data(1, format!("{l}\r\n").into_bytes()) }
/// Connected to a modern server, in #rust with two others.
fn joined(caps: &str) -> Irc {
    let mut i = irc(&[]);
    hears(&mut i, &format!(":s CAP * LS :{caps}"));
    if !caps.is_empty() { hears(&mut i, &format!(":s CAP * ACK :{caps}")); hears(&mut i, ":s CAP * LIST :x") }
    for l in [":s 001 dave :Welcome", ":s 005 dave CHANTYPES=# PREFIX=(qaohv)~&@%+ NETWORK=Test MONITOR=100 CASEMAPPING=ascii :are supported", ":s 376 dave :End", ":dave!d@h JOIN #Rust", ":s 353 dave = #rust :@Mira +jo dave", ":s 366 dave #rust :End"] { hears(&mut i, l) }
    said();
    i
}

#[test]
fn lines() {
    let l = wire::parse("@time=2026-12-27T18:16:00.5Z;+x=a\\sb\\:c :dave!u@h PRIVMSG #a  :hi  there ").unwrap();
    assert_eq!((l.nick.as_str(), l.host.as_str(), l.cmd.as_str(), l.last()), ("dave", "u@h", "PRIVMSG", "hi  there "));
    assert_eq!((l.tag("+x"), l.args.len()), (Some("a b;c"), 2));
    assert_eq!(wire::when(l.tag("time").unwrap()), Some(1_798_395_360_500));
    assert_eq!(wire::stamp(1_798_395_360_500), "2026-12-27T18:16:00.500Z");
    assert_eq!(wire::parse("PING x").unwrap().args, ["x"]);
    for bad in ["", ":", ":x", "@", "@a", "   "] { let _ = wire::parse(bad); }
    assert_eq!(wire::text(b"caf\xe9"), "café");
    assert_eq!(wire::fold("A[]\\~", "rfc1459"), "a{}|^");
    let long = "word ".repeat(200) + &"é".repeat(300);
    let p = wire::split(&long, 400);
    assert!(p.iter().all(|x| x.len() <= 400) && p.concat().replace(' ', "").len() == long.replace(' ', "").len());
}

#[test]
fn looks_are_read_and_written() {
    let (t, s) = looks::read("a\x02b\x0304,12red\x0f 5\x0399x\x03\x031234");
    assert_eq!(t, "abred 5x34");
    assert_eq!((s[1].bold, s[2].colour.as_deref()), (true, Some("#ff0000")));
    assert_eq!(looks::write("**a** 2 * 3 * 4 `**x**` *b* snake_case"), "\x02a\x02 2 * 3 * 4 \x11**x**\x11 \x1db\x1d snake_case");
    assert_eq!(looks::read(&looks::write("**bold** *both*")).0, "bold both");
}

#[test]
fn scram_matches_the_standard_example() {
    // RFC 7677, section 3.
    let (mut s, name) = sasl::choose("PLAIN,SCRAM-SHA-256", "user", "pencil", "rOprNGfwEbeRWgbNEkqO".into());
    assert_eq!(name, "SCRAM-SHA-256");
    let b = |s: &str| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, s);
    assert_eq!(s.step("+").unwrap(), b"n,,n=user,r=rOprNGfwEbeRWgbNEkqO");
    let last = s.step(&b("r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,s=W22ZaJ0SNY7soEsUEjb6gQ==,i=4096")).unwrap();
    assert_eq!(String::from_utf8(last).unwrap(), "c=biws,r=rOprNGfwEbeRWgbNEkqO%hvYDpWUa2RaTCAfuxFIlj)hNlF$k0,p=dHzbZapWIk4jUhN+Ute9ytag9zjfMHgsqmmiz7AndVQ=");
    assert!(s.step(&b("v=6rriTRBi23WpRR/wtup+mMhUZUn/dB5nLTJRsjl95G4=")).is_ok());
    let (mut s, _) = sasl::choose("SCRAM-SHA-256", "u", "p", "abc".into());
    s.step("+").unwrap();
    assert!(s.step(&b("r=evil,s=AAAA,i=4096")).is_err(), "someone else's sign-in replayed");
}

#[test]
fn signs_in_before_joining() {
    let mut i = irc(&[("password", "pw"), ("login", "davey"), ("channels", "#a, #b key")]);
    assert_eq!(written(), ["CAP LS 302", "NICK dave", "USER dave 0 * :dave"]);
    hears(&mut i, ":s CAP * LS * :server-time batch");
    hears(&mut i, ":s CAP * LS :sasl=PLAIN,EXTERNAL");
    assert_eq!(written(), ["CAP REQ :server-time batch sasl", "CAP LIST"]);
    hears(&mut i, ":s CAP * ACK :server-time batch sasl"); hears(&mut i, ":s CAP * LIST :sasl");
    assert_eq!(written(), ["AUTHENTICATE PLAIN"]);
    hears(&mut i, "AUTHENTICATE +");
    assert_eq!(written(), ["AUTHENTICATE ZGF2ZXkAZGF2ZXkAcHc="]);
    hears(&mut i, ":s 903 dave :ok");
    assert_eq!(written(), ["CAP END"]);
    hears(&mut i, ":s 001 dave :hi"); hears(&mut i, ":s 376 dave :end");
    assert_eq!(written(), ["JOIN #b,#a key"]);
}

#[test]
fn a_wrong_password_stops_instead_of_retrying() {
    let mut i = irc(&[("password", "no")]);
    hears(&mut i, ":s CAP * LS :sasl"); hears(&mut i, ":s CAP * ACK :sasl"); hears(&mut i, ":s CAP * LIST :sasl"); said();
    hears(&mut i, ":s 904 dave :failed");
    let s = said();
    assert!(s.iter().any(|o| matches!(o, Op::Tell { events } if events.iter().any(|e| matches!(e, Ev::SignedOut { .. })))));
    assert!(!s.iter().any(|o| matches!(o, Op::Timer { id: T_AGAIN, ms } if *ms > 0)));
    // Without TLS and SASL the password stays here.
    let mut i = irc(&[("password", "secret1"), ("tls", "")]);
    hears(&mut i, ":s CAP * LS :"); hears(&mut i, ":s 001 dave :hi"); hears(&mut i, ":s 376 dave :end");
    assert!(!written().iter().any(|l| l.contains("secret1")));
}

#[test]
fn people_and_ranks() {
    let mut i = joined("");
    let seats = &i.chans["#rust"].seats;
    assert_eq!(seats.len(), 3);
    hears(&mut i, ":Mira!m@h MODE #rust +o-v jo jo");
    let ev = events();
    assert!(ev.iter().any(|e| matches!(e, Ev::Seat { seat, .. } if seat.group == "Operators")));
    hears(&mut i, ":jo!j@h NICK joanna");
    hears(&mut i, ":joanna!j@h PRIVMSG #rust :hi");
    let id = i.who("joanna");
    assert!(events().iter().any(|e| matches!(e, Ev::Message { message } if message.author == id)), "the same person under a new name");
    hears(&mut i, ":joanna!j@h QUIT :gone");
    assert!(events().iter().any(|e| matches!(e, Ev::SeatGone { user, .. } if *user == id)));
    hears(&mut i, ":Mira!m@h KICK #rust dave :out");
    assert!(events().iter().any(|e| matches!(e, Ev::Toast { text } if text == "Mira kicked you from #rust: out")));
}

#[test]
fn messages_mentions_and_private_ones() {
    let mut i = joined("");
    hears(&mut i, ":jo!j@h PRIVMSG #rust :Dave: look"); hears(&mut i, ":jo!j@h PRIVMSG #rust :davenport"); hears(&mut i, ":jo!j@h PRIVMSG dave :psst");
    let m: Vec<Message> = events().into_iter().filter_map(|e| if let Ev::Message { message } = e { Some(*message) } else { None }).collect();
    assert_eq!(m.iter().map(|m| m.mentions_me).collect::<Vec<_>>(), [true, false, false]);
    assert!(m[2].channel.starts_with("dm-"));
    assert!(m[0].id < m[1].id && m[1].id < m[2].id && m[0].id.len() == 18);
    i.asked(5, Req::Block { user: m[2].author.clone(), on: true });
    said();
    hears(&mut i, ":jo!j@h PRIVMSG dave :still there?");
    assert!(events().is_empty(), "ignored people say nothing");
}

#[test]
fn sending_with_and_without_echo() {
    let mut i = joined("");
    let send = |i: &mut Irc, t: &str| i.asked(9, Req::Send { channel: "#rust".into(), text: t.into(), reply_to: None, nonce: "n1".into() });
    let Some(Ok(Answer::Sent { message })) = send(&mut i, "hello") else { panic!() };
    assert_eq!((message.text.as_str(), message.nonce.as_deref()), ("hello", Some("n1")));
    assert_eq!(written(), ["PRIVMSG #Rust :hello"]);
    let mut i = joined("echo-message message-tags labeled-response batch");
    assert!(send(&mut i, "hello").is_none());
    let w = written();
    let label = w[0].strip_prefix("@label=").unwrap().split(' ').next().unwrap().to_string();
    hears(&mut i, &format!("@label={label};msgid=abc :dave!d@h PRIVMSG #rust :hello"));
    assert!(said().iter().any(|o| matches!(o, Op::Answer { id: 9, ok: Some(Answer::Sent { message }), .. } if message.nonce.as_deref() == Some("n1"))));
    // A line break can't smuggle in a command.
    send(&mut i, "a\nQUIT :x\r\nb");
    let all = written();
    assert_eq!(all.len(), 3, "{all:?}");
    assert!(all.iter().all(|l| l.contains("PRIVMSG #Rust :")), "{all:?}");
    i.command(None, "#rust", "/topic a\r\nQUIT");
    assert!(written().iter().all(|l| l.starts_with("TOPIC")));
}

#[test]
fn a_blocked_message_says_why() {
    let mut i = joined("echo-message");
    i.asked(4, Req::Send { channel: "#rust".into(), text: "x".into(), reply_to: None, nonce: String::new() });
    said();
    hears(&mut i, ":s 404 dave #rust :Cannot send to channel");
    assert!(said().iter().any(|o| matches!(o, Op::Answer { id: 4, err: Some(e), .. } if e.contains("can't talk in #rust"))));
}

#[test]
fn reactions_replies_and_deleting() {
    let mut i = joined("message-tags draft/message-redaction echo-message");
    hears(&mut i, "@msgid=m1 :jo!j@h PRIVMSG #rust :nice");
    let id = events().into_iter().find_map(|e| if let Ev::Message { message } = e { Some(message.id) } else { None }).unwrap();
    i.asked(1, Req::React { channel: "#rust".into(), id: id.clone(), emoji: "👍".into(), on: true });
    assert_eq!(written(), ["@+draft/react=👍;+draft/reply=m1 TAGMSG #Rust"]);
    hears(&mut i, "@+draft/react=🎉;+draft/reply=m1 :Mira!m@h TAGMSG #rust");
    assert!(events().iter().any(|e| matches!(e, Ev::React { id: x, emoji, on: true, .. } if *x == id && emoji == "🎉")));
    i.asked(2, Req::Send { channel: "#rust".into(), text: "thanks".into(), reply_to: Some(id.clone()), nonce: String::new() });
    assert_eq!(written(), ["@+draft/reply=m1 PRIVMSG #Rust :jo: thanks"]);
    hears(&mut i, ":Mira!m@h REDACT #rust m1 :spam");
    assert!(events().iter().any(|e| matches!(e, Ev::Delete { id: x, .. } if *x == id)));
}

#[test]
fn history_comes_in_order_and_only_once() {
    let mut i = joined("batch server-time draft/chathistory message-tags");
    hears(&mut i, "@time=2026-12-27T12:00:05Z;msgid=c :jo!j@h PRIVMSG #rust :three");
    said();
    assert!(i.asked(7, Req::History { channel: "#rust".into(), before: None, limit: 50 }).is_none());
    for l in [":s BATCH +1 chathistory #Rust", "@batch=1;time=2026-12-27T12:00:01Z;msgid=a :jo!j@h PRIVMSG #rust :one", "@batch=1;time=2026-12-27T12:00:03Z;msgid=b :gone!g@h PRIVMSG #rust :two", "@batch=1;time=2026-12-27T12:00:05Z;msgid=c :jo!j@h PRIVMSG #rust :three", ":s BATCH -1"] { hears(&mut i, l) }
    let s = said();
    let p = s.iter().find_map(|o| if let Op::Answer { id: 7, ok: Some(Answer::Page { messages, users, .. }), .. } = o { Some((messages, users)) } else { None }).unwrap();
    assert_eq!(p.0.iter().filter(|m| !m.system).map(|m| m.text.as_str()).collect::<Vec<_>>(), ["one", "two", "three"]);
    assert_eq!(p.1.len(), 2, "people who have left are named too");
    assert!(!s.iter().any(|o| matches!(o, Op::Tell { events } if events.iter().any(|e| matches!(e, Ev::Message { .. })))), "old messages aren't news");
}

#[test]
fn commands_answer_whoever_asked() {
    let mut i = joined("");
    assert!(i.command(Some(3), "#rust", "/whois jo").is_none());
    for l in [":s 311 dave jo j h * :Jo Doe", ":s 330 dave jo joacc :is logged in as", ":s 318 dave jo :End"] { hears(&mut i, l) }
    assert!(said().iter().any(|o| matches!(o, Op::Answer { id: 3, ok: Some(Answer::Text { text, .. }), .. } if text.contains("Jo Doe") && text.contains("joacc"))));
    i.command(Some(4), "#rust", "/list game");
    for l in [":s 322 dave #small 3 :x", ":s 322 dave #big 900 :games", ":s 323 dave :End"] { hears(&mut i, l) }
    assert!(said().iter().any(|o| matches!(o, Op::Answer { id: 4, ok: Some(Answer::Pick { items, .. }), .. } if items[0].values["name"] == "#big")));
    i.command(Some(5), "#rust", "/join #closed");
    hears(&mut i, ":s 473 dave #closed :no");
    assert!(said().iter().any(|o| matches!(o, Op::Answer { id: 5, err: Some(e), .. } if e.contains("invitation"))));
    i.command(None, "#rust", "/op jo Mira"); i.command(None, "#rust", "/ban jo");
    assert_eq!(written(), ["MODE #Rust +oo jo Mira", "MODE #Rust +b jo!*@*"]);
    let Some(Ok(Answer::Toast { text })) = i.command(Some(6), "#rust", "/msg NickServ IDENTIFY hunter2") else { panic!() };
    assert!(!text.contains("hunter2") && !i.chans.values().any(|c| c.log.iter().any(|k| k.msg.text.contains("hunter2"))));
    assert!(matches!(i.command(None, "#rust", "/nonsense"), Some(Err(_))));
}

#[test]
fn moves_to_tls_when_the_server_insists() {
    let mut i = irc(&[("tls", ""), ("port", "6667")]);
    said();
    hears(&mut i, ":s CAP * LS :sts=port=6697,duration=1000 server-time");
    let s = said();
    assert!(s.iter().any(|o| matches!(o, Op::Connect { port: 6697, tls: true, .. })));
    assert!(s.iter().any(|o| matches!(o, Op::SaveAccount { fields } if fields["tls"] == "1")));
}

#[test]
fn comes_back_by_itself() {
    let mut i = joined("");
    i.closed(1, "gone".into());
    assert!(said().iter().any(|o| matches!(o, Op::Timer { id: T_AGAIN, ms: 3000 })));
    i.timer(T_AGAIN);
    i.opened(1);
    written();
    for l in [":s CAP * LS :", ":s 001 dave :hi", ":s 376 dave :end"] { hears(&mut i, l) }
    assert!(written().contains(&"JOIN #Rust".to_string()));
}

#[test]
fn nobody_can_make_it_flood_or_crash() {
    let mut i = joined("message-tags");
    for _ in 0..100 { hears(&mut i, ":x!y@z PRIVMSG dave :\x01VERSION\x01") }
    assert!(written().len() <= 6 && i.queue_len() <= 10);
    hears(&mut i, ":x!y@z PRIVMSG dave :\x01DCC SEND a 1 2 3\x01");
    assert!(!written().iter().any(|l| l.contains("DCC")));
    // Every command with too few parameters, in every state.
    for caps in ["", "message-tags batch server-time draft/chathistory extended-join"] {
        let mut i = joined(caps);
        for c in ["PRIVMSG", "NOTICE", "TAGMSG", "JOIN", "PART", "KICK", "QUIT", "NICK", "TOPIC", "MODE", "INVITE", "AWAY", "ACCOUNT", "CHGHOST", "SETNAME", "REDACT", "MARKREAD", "RENAME", "FAIL", "BATCH", "CAP", "AUTHENTICATE", "ERROR", "WALLOPS", "PING"] {
            for a in ["", " ", " :", " x", " #rust", " #rust x", " dave :\x01", " #rust :\x03", " - + *"] { hears(&mut i, &format!("{c}{a}")); hears(&mut i, &format!(":jo!j@h {c}{a}")); }
        }
        for n in 1..1000 { if n == 465 || n == 464 { continue } hears(&mut i, &format!(":s {n:03}")); hears(&mut i, &format!(":s {n:03} dave")); hears(&mut i, &format!(":s {n:03} dave #rust :x")); }
    }
}
