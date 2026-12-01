//! Microphone recording for push-to-talk (ADR 0010).
//!
//! A connected headset's microphone is preferred over the Windows default
//! input device (see `input_candidates`); `KJ_PREFER_HEADSET=0` turns that
//! off. If the chosen device fails before any audio arrives, recording
//! continues on the next candidate.
//!
//! The stream is open only between a key press and release. Captured samples
//! are converted to mono 16 kHz 16-bit WAV in memory, which is the format the
//! speech model was tested with (finding 0002). Nothing is written to disk,
//! except in debug builds, which keep the last recording in the temp folder
//! for speech testing (see `export_debug_wav`).

use std::io::Cursor;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Instant;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SampleFormat, SizedSample};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;

/// The most recent recording, held in memory only.
#[derive(Default)]
pub struct LatestRecording(pub Mutex<Option<Recording>>);

/// The recording in progress, if any.
#[derive(Default)]
pub struct ActiveRecorder(pub Mutex<Option<Recorder>>);

#[derive(Debug, Clone)]
pub struct Recording {
    pub duration_ms: u64,
    pub wav: Vec<u8>,
    /// Time from key press to key release.
    pub held_ms: u64,
    /// Time from key press until the first stream's start was requested
    /// (a later fallback stream does not change it).
    pub ready_ms: u64,
    /// Time from key press until the first audio sample arrived, if any did.
    pub first_sample_ms: Option<u64>,
    /// Name of the input device that was recorded.
    pub microphone: String,
    /// True when samples arrived but all were (near) digital silence, as from
    /// a muted headset or a dead Bluetooth link.
    pub silent: bool,
    /// Microphones that failed during this recording, as `"<name>: <reason>"`.
    pub failures: Vec<String>,
}

impl Recording {
    /// Why this recording cannot be answered, naming the microphone and any
    /// that failed; `None` when it holds sound.
    pub fn problem(&self) -> Option<String> {
        if self.first_sample_ms.is_none() {
            let failed = if self.failures.is_empty() {
                String::new()
            } else {
                format!(" (failed: {})", self.failures.join("; "))
            };
            Some(format!(
                "No audio arrived from \"{}\"; check that it is connected and unmuted{failed}",
                self.microphone
            ))
        } else if self.silent {
            Some(format!(
                "No sound from \"{}\"; check that it is connected and unmuted",
                self.microphone
            ))
        } else {
            None
        }
    }
}

/// Peak below this (about -80 dBFS) counts as digital silence. Expected to
/// be far below quiet speech or room noise on a working microphone (not
/// measured; heavy noise suppression could in theory go lower).
const SILENCE_PEAK: f32 = 1e-4;

pub fn is_silent(samples: &[f32]) -> bool {
    samples.iter().all(|sample| sample.abs() < SILENCE_PEAK)
}

/// What the capture thread waits for: key release, or a stream error
/// reported by cpal's error callback (tagged with the stream's number, so a
/// late error from a replaced stream is ignored).
#[derive(Debug, PartialEq)]
enum Signal {
    Stop,
    StreamFailed(u32, String),
}

/// Sends `Stop` when dropped, so a `Recorder` dropped without `finish` still
/// closes the microphone (ADR 0010). The capture thread holds its own sender
/// for stream errors, so the channel never disconnects on its own.
struct StopOnDrop(Sender<Signal>);

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        let _ = self.0.send(Signal::Stop);
    }
}

struct RawAudio {
    microphone: String,
    failures: Vec<String>,
    samples: Vec<f32>,
    channels: u16,
    sample_rate: u32,
    ready_at: Instant,
    first_sample_at: Option<Instant>,
}

/// Owns the microphone thread. Finishing or dropping it stops capture.
pub struct Recorder {
    stop: StopOnDrop,
    handle: JoinHandle<Result<RawAudio, String>>,
    started_at: Instant,
}

