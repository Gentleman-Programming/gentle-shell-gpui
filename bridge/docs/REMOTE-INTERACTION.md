# Stage 11 — Remote interaction

The existing authenticated advanced state / dialog_answer path carries a new
`kind: "form"` with `questions: [{title, options, descriptions?, multi, custom}]`.
There are at most eight questions, 30 options per question. A single-select
requires one option or nonempty custom text; a multi-select can contain zero or
more distinct indices, optionally with custom text. Input-only fields use an
empty options array and custom=true. Confirmation can use two explicit options.
The response is `{id, value:{answers:[{options:[0,2],text:"optional"}, ...]}}`.
Answers use zero-based indices, in question order. The owner receives one
validated response, never partial edits. Existing confirm/select/input/ask are
unchanged.

Extensions opt in using `pi.events.emit("gentle-session-bridge:dialog:v1", {
kind:"form", title:"...", questions:[...], complete(result) {...}, signal })`.
The callback receives an answered FormAnswer or cancelled, once. Requests
time out after 90 seconds, can be aborted, and require external control enabled.
Use this for declarative custom dialogs; arbitrary TUI widgets are not serialized.
Do not use cooperative forms for provider consent or maintenance authorization.

First-party multi-question support requires an owner update in gentle-shell:
the feed must expose `bridgeAnswerable: true` only for an explicitly admitted,
non-provider questionnaire (never infer it from terminalOnly); the live
ask-answer-handles/v1 registry handle must implement
`answerQuestionnaire({answers:[{options:number[],text?:string}]})` and validate
the original question list before invoking its native completion once.
Older owners and provider decisions remain terminal-only. The bridge does not
synthesize terminal keystrokes, intercept other extensions, or replace the
owner's permission checks.

Validation: npm run typecheck; npm test; test with a disposable session, including
stale IDs, disconnect/reconnect, owner completion in terminal, abort, and disable.

## First-party owner adapter

`patches/gentle-shell-stage11.patch` is a reviewable implementation for
Gentleman-Programming/gentle-shell at commit 77e6c485c61e2ae01b6584c7c849dfafabedc9c9.
It changes the owner's feed and completion handle, not the existing desktop
RPC permission or action rules. From a source checkout at a compatible commit:

    git apply --check /path/to/gentle-session-bridge/patches/gentle-shell-stage11.patch
    git apply /path/to/gentle-session-bridge/patches/gentle-shell-stage11.patch
    pnpm run typecheck

Rebuild and load the changed runtime before testing native questionnaires. The
bridge cannot apply this patch to an already running third-party host.

Transport: descriptors have a 16 KB JSON budget; whole answers have a 24 KB
JSON budget and dialog_answer accepts a 32 KB value (the enclosing 64 KB frame
limit still applies).
