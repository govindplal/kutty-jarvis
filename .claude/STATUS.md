# Project status (2026-12-01)

- `main` is protected; required checks include commit/PR title lint, branch name, and app checks. Rebase-merge only.
- Merged: tray/hotkey, screen capture, microphone recording and latency fix, UI element listing/pointing overlay, model loop, spoken replies (Piper with SAPI fallback), optional cloud providers (ADR 0015, verified with mock servers only).
- On hotkey release the app transcribes with LFM3-Audio, sends screenshot and numbered UI elements to LFM2.5-VL, validates `[POINT:n]`, points the overlay and speaks the reply. Models run as lazy `llama-server` sidecars; setup is manual.
- Landing (branch `feat/ctrl-t-hotkey`): default push-to-talk is Ctrl+T (Ctrl+Alt+Space is taken by Claude desktop on the owner's laptop). Global, so it overrides "new tab" while the app runs. Checks pass; log shows it registers.
- Now: real-laptop testing, local models chosen. Downloading llama-server b12549 and the four GGUFs into `%LOCALAPPDATA%\dev.kuttyjarvis.app\`. Not yet tested by hand: hotkey hold, answer, speech, pointing.
- Next: first-run download in the app; rerun vision benchmarks; spoken (real microphone) test; Windows job-object cleanup for sidecars.
- Open questions: whether ~15-20 s per CPU answer is acceptable; whether the local model can reliably select UI elements for open-ended questions; real cloud calls and Credential Manager are unverified.