impl Recorder {
    /// Opens the preferred input device and starts capturing. Returns once a
    /// stream's start has been requested, or with the reason none could open.
    pub fn start() -> Result<Self, String> {
        let started_at = Instant::now();
        let (stop, signals) = mpsc::channel::<Signal>();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();
        let errors_to = stop.clone();
        let handle = thread::spawn(move || capture_until_stopped(errors_to, signals, ready_tx));
        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                stop: StopOnDrop(stop),
                handle,
                started_at,
            }),
            Ok(Err(message)) => {
                let _ = handle.join();
                Err(message)
            }
            Err(_) => Err("microphone thread stopped before it started".to_string()),
        }
    }

    /// Stops capturing and returns the recording as 16 kHz mono WAV.
    pub fn finish(self) -> Result<Recording, String> {
        let released_at = Instant::now();
        let Self {
            stop,
            handle,
            started_at,
        } = self;
        drop(stop); // sends Stop
        let raw = handle
            .join()
            .map_err(|_| "microphone thread panicked".to_string())??;
        let mono = downmix_to_mono(&raw.samples, raw.channels);
        let resampled = resample_linear(&mono, raw.sample_rate, TARGET_SAMPLE_RATE);
        let silent = !resampled.is_empty() && is_silent(&resampled);
        let duration_ms = (resampled.len() as u64 * 1000) / u64::from(TARGET_SAMPLE_RATE);
        let wav = encode_wav_16k_mono(&to_pcm16(&resampled))?;
        let since_start = |at: Instant| at.duration_since(started_at).as_millis() as u64;
        Ok(Recording {
            duration_ms,
            wav,
            held_ms: since_start(released_at),
            ready_ms: since_start(raw.ready_at),
            first_sample_ms: raw.first_sample_at.map(since_start),
            microphone: raw.microphone,
            silent,
            failures: raw.failures,
        })
    }
}

/// Words that often appear in a headset microphone's name. Names come from
/// the driver and can be renamed or localised, so this is a heuristic: a
/// headset named otherwise is missed.
const HEADSET_WORDS: [&str; 5] = ["headset", "hands-free", "handsfree", "bluetooth", "airpods"];

/// Environment variable that turns the headset preference off when set to
/// `0`, `false`, `off` or `no`; the Windows default is then always used.
pub const PREFER_HEADSET_ENV: &str = "KJ_PREFER_HEADSET";

/// Virtual devices (e.g. VR software's "Headset Microphone (... Virtual
/// Audio Device)") stay active with nothing behind them, so they never count.
fn is_headset(name: &str) -> bool {
    let name = name.to_lowercase();
    !name.contains("virtual") && HEADSET_WORDS.iter().any(|word| name.contains(word))
}

fn preference_on(value: Option<&str>) -> bool {
    !value.is_some_and(|value| {
        ["0", "false", "off", "no"].contains(&value.trim().to_ascii_lowercase().as_str())
    })
}

/// Whether to look for a headset at all: not when the preference is off, and
/// not when the default already is one (the user's own choice among several
/// headsets then stands, and no other device is probed).
fn should_look_for_headset(prefer: bool, default_name: Option<&str>) -> bool {
    prefer && !default_name.is_some_and(is_headset)
}

fn device_name(device: &cpal::Device) -> String {
    device
        .name()
        .unwrap_or_else(|_| "unnamed microphone".to_string())
}

/// The first active device whose name looks like a headset and that can
/// capture. Names are checked first, so only matching devices are queried;
/// the input check skips a headset's playback endpoint of the same name.
/// With several headsets, the first one Windows lists wins.
fn find_headset(host: &cpal::Host) -> Option<cpal::Device> {
    match host.devices() {
        Ok(mut devices) => devices.find(|device| {
            is_headset(&device_name(device)) && device.default_input_config().is_ok()
        }),
        Err(error) => {
            eprintln!("could not list audio devices: {error}");
            None
        }
    }
}

