# Simulator conversation panel

> Status: Draft · Audience: workbench and application integrators
>
> Design preparation only. No UI, AI process, network connection, credentials,
> authentication flow, or new runtime API is implemented by this proposal.

## Purpose and experience

The bottom-left status area becomes a compact conversation surface. Users see
what the simulator is doing, open its recent history, and compose a question
about a particular error without copying it elsewhere. The simulator remains
the authority for progress and outcomes; a future assistant explains those facts.

Collapsed, the surface shows the latest relevant status and an entry point to
the conversation. Expanded, it grows upward over the viewport, with a bounded,
scrollable history and an input at the bottom. Layout, typography, severity,
spacing, and size settings use the existing theme and settings owners.

Illustrative layout and messages (not runtime evidence):

```text
+--------------------------------------------------+
| Conversation                               Close |
| Simulator  Loading terrain...                    |
| Simulator  Terrain ready.                         |
| Simulator  Control model failed. [View diagnostic]|
|            [Ask about this]                       |
|--------------------------------------------------|
| Context: control-model diagnostic       [Remove]  |
| Ask anything                                     |
| AI not connected                [Mic] [Send]      |
+--------------------------------------------------+
```

Simulator, You, and Assistant have explicit text labels. Severity also has
text/icon cues. Progress updates replace the same active operation's row;
terminal events retain the owner's actual outcome. Indeterminate work has no
invented percentage, estimated duration, or fabricated completion. Ordinary
loading messages require no AI inference.

Opening history preserves the user's scroll position. Follow new messages
only while already at the end; otherwise show a new-message indicator. Opening
the panel focuses its input; closing returns focus to the prior surface.
Typing in the input must use the existing input-focus mechanism so simulator
controls do not consume those keys. Errors remain accessible in retained history;
dismissing a message never resolves the underlying diagnostic.

## Existing owners and proposed consumers

| Concern | Owner and connection |
|---|---|
| Status, busy work, progress, retained event history | Existing `lunco-status-core::StatusBus`; the conversation is another reader. |
| Status-area presentation | Existing `lunco-workbench/src/render.rs::render_status_bar_inner`; proposed conversation entry point belongs beside this reader. |
| Detailed error facts | Existing domain diagnostics and `GetDiagnostics`; preserve source identity, severity, code, and location where supplied. |
| App-specific runtime status | Existing `lunco-luncosim-presentation` bridges; continue publishing through the status owner. |
| Questions, draft context, displayed assistant output | Proposed scene-scoped conversation state consumed by the workbench surface. No parallel simulator-event store. |
| Future AI execution | Proposed optional application-edge adapter; independent of physics and status publication. |
| Simulator actions | Existing typed command/query registry, USD document tools, and journal. |

Discovery found `StatusBus::seq`, history, scoped busy handles, progress
replacement, and terminal outcomes in
[`status_bus.rs`](../../crates/lunco-status-core/src/status_bus.rs).
The existing [frame discipline](42-ui-frame-discipline.md) limits history copies
to an open history surface. Preserve that change-driven behavior and bounded
retention; do not copy history or build context on every idle frame.

Do not infer a diagnostic identity by matching its message text. A status event
does not guarantee a structured diagnostic reference. Before implementing
context attachment, inspect the producer and diagnostics owner for an exact
association. If none exists, add the smallest typed association at that owner;
until then attach only the available status snapshot and identify it as such.

## Question and context contract

“Ask about this” opens the panel and attaches the selected event or diagnostic.
The user can inspect and remove attached context before sending. Proposed
internal contracts are typed Rust values/reflected values, not JSON maps:

- A conversation belongs to an explicit application or Twin/scene scope.
- A request has a conversation identity, request identity, user text, and the
  exact source lease and revisions used to collect context.
- Context contains the original status snapshot plus available diagnostic code,
  domain, document identity, source location, prim/entity identity, and observed
  simulation tick. Missing fields stay optional; never guess an identity.
- A future reply records request correlation and a terminal outcome distinct
  from streamed text: completed, failed, interrupted, or retired with its source.

