# Project status (2026-12-01)

- `main` is protected; required checks include commit/PR title lint, branch name, and app checks. Rebase-merge only. Every PR gets a separate code-reviewer agent review, then Claude fixes and merges once CI is green (owner's standing rule).
- Merged: tray/hotkey, screen capture, microphone recording and latency fix, UI element listing/pointing overlay, model loop, spoken replies (Piper with SAPI fallback), optional cloud providers (ADR 0015, verified with mock servers only).
- On hotkey release the app transcribes with LFM3-Audio, sends screenshot and numbered UI elements to LFM2.5-VL, validates `[POINT:n]`, points the overlay and speaks the reply. Models run as lazy `llama-server` sidecars; setup is manual.
- Landing (PR #25, `feat/ctrl-t-hotkey`): default push-to-talk is Ctrl+T (Ctrl+Alt+Space is taken by Claude desktop on the owner's laptop). Global, so it overrides "new tab" while the app runs. Owner confirmed holding it works.
- Now: real-laptop testing with local models. llama-server b12549 and the LFM3-Audio files are downloaded and verified in `%LOCALAPPDATA%\dev.kuttyjarvis.app\`; the LFM2.5-VL files are still downloading. Not yet tested by hand: answer, speech, pointing.
- Next: first-run download in the app; rerun vision benchmarks; spoken (real microphone) test; Windows job-object cleanup for sidecars.
- Open questions: whether ~15-20 s per CPU answer is acceptable; whether the local model can reliably select UI elements for open-ended questions; real cloud calls and Credential Manager are unverified.