/// The input devices to try, best first: a connected headset, then the
/// default device. Looked up on every call, so a headset that connects while
/// the app is running is picked up on the next key press.
fn input_candidates(host: &cpal::Host) -> Vec<cpal::Device> {
    let default = host.default_input_device();
    let default_name = default.as_ref().map(device_name);
    let prefer = preference_on(std::env::var(PREFER_HEADSET_ENV).ok().as_deref());
    let headset = should_look_for_headset(prefer, default_name.as_deref())
        .then(|| find_headset(host))
        .flatten();
    headset.into_iter().chain(default).collect()
}

/// Opens the first candidate that works. Each failure is recorded as
/// `"<name>: <reason>"` so the user can see what was tried.
fn open_first<D, T>(
    candidates: &mut impl Iterator<Item = D>,
    name: impl Fn(&D) -> String,
    mut open: impl FnMut(&D) -> Result<T, String>,
    errors: &mut Vec<String>,
) -> Option<T> {
    for candidate in candidates {
        match open(&candidate) {
            Ok(opened) => return Some(opened),
            Err(message) => {
                let line = format!("{}: {message}", name(&candidate));
                eprintln!("{line}");
                errors.push(line);
            }
        }
    }
    None
}

fn failure_message(errors: &[String]) -> String {
    if errors.is_empty() {
        "no microphone found".to_string()
    } else {
        errors.join("; ")
    }
}

struct OpenStream {
    id: u32,
    stream: cpal::Stream,
    config: cpal::StreamConfig,
    microphone: String,
    samples: Arc<Mutex<Vec<f32>>>,
    first_sample_at: Arc<Mutex<Option<Instant>>>,
}

/// What the signal loop needs from a running stream (a trait so the loop can
/// be tested without audio hardware).
trait LiveStream {
    fn id(&self) -> u32;
    fn name(&self) -> &str;
    fn has_samples(&self) -> bool;
}

impl LiveStream for OpenStream {
    fn id(&self) -> u32 {
        self.id
    }

    fn name(&self) -> &str {
        &self.microphone
    }

    fn has_samples(&self) -> bool {
        self.first_sample_at
            .lock()
            .map(|first| first.is_some())
            .unwrap_or(false)
    }
}

/// Runs until the hotkey is released and returns the stream recorded last.
/// A stream that fails before any audio arrived (e.g. a Bluetooth link that
/// cannot start) is replaced by `open_next`; replacing drops, and so closes,
/// the old one. A failure after audio arrived ends capture there, keeping
/// what was recorded, even if the key is still held. Errors from replaced
/// streams are ignored by id. Failures are added to `failures`.
fn run_until_stopped<S: LiveStream>(
    signals: &Receiver<Signal>,
    mut current: S,
    mut open_next: impl FnMut(&mut Vec<String>) -> Option<S>,
    failures: &mut Vec<String>,
) -> S {
    loop {
        match signals.recv() {
            Ok(Signal::Stop) | Err(_) => return current,
            Ok(Signal::StreamFailed(id, _)) if id != current.id() => {}
            Ok(Signal::StreamFailed(_, message)) => {
                let line = format!("{}: {message}", current.name());
                eprintln!("microphone stream error: {line}");
                failures.push(line);
                if current.has_samples() {
                    return current;
                }
                match open_next(failures) {
                    Some(next) => current = next,
                    None => return current,
                }
            }
        }
    }
}

/// Opens `device` and starts capturing from it. Stream errors are sent to
/// `signals` tagged with `id`.
fn open_stream(
    device: &cpal::Device,
    id: u32,
    signals: &Sender<Signal>,
) -> Result<OpenStream, String> {
    let supported = device
        .default_input_config()
        .map_err(|error| format!("could not read microphone settings: {error}"))?;
    let samples = Arc::new(Mutex::new(Vec::<f32>::new()));
    let first_sample_at = Arc::new(Mutex::new(None::<Instant>));
    let format = supported.sample_format();
    let config = supported.config();
    let parts = || (samples.clone(), first_sample_at.clone(), signals.clone());
    let stream = match format {
        SampleFormat::F32 => build_stream::<f32>(device, &config, id, parts()),
        SampleFormat::I16 => build_stream::<i16>(device, &config, id, parts()),
        SampleFormat::U16 => build_stream::<u16>(device, &config, id, parts()),
        other => Err(format!("unsupported microphone sample format: {other:?}")),
    }?;
    // On WASAPI `play` only queues the start; a failure to start arrives
    // later through the error callback, handled in `capture_until_stopped`.
    stream
        .play()
        .map_err(|error| format!("could not start microphone: {error}"))?;
    Ok(OpenStream {
        id,
        stream,
        config,
        microphone: device_name(device),
        samples,
        first_sample_at,
    })
}

