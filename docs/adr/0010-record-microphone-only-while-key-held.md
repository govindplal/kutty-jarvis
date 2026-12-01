# 0010. Record the microphone only while the push-to-talk key is held, in memory only

- Status: accepted
- Date: 2026-11-20
- Amended: 2026-11-20 (start-up gap measured and fixed); 2026-11-27 (debug export, see Consequences); 2026-12-01 (headset preferred)
- Deciders: Claude Code, owner informed
- Evidence: 18 Rust tests (downmix, resampling, WAV round trip); end-to-end run in the built app: holding the key produced a recording shown in the window (1.3 s, 39 KB, 16 kHz mono 16-bit).

## Context

The buddy listens for a question. Microphone access is the most sensitive capability the app has: an always-on microphone is exactly the "listening all the time" feeling we promised to avoid. The speech spike (finding 0002) showed that LFM3-Audio recognises clean 16 kHz mono speech with low word error, so that is the format we should produce.

## Options considered

1. **Always-on listening with a wake word.** Hands-free, but the microphone is open all the time. Rejected for v1 (ADR 0008 already rejected the wake word).
2. **Record while the hotkey is held, keep in memory.** The microphone is open only while the user holds Ctrl+Alt+Space. The audio exists only until the next recording, is never written to disk, and is never sent anywhere automatically.
3. **Record while held, save WAV files for debugging.** Useful, but leaves a trail of private speech on disk. Rejected for the shipped app.

## Decision

- Recording starts on a real push-to-talk press and stops on release, the same transitions that already capture the screen (ADR 0009). The capture thread owns the audio stream, and dropping it closes the microphone.
- The default input device is used at its native format. Samples are converted to `f32`, downmixed to mono, and resampled to **16 kHz**, the format that finding 0002 tested.
- The result is encoded as a 16-bit mono WAV in memory (`hound`) and kept as the latest recording. Nothing is written to disk.
- The UI shows only the duration and size, so the user can see that the microphone was used.

## Consequences

- Good: microphone access is bounded by the key, and a test can check the output format. The 16 kHz mono input matches the tested speech model.
- Cost: the first recording may miss a few milliseconds while the stream starts. Resampling is simple linear interpolation, which is adequate for speech but not for music.
- Start-up gap, resolved: the first recording after launch lost 1.2 to 1.3 s to a cold start of the audio device. A lookup of the default device and its settings at launch, which does not open the microphone, cuts it to 0.2 s ([finding 0004](../findings/0004-recording-start-latency.md)). Speech quality is still untested: runs so far used room noise, not a spoken question.
- Not yet covered: a microphone-in-use indicator in the tray, a first-run privacy notice, device selection in settings, and choosing a device other than the default.
- Revisit if we add a wake word or continuous listening; that would need a new ADR and a visible indicator.
- Amendment 2026-11-27: debug builds (`debug_assertions`) write the last recording to `%TEMP%/kutty-jarvis/last-recording.wav`, overwriting the previous file, so speech recognition can be tested on real microphone audio ([finding 0005](../findings/0005-real-microphone-speech-recognition.md)). Release builds do not: the export function compiles to a stub with no file access, and the `recording-finished` payload then carries no path. Recordings stay in memory only in anything we ship.
- Amendment 2026-12-01: **a connected headset is preferred** over the default input device, at the owner's request. The app was recording the laptop's built-in microphone while the owner spoke into a Bluetooth headset; they heard silence in the recording, and it was transcribed as "Thank you.". This replaces "the default input device" in the Decision above.
  - A device counts as a headset if its name contains "headset", "hands-free", "handsfree", "bluetooth" or "airpods", and not "virtual". With several, the first one Windows lists wins. If the default is already a headset it is kept, and no other device is queried. `KJ_PREFER_HEADSET=0` turns the preference off.
  - Each key press lists devices by name and queries only matching ones, so a headset connected while the app runs is picked up. `warm_up` queries the headset and the default without opening either.
  - If the headset cannot be opened, or its stream fails before any audio arrives (WASAPI reports a failed start only through the error callback), recording continues on the default device. A failure after audio arrived ends capture there, even if the key is still held, and the shorter recording is answered without a warning (the status line shows the shorter duration).
  - No samples, or samples that are all digital silence (peak below about -80 dBFS, as from a muted headset or a dead link), stop the turn before speech recognition with a message naming the microphone; when no audio arrived it also lists each microphone that failed and why. A working microphone in a quiet room is expected to stay above that threshold (not measured; strong noise suppression might not).
  - The recorder sends a stop signal when finished or dropped, so the microphone closes even if a recording is abandoned.
  - The window names the microphone that was recorded.
  - Limits: names come from drivers and can differ or be localised, so a headset named otherwise is missed, and a wired device with such a name is preferred too. A headset that delivers low noise instead of speech is not detected. Bluetooth start-up delay is not measured and may clip the first words. There is still no device setting. Not yet verified on real hardware.
