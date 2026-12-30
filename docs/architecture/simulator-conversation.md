# Simulator conversation panel

> Status: Draft · Audience: workbench integrators
>
> A proposal. Nothing here is built: no panel, assistant, network connection or sign-in.

**Idea.** The status area at the bottom left opens into a conversation. People see what the simulator
does, read its recent history, and ask about one error without copying it. The simulator stays the
authority on progress and results; an assistant only explains.

## Behavior

- Closed: the latest status and a button. Open: a bounded, scrolling history with an input below, over
  the viewport.
- Every row says who speaks: Simulator, You, Assistant. Severity has text or an icon, not only color.
- Progress updates its own row. Do not invent percentages or times.
- History follows new messages only when the reader is at the end.
- Typing must not reach simulator controls. Closing returns the focus.
- "Ask about this" attaches the event. The user sees attachments and can remove them.
- Without an assistant, show "AI not connected" and disable Send. Never fake a reply and never send a
  draft later by itself.

## Owners

| Concern | Owner |
|---|---|
| Status, progress, history | `lunco-status-core::StatusBus`; the panel is one more reader |
| Error details | the domain's diagnostics and `GetDiagnostics` |
| Conversation state | new, registered as a scene resource |
| Assistant connection | new, optional adapter at the edge of the application |
| Actions | existing typed commands, USD document tools and journal |

## Rules

- Do not match a diagnostic by its message text. If the event has no exact reference, attach only the
  status text and say so, or add the reference at the owner.
- A request carries its scene lease, revisions and context as typed values. Attach only what the user
  chose, never a whole Twin folder.
- Close the conversation with its Twin or scene. A late answer must not reach the next one.
- Network and assistant work never blocks UI or physics. Suggested changes run through normal command
  admission.
- Copy history only while the panel is open ([frame discipline](42-ui-frame-discipline.md)).
- The [local API boundary](../reviews/open-rbac-not-enforced.md) still applies. The simulator port is
  never public.

## Order of work

1. Panel over the status owner, with the disconnected state.
2. Exact diagnostic attachments, with a test where the details are missing.
3. Teardown tests for Twin close, scene reload and late answers.
4. Assistant connection, sign-in and voice, as separate decisions.