fn capture_until_stopped(
    errors_to: Sender<Signal>,
    signals: Receiver<Signal>,
    ready_tx: Sender<Result<(), String>>,
) -> Result<RawAudio, String> {
    let host = cpal::default_host();
    let mut candidates = input_candidates(&host).into_iter();
    let mut failures = Vec::new();
    let mut next_id = 0_u32;
    let mut open_next = |failures: &mut Vec<String>| {
        open_first(
            &mut candidates,
            device_name,
            |device| {
                next_id += 1;
                open_stream(device, next_id, &errors_to)
            },
            failures,
        )
    };

    // A headset that cannot be opened must not block the question: the next
    // candidate is tried, and the window shows which microphone was used.
    let Some(first) = open_next(&mut failures) else {
        let message = failure_message(&failures);
        let _ = ready_tx.send(Err(message.clone()));
        return Err(message);
    };
    let ready_at = Instant::now();
    let _ = ready_tx.send(Ok(()));

    let current = run_until_stopped(&signals, first, open_next, &mut failures);
    let OpenStream {
        stream,
        config,
        microphone,
        samples,
        first_sample_at,
        ..
    } = current;
    // Dropping the stream closes the microphone.
    drop(stream);

    let samples = samples
        .lock()
        .map(|guard| guard.clone())
        .unwrap_or_default();
    let first_sample_at = first_sample_at.lock().ok().and_then(|guard| *guard);
    Ok(RawAudio {
        microphone,
        failures,
        samples,
        channels: config.channels,
        sample_rate: config.sample_rate.0,
        ready_at,
        first_sample_at,
    })
}

type StreamParts = (
    Arc<Mutex<Vec<f32>>>,
    Arc<Mutex<Option<Instant>>>,
    Sender<Signal>,
);

fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    id: u32,
    (buffer, first_sample_at, signals): StreamParts,
) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    device
        .build_input_stream(
            config,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                if let Ok(mut first) = first_sample_at.lock()
                    && first.is_none()
                    && !data.is_empty()
                {
                    *first = Some(Instant::now());
                }
                if let Ok(mut buf) = buffer.lock() {
                    buf.extend(data.iter().map(|sample| sample.to_sample::<f32>()));
                }
            },
            move |error| {
                let _ = signals.send(Signal::StreamFailed(id, error.to_string()));
            },
            None,
        )
        .map_err(|error| format!("could not open microphone: {error}"))
}

/// Looks up the microphones that would be tried (headset and default) and
/// their settings without opening a stream, so the audio subsystem is
/// initialised before the first key press. No stream is built or started, so
/// the microphone itself is not opened (ADR 0010).
pub fn warm_up() {
    let host = cpal::default_host();
    for device in input_candidates(&host) {
        let _ = device.default_input_config();
    }
}

/// Averages interleaved channels into one channel.
pub fn downmix_to_mono(samples: &[f32], channels: u16) -> Vec<f32> {
    let channels = usize::from(channels.max(1));
    samples
        .chunks(channels)
        .map(|frame| frame.iter().sum::<f32>() / frame.len() as f32)
        .collect()
}

/// Linear-interpolation resampling. Adequate for speech, not for music.
pub fn resample_linear(samples: &[f32], from_hz: u32, to_hz: u32) -> Vec<f32> {
    if samples.is_empty() || from_hz == 0 || from_hz == to_hz {
        return samples.to_vec();
    }
    let ratio = f64::from(from_hz) / f64::from(to_hz);
    let out_len = ((samples.len() as f64) / ratio).floor() as usize;
    (0..out_len)
        .map(|index| {
            let position = index as f64 * ratio;
            let left = position.floor() as usize;
            let right = (left + 1).min(samples.len() - 1);
            let fraction = (position - left as f64) as f32;
            samples[left] * (1.0 - fraction) + samples[right] * fraction
        })
        .collect()
}

