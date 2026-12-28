use super::*;
use tokio::{io::{AsyncReadExt, AsyncWriteExt}, net::TcpListener};

// The route is shared by the whole process, so tests that set it take turns.
static TURN: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[derive(Clone, Copy, PartialEq, Debug)]
enum Speaks { Http, Four, Five }

/// A proxy that writes down who asked for what, and answers as the server itself with what it heard.
async fn proxy(speaks: Speaks, login: Option<(&'static str, &'static str)>) -> (u16, tokio::sync::mpsc::UnboundedReceiver<String>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let tx = tx.clone();
            tokio::spawn(async move {
                let said = match speaks {
                    Speaks::Http => {
                        let mut h = vec![];
                        while !h.ends_with(b"\r\n\r\n") { h.push(s.read_u8().await?); }
                        let h = String::from_utf8(h).unwrap();
                        let want = login.map(|(u, p)| base64::Engine::encode(&base64::engine::general_purpose::STANDARD, format!("{u}:{p}")));
                        if want.is_some_and(|w| !h.contains(&w)) { s.write_all(b"HTTP/1.1 407 No\r\n\r\n").await?; return Ok(()) }
                        s.write_all(b"HTTP/1.1 200 Yes\r\nVia: x\r\n\r\n").await?;
                        h.split(' ').nth(1).unwrap().to_string()
                    }
                    Speaks::Four => {
                        let mut h = [0; 8];
                        s.read_exact(&mut h).await?;
                        let text = |s: Vec<u8>| String::from_utf8(s).unwrap();
                        let mut user = vec![]; loop { let b = s.read_u8().await?; if b == 0 { break } user.push(b) }
                        let port = u16::from_be_bytes([h[2], h[3]]);
                        let at = if h[4..7] == [0, 0, 0] { let mut n = vec![]; loop { let b = s.read_u8().await?; if b == 0 { break } n.push(b) } text(n) } else { format!("{}.{}.{}.{}", h[4], h[5], h[6], h[7]) };
                        s.write_all(&[0, 90, 0, 0, 0, 0, 0, 0]).await?;
                        format!("{}@{at}:{port}", text(user))
                    }
                    Speaks::Five => {
                        let mut h = [0; 2]; s.read_exact(&mut h).await?;
                        let mut m = vec![0; h[1] as usize]; s.read_exact(&mut m).await?;
                        let mut who = String::new();
                        if m.contains(&2) {
                            s.write_all(&[5, 2]).await?;
                            s.read_exact(&mut h).await?; let mut u = vec![0; h[1] as usize]; s.read_exact(&mut u).await?;
                            let mut p = vec![0; s.read_u8().await? as usize]; s.read_exact(&mut p).await?;
                            let ok = login.is_none_or(|(a, b)| a.as_bytes() == u && b.as_bytes() == p);
                            s.write_all(&[1, !ok as u8]).await?;
                            if !ok { return Ok(()) }
                            who = String::from_utf8(u).unwrap();
                        } else if login.is_some() { s.write_all(&[5, 0xff]).await?; return Ok(()) } else { s.write_all(&[5, 0]).await?; }
                        let mut q = [0; 4]; s.read_exact(&mut q).await?;
                        let at = match q[3] { 1 => { let mut a = [0; 4]; s.read_exact(&mut a).await?; IpAddr::from(a).to_string() } 4 => { let mut a = [0; 16]; s.read_exact(&mut a).await?; IpAddr::from(a).to_string() } _ => { let mut a = vec![0; s.read_u8().await? as usize]; s.read_exact(&mut a).await?; String::from_utf8(a).unwrap() } };
                        let port = s.read_u16().await?;
                        s.write_all(&[5, 0, 0, 3, 3, b'a', b'b', b'c', 0, 1]).await?;
                        format!("{who}@{at}:{port}")
                    }
                };
                let _ = tx.send(said);
                let mut b = [0; 4];
                s.read_exact(&mut b).await?;
                s.write_all(&b).await?;
                Ok::<_, io::Error>(())
            });
        }
    });
    (port, rx)
}

fn via(kind: Kind, port: u16, user: &str, pass: &str) -> Route {
    Route { proxy: Some(Proxy { kind, host: "127.0.0.1".into(), port, user: user.into(), pass: pass.into() }), ..Default::default() }
}

async fn echo(mut s: Stream) { s.write_all(b"ping").await.unwrap(); let mut b = [0; 4]; s.read_exact(&mut b).await.unwrap(); assert_eq!(&b, b"ping") }

async fn fails(host: &str) -> String { match connect(host, 443, "a").await { Ok(_) => panic!("connected"), Err(e) => e.to_string() } }

