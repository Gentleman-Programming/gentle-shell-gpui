# Remote session management
Stage 14 branches from stage 11. Open Remote actions in the external agent and use Session management. History / Resume shows the host project's persisted sessions, Tree / Fork shows the conversation entry graph, New conversation replaces the session, Close agent explicitly requests shutdown, Export Markdown writes a file to the original host. New agent launches a separate console/tmux session. All mutations use confirmation and typed requests. Closing the GPUI tab remains a detach. After replacement, the old tab keeps its transcript and the newly discovered tab represents the new runtime. There is no automatic retarget or retry. A receipt for a lifecycle action means accepted, not completed. Owner cancellation and host trust remain authoritative. Older bridges default to unavailable capabilities.
Validation: update the bridge, compile GPUI, test historical sessions and tree branches, verify local TUI/GPUI synchronization and disconnect; separately verify Windows launcher and no duplicate session opens. No platform smoke test is implied by this change.

## Stage 14 closure (development)
Status: provisionally closed by maintainer request; implementation is retained on `feat/14-session-management`, not merged to main. Typed session controls and slash-command entry points are in place. The following are explicitly deferred, not claimed complete:
- Full Rust compile, Clippy, workspace tests and live Windows/Omarchy interoperability validation.
- Verify independent Windows console launch, lifecycle receipts and replacement discovery.
- Automatic focus/reattachment to the replacement tab after New, Resume or Fork; the current behavior is manual selection of the discovered replacement.
- Full visual parity with the existing local session selectors and richer export formats.
These are follow-up items for hardening; do not remove the original host's authority, or change detach into shutdown.