pub fn to_pcm16(samples: &[f32]) -> Vec<i16> {
    samples
        .iter()
        .map(|sample| (sample.clamp(-1.0, 1.0) * f32::from(i16::MAX)).round() as i16)
        .collect()
}

pub fn encode_wav_16k_mono(pcm: &[i16]) -> Result<Vec<u8>, String> {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: TARGET_SAMPLE_RATE,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = hound::WavWriter::new(&mut cursor, spec)
            .map_err(|error| format!("could not start WAV: {error}"))?;
        for sample in pcm {
            writer
                .write_sample(*sample)
                .map_err(|error| format!("could not write WAV: {error}"))?;
        }
        writer
            .finalize()
            .map_err(|error| format!("could not finish WAV: {error}"))?;
    }
    Ok(cursor.into_inner())
}

/// Debug builds only: writes the WAV to `%TEMP%/kutty-jarvis/last-recording.wav`,
/// overwriting the previous one, and returns the path. Never fails the
/// recording: an error is logged and `None` is returned.
#[cfg(debug_assertions)]
pub fn export_debug_wav(wav: &[u8]) -> Option<String> {
    let dir = std::env::temp_dir().join("kutty-jarvis");
    match write_last_recording(&dir, wav) {
        Ok(path) => Some(path.to_string_lossy().into_owned()),
        Err(error) => {
            eprintln!("could not export the debug recording: {error}");
            None
        }
    }
}

/// Release builds never write audio: this stub has no file access at all.
#[cfg(not(debug_assertions))]
pub fn export_debug_wav(_wav: &[u8]) -> Option<String> {
    None
}