#[tokio::test]
async fn every_kind_of_proxy_is_given_the_name() {
    let _t = TURN.lock().await;
    // `.invalid` can't be looked up, so this only works if the name is left to the proxy.
    for (kind, speaks, want) in [(Kind::Http, Speaks::Http, "chat.invalid:443"), (Kind::Socks4a, Speaks::Four, "@chat.invalid:443"), (Kind::Socks5h, Speaks::Five, "@chat.invalid:443"), (Kind::Tor, Speaks::Five, "rusty-lobby-a@chat.invalid:443")] {
        let (port, mut said) = proxy(speaks, None).await;
        set_route(via(kind, port, "", ""));
        echo(connect("chat.invalid", 443, "a").await.unwrap_or_else(|e| panic!("{kind:?}: {e}"))).await;
        assert_eq!(said.recv().await.unwrap(), want, "{kind:?}");
        assert_eq!(problem(), "");
    }
    for (kind, speaks) in [(Kind::Socks4, Speaks::Four), (Kind::Socks5, Speaks::Five)] {
        let (port, mut said) = proxy(speaks, None).await;
        set_route(via(kind, port, "", ""));
        echo(connect("192.0.2.7", 6697, "a").await.unwrap()).await;
        assert_eq!(said.recv().await.unwrap(), "@192.0.2.7:6697", "{kind:?}");
        assert!(fails("chat.invalid").await.contains("wasn't found"));
    }
    set_route(Route::default());
}

#[tokio::test]
async fn passwords() {
    let _t = TURN.lock().await;
    for (kind, speaks) in [(Kind::Http, Speaks::Http), (Kind::Socks5h, Speaks::Five)] {
        let (port, _said) = proxy(speaks, Some(("dave", "s3cret"))).await;
        set_route(via(kind, port, "dave", "s3cret"));
        echo(connect("a.invalid", 443, "a").await.unwrap()).await;
        set_route(via(kind, port, "dave", "wrong"));
        assert!(fails("a.invalid").await.contains("didn't accept"), "{kind:?}");
        set_route(via(kind, port, "", ""));
        assert!(fails("a.invalid").await.contains("needs a username"), "{kind:?}");
        assert!(problem().contains("needs a username"));
    }
    set_route(Route::default());
    assert!(!format!("{:?}", via(Kind::Http, 1, "u", "hunter2")).contains("hunter2"));
}

#[tokio::test]
async fn never_goes_around_a_proxy_that_is_down() {
    let _t = TURN.lock().await;
    let server = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let at = server.local_addr().unwrap().port();
    let dead = { let l = TcpListener::bind("127.0.0.1:0").await.unwrap(); l.local_addr().unwrap().port() };
    for (kind, ..) in Kind::ALL {
        set_route(via(kind, dead, "", ""));
        assert!(connect("127.0.0.1", at, "a").await.is_err(), "{kind:?}");
    }
    assert!(tokio::time::timeout(Duration::from_millis(300), server.accept()).await.is_err(), "the server was contacted directly");
    set_route(Route { local_direct: true, ..via(Kind::Tor, dead, "", "") });
    assert!(connect("127.0.0.1", at, "a").await.is_ok(), "home addresses may skip it when asked to");
    assert!(fails("example.invalid").await.contains("Tor isn't running"));
    set_route(Route::default());
}

#[tokio::test]
async fn onion_addresses_stay_with_tor() {
    let _t = TURN.lock().await;
    set_route(Route::default());
    assert!(fails("abc.onion").await.contains("only work through Tor"));
    let (port, _s) = proxy(Speaks::Five, None).await;
    set_route(via(Kind::Socks5, port, "", ""));
    assert!(fails("abc.onion").await.contains("only work through Tor"));
    set_route(via(Kind::Tor, port, "", ""));
    echo(connect("abc.onion", 443, "a").await.unwrap()).await;
    set_route(Route::default());
}

#[tokio::test]
async fn a_name_cannot_forge_a_header() {
    let _t = TURN.lock().await;
    let (port, _s) = proxy(Speaks::Http, None).await;
    set_route(via(Kind::Http, port, "", ""));
    assert!(fails("a.invalid HTTP/1.1\r\nX: y").await.contains("isn't a server address"));
    set_route(Route::default());
}

