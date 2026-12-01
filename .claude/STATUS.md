# Project status (2026-12-01)

- `main` is protected; required checks include commit/PR title lint, branch name, and app checks. Rebase-merge only. Every PR gets a separate code-reviewer agent review, then Claude fixes and merges once CI is green (owner's standing rule).
- Merged: tray/hotkey, screen capture, microphone recording and latency fix, UI element listing/pointing overlay, model loop, spoken replies (Piper with SAPI fallback), optional cloud providers (ADR 0015, verified with mock servers only).
- On hotkey release the app transcribes with LFM3-Audio, sends screenshot and numbered UI elements to LFM2.5-VL, validates `[POINT:n]`, points the overlay and speaks the reply. Models run as lazy `llama-server` sidecars; setup is manual.
- Merged (PR #25): default push-to-talk is Ctrl+T (Ctrl+Alt+Space is taken by Claude desktop on the owner's laptop). Global, so it overrides "new tab" while the app runs. Owner confirmed holding it works.
- Now: real-laptop testing with local models. llama-server b12549 and all four GGUFs are downloaded and verified in `%LOCALAPPDATA%\dev.kuttyjarvis.app\`.
- First real question (2026-12-01): owner asked about Notepad, transcript was "Thank you.": owner found the WAV silent; the app used the laptop mic while they spoke into a Bluetooth headset. Fix (`fix/prefer-headset-mic`): prefer a headset by device name and show the mic used; needs the owner's real test. Pointing hit "Add New Tab"; not judgeable on a wrong transcript. App showed STT 0.7 s + answer 10.7 s; owner felt 20-30 s. Prompt-echo bug fixed (PR #26, merged). Claude was denied permission to read the recording.
- Next: first-run download in the app; rerun vision benchmarks; spoken (real microphone) test; Windows job-object cleanup for sidecars.
- Open questions: whether ~15-20 s per CPU answer is acceptable; whether the local model can reliably select UI elements for open-ended questions; real cloud calls and Credential Manager are unverified.
