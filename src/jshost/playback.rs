//! On-demand, serialized playback. This module only lives in the plugin process.
use super::platform::{local, Route, Update};
use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed},
        mpsc::{self, SyncSender},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use windows::{
    core::{Result as WinResult, HSTRING},
    Foundation::TypedEventHandler,
    Media::{
        Core::MediaSource,
        Playback::{MediaPlayer, MediaPlayerFailedEventArgs},
        SpeechSynthesis::SpeechSynthesizer,
    },
    Storage::Streams::{DataWriter, InMemoryRandomAccessStream},
};

#[derive(serde::Deserialize)]
struct Command {
    op: String,
    #[serde(default)]
    id: u32,
    #[serde(default)]
    source: String,
    #[serde(default, rename = "loop")]
    repeat: bool,
    volume: Option<f64>,
}
enum Job {
    Run(u32, Command),
    End(u32),
    Stop,
}
struct Voice(MediaPlayer, Arc<AtomicBool>);
impl Drop for Voice {
    fn drop(&mut self) {
        let _ = self.0.Close();
    }
}
pub(super) struct Sound {
    tx: Arc<Mutex<Option<SyncSender<Job>>>>,
    quiet: Arc<AtomicBool>,
    count: Arc<AtomicUsize>,
    burst: (Instant, u32),
}
impl Sound {
    pub fn new(quiet: bool) -> Self {
        Self {
            tx: Arc::default(),
            quiet: Arc::new(AtomicBool::new(quiet)),
            count: Arc::default(),
            burst: (Instant::now(), 0),
        }
    }
    pub fn count(&self) -> usize {
        self.count.load(Relaxed)
    }
    pub fn quiet(&mut self, quiet: bool) {
        if quiet == self.quiet.load(Relaxed) {
            return;
        }
        if quiet {
            self.quiet.store(true, Relaxed);
            if let Some(tx) = self.tx.lock().unwrap().take() {
                let _ = tx.try_send(Job::Stop);
            }
        } else {
            // A slow synthesis operation from before muting may still be completing.
            self.tx = Arc::default();
            self.quiet = Arc::new(AtomicBool::new(false));
            self.count = Arc::default();
        }
    }
    pub fn send(&mut self, route: &Route, dir: PathBuf, call: u32, arg: &str) -> Result<(), String> {
        if arg.len() > 4096 {
            return Err("sound command too large".into());
        }
        let cmd: Command = serde_json::from_str(arg).map_err(|_| "invalid sound command")?;
        if self.quiet.load(Relaxed) {
            route.post(Update::Reply(call, Ok(0)));
            return Ok(());
        }
        if matches!(cmd.op.as_str(), "play" | "speak" | "beep") {
            if self.burst.0.elapsed() >= Duration::from_secs(1) {
                self.burst = (Instant::now(), 0)
            }
            if self.burst.1 >= 8 {
                return Err("sound rate limit".into());
            }
            self.burst.1 += 1;
        }
        let mut channel = self.tx.lock().unwrap();
        if channel.is_none() {
            let state = self.tx.clone();
            let (tx, rx) = mpsc::sync_channel(24);
            let (reply, quiet, count, done) = (route.clone(), self.quiet.clone(), self.count.clone(), tx.clone());
            std::thread::Builder::new()
                .name("plugin playback".into())
                .spawn(move || {
                    use windows::Win32::System::WinRT::*;
                    let init = unsafe { RoInitialize(RO_INIT_MULTITHREADED) }.is_ok();
                    let mut players = HashMap::<u32, Voice>::new();
                    loop {
                        // Once idle, let COM and the thread go. Serialize retirement with the next enqueue.
                        let job = if players.is_empty() {
                            match rx.recv_timeout(Duration::from_secs(2)) {
                                Ok(job) => job,
                                Err(_) => {
                                    let mut guard = state.lock().unwrap();
                                    match rx.try_recv() {
                                        Ok(job) => job,
                                        Err(_) => {
                                            *guard = None;
                                            break;
                                        }
                                    }
                                }
                            }
                        } else if let Ok(job) = rx.recv() {
                            job
                        } else {
                            break;
                        };
                        if quiet.load(Relaxed) {
                            if let Job::Run(id, _) = job {
                                reply.post(Update::Reply(id, Ok(0)));
                            }
                            while let Ok(job) = rx.try_recv() {
                                if let Job::Run(id, _) = job {
                                    reply.post(Update::Reply(id, Ok(0)));
                                }
                            }
                            break;
                        }
                        match job {
                            Job::Run(id, cmd) => {
                                let result = apply(&mut players, &dir, id, cmd, &done, &quiet);
                                if !reply.post(Update::Reply(id, result)) {
                                    break;
                                }
                            }
                            Job::End(id) => {
                                players.remove(&id);
                            }
                            Job::Stop => break,
                        }
                        // A completion notification can race a full queue of control commands.
                        players.retain(|_, voice| !voice.1.load(Relaxed));
                        count.store(players.len(), Relaxed);
                    }
                    players.clear();
                    count.store(0, Relaxed);
                    if init {
                        unsafe { RoUninitialize() }
                    }
                })
                .map_err(|e| e.to_string())?;
            *channel = Some(tx);
        }
        channel
            .as_ref()
            .unwrap()
            .try_send(Job::Run(call, cmd))
            .map_err(|_| "sound queue full".into())
    }
}
impl Drop for Sound {
    fn drop(&mut self) {
        self.quiet(true)
    }
}
fn apply(
    players: &mut HashMap<u32, Voice>,
    dir: &Path,
    id: u32,
    c: Command,
    done: &SyncSender<Job>,
    quiet: &AtomicBool,
) -> Result<u32, String> {
    let volume = c.volume.unwrap_or(1.).clamp(0., 1.);
    match c.op.as_str() {
        "stopAll" => players.clear(),
        "stop" => {
            players.remove(&c.id);
        }
        "beep" => {
            use windows::Win32::{System::Diagnostics::Debug::MessageBeep, UI::WindowsAndMessaging::*};
            let tone = match c.source.as_str() {
                "warning" => MB_ICONWARNING,
                "error" => MB_ICONERROR,
                _ => MB_ICONINFORMATION,
            };
            unsafe { MessageBeep(tone) }.map_err(|e| e.to_string())?;
        }
        "play" | "speak" => {
            if players.len() >= 4 {
                return Err("four active sounds per plugin".into());
            }
            let source = if c.op == "speak" {
                if c.source.is_empty() || c.source.chars().count() > 256 {
                    return Err("speech length".into());
                }
                speech(&c.source)
            } else {
                if !super::plain(&c.source) {
                    return Err("invalid sound name".into());
                }
                let mime = match c.source.rsplit('.').next().unwrap_or("").to_ascii_lowercase().as_str() {
                    "wav" => "audio/wav",
                    "mp3" => "audio/mpeg",
                    "ogg" => "audio/ogg",
                    _ => return Err("unsupported format".into()),
                };
                audio(&local(&dir.join(c.source), 4 << 20)?, mime)
            }
            .map_err(|e| e.to_string())?;
            if quiet.load(Relaxed) {
                return Ok(0);
            }
            let voice = start(source, volume, c.repeat, id, done).map_err(|e| e.to_string())?;
            players.insert(id, voice);
            return Ok(id);
        }
        op => {
            let Some(player) = players.get(&c.id) else { return Ok(0) };
            match op {
                "pause" => player.0.Pause(),
                "resume" => player.0.Play(),
                "volume" => player.0.SetVolume(volume),
                _ => return Err("invalid sound operation".into()),
            }
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(0)
}
fn audio(bytes: &[u8], mime: &str) -> WinResult<MediaSource> {
    let stream = InMemoryRandomAccessStream::new()?;
    let writer = DataWriter::CreateDataWriter(&stream)?;
    writer.WriteBytes(bytes)?;
    writer.StoreAsync()?.join()?;
    writer.DetachStream()?;
    stream.Seek(0)?;
    MediaSource::CreateFromStream(&stream, &HSTRING::from(mime))
}
fn speech(text: &str) -> WinResult<MediaSource> {
    let synth = SpeechSynthesizer::new()?;
    let stream = synth.SynthesizeTextToStreamAsync(&HSTRING::from(text))?.join()?;
    MediaSource::CreateFromStream(&stream, &stream.ContentType()?)
}
fn start(src: MediaSource, volume: f64, repeat: bool, id: u32, tx: &SyncSender<Job>) -> WinResult<Voice> {
    let v = Voice(MediaPlayer::new()?, Arc::default());
    let p = &v.0;
    p.CommandManager()?.SetIsEnabled(false)?;
    p.SetAutoPlay(false)?;
    p.SetVolume(volume)?;
    p.SetIsLoopingEnabled(repeat)?;
    let fail = tx.clone();
    let failed = v.1.clone();
    p.MediaFailed(&TypedEventHandler::<MediaPlayer, MediaPlayerFailedEventArgs>::new(
        move |_, _| {
            failed.store(true, Relaxed);
            let _ = fail.try_send(Job::End(id));
            Ok(())
        },
    ))?;
    if !repeat {
        let end = tx.clone();
        let ended = v.1.clone();
        p.MediaEnded(&TypedEventHandler::<MediaPlayer, windows::core::IInspectable>::new(
            move |_, _| {
                ended.store(true, Relaxed);
                let _ = end.try_send(Job::End(id));
                Ok(())
            },
        ))?;
    }
    p.SetSource(&src)?;
    p.Play()?;
    Ok(v)
}