#[tokio::test]
async fn a_missing_interface_stops_everything() {
    let _t = TURN.lock().await;
    set_route(Route { interface: "wg-gone".into(), ..Default::default() });
    for h in ["example.com", "93.184.215.14", "10.0.0.1"] { assert!(fails(h).await.contains("wg-gone isn't connected"), "{h}") }
    set_route(Route::default());
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn sockets_are_tied_to_the_interface() {
    let _t = TURN.lock().await;
    let Some(f) = interfaces().into_iter().find(|f| f.ips.iter().any(|i| i.is_ipv4())) else { return eprintln!("no network here") };
    let ip = *f.ips.iter().find(|i| i.is_ipv4()).unwrap();
    let s = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    faces::bind(&s, &f, false).unwrap();
    assert_eq!(s.device().unwrap().as_deref(), Some(f.name.as_bytes()));
    assert_eq!(s.local_addr().unwrap().as_socket().unwrap().ip(), ip);
}

#[tokio::test]
async fn the_gate_wants_its_password() {
    let _t = TURN.lock().await;
    let (port, mut said) = proxy(Speaks::Five, None).await;
    set_route(via(Kind::Tor, port, "", ""));
    let (at, pass) = gate(&tokio::runtime::Handle::current()).unwrap();
    let to = |pass: &str| Proxy { kind: Kind::Socks5h, host: at.ip().to_string(), port: at.port(), user: "acc-7".into(), pass: pass.into() };
    let go = |p: Proxy| async move { handshake::through(Box::new(TcpStream::connect(at).await.unwrap()), &p, "chat.invalid", 443, None, "x").await };
    assert!(go(to("guess")).await.is_err());
    assert!(go(Proxy { user: String::new(), ..to("") }).await.is_err());
    echo(go(to(&pass)).await.unwrap()).await;
    assert_eq!(said.recv().await.unwrap(), "rusty-lobby-acc-7@chat.invalid:443", "each account keeps its own circuit");
    set_route(Route::default());
}

#[tokio::test]
async fn the_tunnel_carries_a_call_connection() {
    let _t = TURN.lock().await;
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let real = l.local_addr().unwrap();
    let (url, _guard) = tunnel(&format!("ws://{real}/rtc?x=1"), "a").await.unwrap();
    let here = url.strip_prefix("ws://").unwrap().split('/').next().unwrap().to_string();
    assert!(url.ends_with("/rtc?x=1") && here != real.to_string());
    let mut c = TcpStream::connect(&here).await.unwrap();
    c.write_all(format!("GET /rtc HTTP/1.1\r\nHost: {here}\r\n\r\nmore").as_bytes()).await.unwrap();
    let (mut s, _) = l.accept().await.unwrap();
    let mut b = vec![0; 200];
    let mut n = 0;
    while !b[..n].ends_with(b"more") { n += s.read(&mut b[n..]).await.unwrap() }
    assert_eq!(String::from_utf8_lossy(&b[..n]), format!("GET /rtc HTTP/1.1\r\nHost: {real}\r\n\r\nmore"));
}

#[test]
fn proxy_addresses() {
    use system::{from_windows, parse};
    let p = parse("socks5h://da%40ve:p%3Aw@[::1]:9050").unwrap();
    assert_eq!((p.kind, p.host.as_str(), p.port, p.user.as_str(), p.pass.as_str()), (Kind::Socks5h, "::1", 9050, "da@ve", "p:w"));
    assert_eq!(parse("proxy.lan:3128").map(|p| (p.kind, p.port)), Some((Kind::Http, 3128)));
    assert!(parse("ftp://x:1").is_none() && parse("http://:1").is_none());
    assert_eq!(from_windows("http=a:1;https=b:2").map(|p| p.host), Some("b".into()));
    assert_eq!(from_windows("socks=c:3").map(|p| (p.kind, p.port)), Some((Kind::Socks4a, 3)));
}

#[test]
fn name_server_answers() {
    let ok = "HTTP/1.1 200 OK\r\n\r\n4f\r\n{\"Status\":0,\"Answer\":[{\"type\":5,\"data\":\"x.example.\"},{\"type\":1,\"data\":\"192.0.2.1\"}]}\r\n0\r\n";
    assert_eq!(dns::answers(ok.as_bytes()), Some(vec![IpAddr::from([192, 0, 2, 1])]));
    assert_eq!(dns::answers(b"HTTP/1.1 200 OK\r\n\r\n{\"Status\":3}"), Some(vec![]));
    assert_eq!(dns::answers(b"HTTP/1.1 500 No\r\n\r\n{}"), None);
}

#[test]
fn home_addresses() {
    for h in ["localhost", "192.168.1.5", "10.0.0.1", "nas.local", "[::1]", "fe80::1", "fd00::1"] { assert!(is_local(h), "{h}") }
    for h in ["example.com", "8.8.8.8", "172.32.0.1", "2606:4700::1", "local.example.com"] { assert!(!is_local(h), "{h}") }
}

#[tokio::test]
async fn certificates_are_named_when_refused_and_ours_is_shown() {
    use tokio_rustls::{rustls, TlsAcceptor};
    #[allow(deprecated)]
    let p = Arc::new(rustls::crypto::ring::default_provider());
    let kp = rcgen::KeyPair::generate().unwrap();
    let cert = rcgen::CertificateParams::new(vec!["voice.example".into()]).unwrap().self_signed(&kp).unwrap();
    let print = tls::fingerprint(cert.der());
    // Asks for a certificate and takes any, as Mumble servers do.
    #[derive(Debug)]
    struct Any(Arc<rustls::crypto::CryptoProvider>);
    impl rustls::server::danger::ClientCertVerifier for Any {
        fn root_hint_subjects(&self) -> &[rustls::DistinguishedName] { &[] }
        fn client_auth_mandatory(&self) -> bool { false }
        fn verify_client_cert(&self, _: &rustls_pki_types::CertificateDer<'_>, _: &[rustls_pki_types::CertificateDer<'_>], _: rustls_pki_types::UnixTime) -> Result<rustls::server::danger::ClientCertVerified, rustls::Error> { Ok(rustls::server::danger::ClientCertVerified::assertion()) }
        fn verify_tls12_signature(&self, m: &[u8], c: &rustls_pki_types::CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> { rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms) }
        fn verify_tls13_signature(&self, m: &[u8], c: &rustls_pki_types::CertificateDer<'_>, d: &rustls::DigitallySignedStruct) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> { rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms) }
        fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> { self.0.signature_verification_algorithms.supported_schemes() }
    }
    let conf = rustls::ServerConfig::builder_with_provider(p.clone()).with_safe_default_protocol_versions().unwrap().with_client_cert_verifier(Arc::new(Any(p.clone()))).with_single_cert(vec![cert.der().clone()], rustls_pki_types::PrivatePkcs8KeyDer::from(kp.serialize_der()).into()).unwrap();
    let acceptor = TlsAcceptor::from(Arc::new(conf));
    let go = |pin: Option<String>, me: Option<tls::Identity>| {
        let acceptor = acceptor.clone();
        async move {
            let (a, b) = tokio::io::duplex(64 << 10);
            let server = tokio::spawn(async move { let s = acceptor.accept(b).await.ok()?; Some(s.get_ref().1.peer_certificates().map(|c| tls::fingerprint(&c[0]))) });
            let r = tls::open(Box::new(a), "voice.example", pin.as_deref(), me.as_ref()).await;
            // Held open until the server is done with it.
            let seen = if r.is_ok() { server.await.unwrap() } else { None };
            (r.map(drop), seen)
        }
    };
    let (r, _) = go(None, None).await;
    let r = r.err().unwrap();
    assert_eq!(r.fingerprint, print);
    assert!(r.why.contains("vouches"), "{}", r.why);
    let (r, _) = go(Some("ab".repeat(32)), None).await;
    let r = r.err().unwrap();
    assert!(r.fingerprint == print && r.why.contains("changed"));
    // Kept as text and read again, it's still the same one.
    let me = tls::Identity::new().unwrap();
    let again = tls::Identity::read(&me.write()).unwrap();
    let (r, first) = go(Some(print.clone()), Some(me)).await;
    assert!(r.is_ok());
    let (r, second) = go(Some(print), Some(again)).await;
    assert!(r.is_ok() && first.as_ref().is_some_and(|f| f.is_some()) && first == second);
    assert!(tls::Identity::read("nonsense").is_none());
}

#[tokio::test]
async fn loose_packets_obey_the_proxy_and_the_interface() {
    let _t = TURN.lock().await;
    let server = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = server.local_addr().unwrap().port();
    let mut b = [0; 9];
    for (kind, ..) in Kind::ALL {
        set_route(via(kind, 1, "", ""));
        assert!(udp("127.0.0.1", at).await.is_err(), "{kind:?}");
    }
    set_route(Route { interface: "wg-gone".into(), ..Default::default() });
    assert!(udp("192.0.2.1", at).await.unwrap_err().to_string().contains("isn't connected"));
    set_route(Route { calls_outside: true, ..via(Kind::Tor, 1, "", "") });
    let c = udp("127.0.0.1", at).await.unwrap();
    c.send(b"hello").await.unwrap();
    let (n, from) = server.recv_from(&mut b).await.unwrap();
    assert_eq!(&b[..n], b"hello");
    server.send_to(b"hi", from).await.unwrap();
    assert_eq!(c.recv(&mut b).await.unwrap(), 2);
    // Someone else can't slip anything in.
    let other = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let _ = other.send_to(b"evil", from).await;
    assert!(tokio::time::timeout(Duration::from_millis(200), c.recv(&mut b)).await.is_err());
    set_route(Route::default());
    if let Some(f) = interfaces().into_iter().find(|f| f.ips.iter().any(|i| i.is_ipv4())) {
        let ip = *f.ips.iter().find(|i| i.is_ipv4()).unwrap();
        set_route(Route { interface: f.name.clone(), ..Default::default() });
        assert_eq!(udp("192.0.2.1", at).await.unwrap().local_addr().unwrap().ip(), ip);
        set_route(Route::default());
    }
}
