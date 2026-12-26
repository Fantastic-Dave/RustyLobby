//! The sound of every other program on Linux, through PulseAudio or PipeWire's stand-in for it.
//!
//! Each program is recorded on its own and mixed here. Recording the speakers as a whole would send
//! the call back into itself.

use livekit::webrtc::{audio_frame::AudioFrame, audio_source::native::NativeAudioSource};
use pulseaudio::{protocol::{self as p, Command, Prop}, Client, RecordStream};
use std::{collections::{HashMap, VecDeque}, io::BufReader, os::unix::net::UnixStream, sync::{atomic::{AtomicBool, Ordering}, Arc, Mutex}, time::Duration};

type Res<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// 10 ms of 48 kHz stereo.
const CHUNK: usize = 960;

/// A second connection, for the one question the library's client can't ask.
struct Lister {
    sock: BufReader<UnixStream>,
    version: u16,
}

impl Lister {
    fn new() -> Res<Self> {
        let s = UnixStream::connect(pulseaudio::socket_path_from_env().ok_or("no sound server")?)?;
        s.set_read_timeout(Some(Duration::from_secs(2)))?;
        let mut sock = BufReader::new(s);
        let cookie = pulseaudio::cookie_path_from_env().and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
        p::write_command_message(sock.get_mut(), 0, &Command::Auth(p::AuthParams { version: p::MAX_VERSION, supports_shm: false, supports_memfd: false, cookie }), p::MAX_VERSION)?;
        let (_, a) = p::read_reply_message::<p::AuthReply>(&mut sock, p::MAX_VERSION)?;
        let version = a.version.min(p::MAX_VERSION);
        let mut props = p::Props::new();
        props.set(Prop::ApplicationName, c"Rusty Lobby");
        p::write_command_message(sock.get_mut(), 1, &Command::SetClientName(props), version)?;
        p::read_reply_message::<p::SetClientNameReply>(&mut sock, version)?;
        Ok(Lister { sock, version })
    }

    /// Program streams that are playing now and aren't ours, with the output each one plays on.
    fn others(&mut self) -> Res<Vec<(u32, u32)>> {
        p::write_command_message(self.sock.get_mut(), 2, &Command::GetSinkInputInfoList, self.version)?;
        let (_, l) = p::read_reply_message::<p::SinkInputInfoList>(&mut self.sock, self.version)?;
        let me = std::process::id().to_string();
        let mine = |i: &p::SinkInputInfo| i.props.get(Prop::ApplicationProcessId).is_some_and(|v| v.strip_suffix(b"\0").unwrap_or(v) == me.as_bytes());
        Ok(l.iter().filter(|i| !mine(i) && !i.corked).map(|i| (i.index, i.sink_index)).collect())
    }
}

/// What one program has played and hasn't been sent yet.
type Queue = Arc<Mutex<VecDeque<i16>>>;

pub async fn capture(out: NativeAudioSource, stop: Arc<AtomicBool>) -> Res<()> {
    let client = Client::from_env(c"Rusty Lobby")?;
    let mut list = tokio::task::spawn_blocking(Lister::new).await??;
    let mut on: HashMap<u32, (RecordStream, Queue)> = HashMap::new();
    let mut tick = tokio::time::interval(Duration::from_millis(10));
    let mut n = 0u32;
    while !stop.load(Ordering::Relaxed) {
        tick.tick().await;
        // Programs come and go. Asking once a second is cheap and also notices moves to another output.
        if n % 100 == 0 {
            let now;
            (list, now) = tokio::task::spawn_blocking(move || { let r = list.others(); (list, r) }).await?;
            let now = now?;
            on.retain(|i, _| now.iter().any(|n| n.0 == *i));
            for (i, sink) in now {
                if on.contains_key(&i) { continue }
                match record(&client, i, sink).await {
                    Ok(s) => { on.insert(i, s); }
                    Err(e) => log::warn!("sound of program {i}: {e}"),
                }
            }
        }
        n = n.wrapping_add(1);
        let mut mix = [0i32; CHUNK];
        for (_, q) in on.values() {
            let mut q = q.lock().unwrap();
            // A little is kept back so uneven delivery doesn't crackle.
            if q.len() < CHUNK { continue }
            for (m, s) in mix.iter_mut().zip(q.drain(..CHUNK)) { *m += s as i32 }
        }
        if mix.iter().all(|m| *m == 0) { continue }
        let data: Vec<i16> = mix.iter().map(|m| (*m).clamp(i16::MIN as i32, i16::MAX as i32) as i16).collect();
        let _ = out.capture_frame(&AudioFrame { data: data.into(), sample_rate: 48_000, num_channels: 2, samples_per_channel: 480 }).await;
    }
    Ok(())
}

async fn record(client: &Client, input: u32, sink: u32) -> Res<(RecordStream, Queue)> {
    let from = client.sink_info(sink).await?.monitor_source_index;
    let q: Queue = Default::default();
    let w = q.clone();
    let params = p::RecordStreamParams {
        source_index: from,
        direct_on_input_index: Some(input),
        sample_spec: p::SampleSpec { format: p::SampleFormat::S16Le, channels: 2, sample_rate: 48_000 },
        channel_map: p::ChannelMap::stereo(),
        buffer_attr: p::stream::BufferAttr { fragment_size: CHUNK as u32 * 4, ..Default::default() },
        cvolume: Some(p::ChannelVolume::norm(2)),
        flags: p::stream::StreamFlags { no_move: false, adjust_latency: true, ..Default::default() },
        ..Default::default()
    };
    let s = client.create_record_stream(params, move |b: &[u8]| {
        let mut q = w.lock().unwrap();
        q.extend(b.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
        // Never more than a fifth of a second behind.
        let extra = q.len().saturating_sub(CHUNK * 20);
        q.drain(..extra);
    }).await?;
    Ok((s, q))
}