Attachments contain only explicitly selected, bounded facts. Screenshots and
source excerpts require deliberate attachment; opening the panel does not
automatically collect a Twin folder or transmit its contents.

The composer uses “Ask anything” as its placeholder, with no visible label above
the input. Keep an accessible input name. It has a visible Send button and an
adjacent microphone button for future voice input. Without an AI connection,
show “AI not connected” in red
with its explicit text label and disable Send and the microphone. Users may
still type unsent text and inspect simulator status. There is no Save draft
action or separate draft message in the transcript. Do not fake a reply, leave
a request spinning, or silently submit text when a connection becomes available.
Voice capture, transcription, recording/stop states, and device permissions are
deferred implementation work; the preview never records audio. Durable draft
persistence is deferred; any future persistence uses
`lunco-settings`/`lunco-storage` and an explicit scope.

## Lifecycle and execution boundary

Register scene-derived transcript state, attachments, selections, drafts,
pending requests, and async work with the shared scene lifecycle, including
when the panel is hidden. On `TwinClosed`, scene replacement, or reload, retire
the affected source lease and requests before admitting another source. A new
scene receives its own conversation context; application-only panel preferences
may survive. No name-only global conversation state crosses Twins.

A future async result must match the exact source lease, request identity, and
relevant revisions before publication or action. A stale completion cannot
append to the current conversation or act on a replacement scene. Read-only
historical explanations must remain visibly associated with their captured
facts. A proposed edit must be revalidated at the current authoritative owner.

Network requests, process I/O, context preparation, and assistant execution
must not block UI or physics. Assistant completion order cannot determine
simulation state: actions pass through the existing command admission boundary.
UI buttons dispatch typed commands; USD edits use the document tools and their
journal. No second authoring path or direct ECS mutation is introduced.

Hook review: status rendering consumes owner facts directly and needs no new
hook. Before adding changeable context-selection or action-selection rules,
review the owning adapter for a typed Rhai policy seam. Record inputs, output,
installation scope, lifecycle, failure semantics, real consumer, and a production
Rhai test before implementing such a hook.

## Future AI connection, deferred

The proposed adapter connects this UI to a local Codex app-server, with the
existing [MCP bridge](../../mcp/README.md) providing simulator tools. This is a
design choice, not a verified integration. Recheck the current official protocol
when implementation begins. Protocol serialization stays at the external
adapter boundary and converts once into internal typed values.

Connection state, streaming, cancellation, tool execution, and user-visible
action review will need concrete contracts in that implementation. Authentication,
credentials, login UI, packaging/installing Codex, model selection, billing,
and deployment are explicitly deferred. No simulator port is exposed publicly;
the existing [local API authority boundary](../reviews/open-rbac-not-enforced.md)
still applies.

## Implementation sequence and acceptance plan

These are future gates, not tests executed for this document:

1. Build the conversation presentation over the current status owner, with local
   drafts and the disconnected state. Verify compact/expanded layouts, scrolling,
   keyboard focus, narrow windows, and error access with headful evidence.
2. Add exact diagnostic attachments through the existing diagnostics contract.
   Use production Rhai/API tests for a real error and a negative case where
   detailed diagnostic context is unavailable. No guessed association may pass.
3. Verify progress coalescing and terminal failure/cancellation, bounded history,
   and no ongoing context-building work while idle. Reuse existing owner tests
   where their inputs and contract are unchanged.
4. Verify hidden-panel teardown, Twin close/reopen, scene reload, and rejection of
   delayed output from a retired source. Use production Rhai tests where public
   surfaces observe the contract; reserve Rust tests for transport/lifecycle seams.
5. In a separately scoped integration, implement the AI adapter and its
   authentication decision, then test real streaming, interruption, connection
   failure, explicit draft submission, and validated simulator actions.

Preparation is complete when this draft is linked from the architecture index
and UI runbook, its local links resolve, and its ownership claims match source.
Runtime acceptance remains unclaimed until implementation and observed tests.