#[cfg(debug_assertions)]
fn write_last_recording(dir: &std::path::Path, wav: &[u8]) -> std::io::Result<std::path::PathBuf> {
    std::fs::create_dir_all(dir)?;
    let path = dir.join("last-recording.wav");
    std::fs::write(&path, wav)?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(debug_assertions)]
    #[test]
    fn debug_export_keeps_only_the_last_recording() {
        let dir = std::env::temp_dir().join(format!("kutty-jarvis-test-{}", std::process::id()));
        let first = encode_wav_16k_mono(&[1, 2, 3]).unwrap();
        let second = encode_wav_16k_mono(&[4, 5]).unwrap();
        let path = write_last_recording(&dir, &first).unwrap();
        let again = write_last_recording(&dir, &second).unwrap();
        assert_eq!(path, again);
        assert_eq!(path.file_name().unwrap(), "last-recording.wav");
        assert_eq!(std::fs::read(&path).unwrap(), second);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // Run with `cargo test --release` to exercise the release gate.
    #[cfg(not(debug_assertions))]
    #[test]
    fn release_builds_never_export_audio() {
        assert_eq!(export_debug_wav(&[0, 1, 2]), None);
    }

    #[test]
    fn headset_names_are_recognised() {
        for name in [
            "Headset (WH-1000XM4 Hands-Free AG Audio)",
            "Headset (Buds Pro)",
            "Microphone (AirPods)",
            "Bluetooth Mic",
        ] {
            assert!(is_headset(name), "{name}");
        }
        for name in [
            "Microphone Array (Realtek(R) Audio)",
            "Stereo Mix",
            "Headset Microphone (Oculus Virtual Audio Device)",
        ] {
            assert!(!is_headset(name), "{name}");
        }
    }

    #[test]
    fn a_headset_is_looked_for_only_when_the_default_is_not_one() {
        let laptop = Some("Microphone Array (Realtek(R) Audio)");
        assert!(should_look_for_headset(true, laptop));
        assert!(should_look_for_headset(true, None));
        assert!(!should_look_for_headset(true, Some("Headset (Chosen)")));
        assert!(!should_look_for_headset(false, laptop));
    }

    #[test]
    fn the_preference_can_be_turned_off() {
        for value in [None, Some(""), Some("1"), Some("yes")] {
            assert!(preference_on(value), "{value:?}");
        }
        for value in ["0", "false", " OFF ", "No"] {
            assert!(!preference_on(Some(value)), "{value}");
        }
    }

    fn try_open(candidates: &[&str], broken: &[&str], errors: &mut Vec<String>) -> Option<String> {
        let mut iter = candidates.iter().map(|name| name.to_string());
        open_first(
            &mut iter,
            String::clone,
            |name| {
                if broken.contains(&name.as_str()) {
                    Err("could not open".into())
                } else {
                    Ok(name.clone())
                }
            },
            errors,
        )
    }

    #[test]
    fn a_broken_headset_falls_back_to_the_default() {
        let mut errors = Vec::new();
        let opened = try_open(&["Headset", "Laptop"], &["Headset"], &mut errors);
        assert_eq!(opened.as_deref(), Some("Laptop"));
        assert_eq!(errors, vec!["Headset: could not open"]);
    }

    #[test]
    fn the_first_working_candidate_wins() {
        let mut errors = Vec::new();
        assert_eq!(
            try_open(&["Headset", "Laptop"], &[], &mut errors).as_deref(),
            Some("Headset")
        );
        assert!(errors.is_empty());
    }

    #[test]
    fn when_every_microphone_fails_each_is_named() {
        let mut errors = Vec::new();
        assert_eq!(
            try_open(&["Headset", "Laptop"], &["Headset", "Laptop"], &mut errors),
            None
        );
        assert_eq!(
            failure_message(&errors),
            "Headset: could not open; Laptop: could not open"
        );
        assert_eq!(failure_message(&[]), "no microphone found");
    }

    #[test]
    fn digital_silence_is_detected_but_quiet_sound_is_not() {
        assert!(is_silent(&[0.0, 0.0, 0.00005, -0.00005]));
        assert!(!is_silent(&[0.0, 0.001, 0.0]));
    }

    fn recording(first_sample_ms: Option<u64>, silent: bool) -> Recording {
        Recording {
            duration_ms: 1000,
            wav: Vec::new(),
            held_ms: 1000,
            ready_ms: 10,
            first_sample_ms,
            microphone: "Headset (Test)".into(),
            silent,
            failures: Vec::new(),
        }
    }

    #[test]
    fn problems_name_the_microphone() {
        assert_eq!(recording(Some(100), false).problem(), None);
        let none = recording(None, false).problem().unwrap();
        assert!(
            none.starts_with("No audio arrived from \"Headset (Test)\""),
            "{none}"
        );
        assert!(!none.contains("failed:"), "{none}");
        let silent = recording(Some(100), true).problem().unwrap();
        assert!(
            silent.starts_with("No sound from \"Headset (Test)\""),
            "{silent}"
        );
    }

    #[test]
    fn no_audio_lists_the_microphones_that_failed() {
        let mut failed = recording(None, false);
        failed.failures = vec!["Headset: start failed".into(), "Laptop: busy".into()];
        let problem = failed.problem().unwrap();
        assert!(
            problem.ends_with("(failed: Headset: start failed; Laptop: busy)"),
            "{problem}"
        );
    }

    #[test]
    fn dropping_the_stopper_sends_stop() {
        let (tx, rx) = mpsc::channel();
        drop(StopOnDrop(tx));
        assert_eq!(rx.recv(), Ok(Signal::Stop));
    }

    #[derive(Debug, PartialEq)]
    struct FakeStream {
        id: u32,
        name: &'static str,
        has_samples: bool,
    }

    impl LiveStream for FakeStream {
        fn id(&self) -> u32 {
            self.id
        }
        fn name(&self) -> &str {
            self.name
        }
        fn has_samples(&self) -> bool {
            self.has_samples
        }
    }

    fn fake(id: u32, name: &'static str, has_samples: bool) -> FakeStream {
        FakeStream {
            id,
            name,
            has_samples,
        }
    }

    /// Runs the loop over `signals` with `spare` as the next candidates.
    fn run(
        signals: Vec<Signal>,
        first: FakeStream,
        spare: Vec<FakeStream>,
    ) -> (FakeStream, Vec<String>) {
        let (tx, rx) = mpsc::channel();
        for signal in signals {
            tx.send(signal).unwrap();
        }
        let mut spare = spare.into_iter();
        let mut failures = Vec::new();
        let last = run_until_stopped(&rx, first, |_| spare.next(), &mut failures);
        (last, failures)
    }

    #[test]
    fn a_stream_failing_before_audio_is_replaced() {
        let (last, failures) = run(
            vec![Signal::StreamFailed(1, "start failed".into()), Signal::Stop],
            fake(1, "Headset", false),
            vec![fake(2, "Laptop", true)],
        );
        assert_eq!(last, fake(2, "Laptop", true));
        assert_eq!(failures, vec!["Headset: start failed"]);
    }

    #[test]
    fn an_error_from_a_replaced_stream_is_ignored() {
        let (last, failures) = run(
            vec![Signal::StreamFailed(7, "old".into()), Signal::Stop],
            fake(1, "Headset", false),
            vec![fake(2, "Laptop", true)],
        );
        assert_eq!(last.id, 1);
        assert!(failures.is_empty());
    }

    #[test]
    fn a_failure_after_audio_keeps_the_recording() {
        // No Stop queued: the loop must end on its own.
        let (last, failures) = run(
            vec![Signal::StreamFailed(1, "disconnected".into())],
            fake(1, "Headset", true),
            vec![fake(2, "Laptop", true)],
        );
        assert_eq!(last.id, 1);
        assert_eq!(failures, vec!["Headset: disconnected"]);
    }

    #[test]
    fn running_out_of_microphones_ends_with_the_last_one() {
        let (last, failures) = run(
            vec![
                Signal::StreamFailed(1, "start failed".into()),
                Signal::StreamFailed(2, "start failed".into()),
            ],
            fake(1, "Headset", false),
            vec![fake(2, "Laptop", false)],
        );
        assert_eq!(last.id, 2);
        assert_eq!(
            failures,
            vec!["Headset: start failed", "Laptop: start failed"]
        );
    }

    #[test]
    fn downmix_averages_stereo_frames() {
        assert_eq!(downmix_to_mono(&[1.0, 0.0, -1.0, 1.0], 2), vec![0.5, 0.0]);
    }

    #[test]
    fn downmix_passes_mono_through() {
        assert_eq!(downmix_to_mono(&[0.25, -0.5], 1), vec![0.25, -0.5]);
    }

    #[test]
    fn resample_48k_to_16k_keeps_one_third_of_the_samples() {
        let input = vec![0.0_f32; 48_000];
        assert_eq!(resample_linear(&input, 48_000, 16_000).len(), 16_000);
    }

    #[test]
    fn resample_is_a_no_op_at_the_target_rate() {
        let input = vec![0.1, 0.2, 0.3];
        assert_eq!(resample_linear(&input, 16_000, 16_000), input);
    }

    #[test]
    fn pcm_conversion_clamps_out_of_range_values() {
        assert_eq!(to_pcm16(&[2.0, -2.0, 0.0]), vec![i16::MAX, -i16::MAX, 0]);
    }

    #[test]
    fn wav_has_the_speech_model_format_and_samples() {
        let pcm = vec![0_i16, 1000, -1000];
        let bytes = encode_wav_16k_mono(&pcm).unwrap();
        assert_eq!(&bytes[..4], b"RIFF");
        let reader = hound::WavReader::new(Cursor::new(bytes)).unwrap();
        let spec = reader.spec();
        assert_eq!(
            (spec.channels, spec.sample_rate, spec.bits_per_sample),
            (1, 16_000, 16)
        );
        let decoded: Vec<i16> = reader.into_samples::<i16>().map(|s| s.unwrap()).collect();
        assert_eq!(decoded, pcm);
    }
}
