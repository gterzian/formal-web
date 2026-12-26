# verification crate

The verification crate owns trace recording, TLA+ validation, and the shutdown workflow that ties them together.

- The main process starts the trace monitor, shares senders with local workers, and sends the same sender to the content and net processes after IPC bootstrap.
- Trace specs live under `verification/tla_specs/`, and recorded NDJSON logs plus TLC working files live in temporary directories that are removed after validation.
- `VerificationRun::finish()` requires all top-level `TraceSender` clones to be dropped so shutdown can observe channel closure and complete.
- Verification uses the local TLA+ Toolbox jar at `/Applications/TLA+ Toolbox.app/Contents/Eclipse/tla2tools.jar` by default.
- `./verification/verify-specs.sh` is the canonical end-to-end verification: it starts the embedder headless with TLA+ tracing, runs a WebDriver session through the trace pages under `verification/` (a page with a nested iframe, the port workflow page, a page whose canvas commits outrun a blocked content event loop, a page playing a video, a page with a pending animation frame callback, a page whose worker canvas outruns a blocked document, a page whose child navigables navigate concurrently, a page whose document load lifecycle — a head style sheet, a deferred external script, two delayed images — the Navigation model records, and a page that drives the File System workflow in a window and a dedicated worker), collects trace events, and validates all specs (Navigation, RenderingOpportunity, …) against their models. Each page is settled before the next navigation, since a page reached by the next navigation stops recording its step.
- Both verification scripts rebuild every helper they spawn (embedder, content, net, graphics); keep that list complete, since a stale helper can leave the embedder blocked in shutdown (see `AGENTS.md`, "IPC wire format consistency").
- `webdriver-screenshot-check` decodes WebDriver screenshots with the `image`
  crate, which no other target in this crate uses. It is therefore behind the
  `screenshot-check` feature (`cargo run -p verification --features
  screenshot-check --bin webdriver-screenshot-check`), so the graphics process
  — which reaches this crate through `ipc_messages` — does not compile an image
  decoder on its macOS fast path.
- `./verification/verify-navigation.sh` is the hyperlink-navigation flow: it drives one link click (`StartupExample.html` → `navigated.html`) and treats successful `Navigation` TLA+ validation as the acceptance criterion. On failure, the human-readable report includes the failing NDJSON entry, preceding context entries, and the full TLC counterexample trace.

## Specs

| Spec | Events traced (producer) | Validates |
|---|---|---|
| `Navigation` | content `ContentCreateChildNavigable`/`ContentCreateTopLevelNavigable`/`ContentCompleteNavigableCreation`/`StepsToFireBeforeUnload`, UA `UserAgentCreateNavigable`/`UserAgentCompleteNavigableCreation`/`ObtainSimilarOriginWindowAgent`/`ReuseActiveWindow`/`DestroyChildNavigable`/`Navigate`/`SetOngoingNavigation`/`CheckIfUnloadingIsCanceled`/`AbandonNavigation`/`FinalizeCrossDocumentNavigation`, and content `ParsingDone`/`DomContentLoaded`/`NothingDelaysLoad`/`DocumentLoad` for the document load lifecycle | the navigable/navigation state machine, including the two-step creation of a navigable under both initiators, several navigations in flight at once, and every document's browsing context group, origin, site and agent cluster; and the asynchronous points of each document's load lifecycle |
| `RenderingOpportunity` | UA `CreateFrame` (the navigable-creation part of the navigation path, traced from the creation paths) /`NoteUiStateUpdate` (including the next cycle's notes an animating composition makes)/`RenderingOpportunity`/`RenderStarted` (the cycle's deadline is armed at graphics), content `UpdateTheRendering`, graphics `FrameStored` (the top-level frame was stored, which is what satisfies the render cycle's deadline) / `GraphicsComputed`/`Deadline`/`OutOfBandComputed` (the event name is the composition kind, traced immediately before the frame is sent) and `FrameDropped` (a frame from a superseded cycle), UA `MissedFrame` | the render cycle documented in `user_agent/README.md` ("Rendering pipeline"): the rendering-opportunity gate, update the rendering, the three composition kinds, and the depth of the updates the user agent holds |
| `IndexedDB` | content `IDBFactoryOpen`/`IDBFactoryDeleteDatabase`/`IDBFactoryDatabases`/`IDBDatabaseTransaction`/`IDBDatabaseClose`/`IDBDatabaseCreateObjectStore`/`IDBDatabaseDeleteObjectStore`/`IDBObjectStoreCreateIndex`/`IDBObjectStoreDeleteIndex`/`IDBTransactionCommit`/`IDBTransactionAbort`/`AsynchronouslyExecuteRequest`/`AsynchronouslyExecuteRequestAgain`, net `AddToConnectionQueue`/`CreateTransaction`/`UpdateParallelStoreAndIndexSets`/`AddToParallelRequestList`/`DispatchExecuteRequest`/`BeginCommitATransaction`/`AbortATransaction`/`RecordTransactionCommitted`/`SetClosePendingFlag`/`RecordDispatchedVersionChangeEvent`/`SnapshotTheSetOfDatabases`/`DescribeDatabase`/`CompleteDescribeDatabase`/`OpenADatabaseConnection`/`DeleteADatabase`/`WaitForAllEventsToBeFired`/`UpgradeADatabase`/`ExecuteRequest`/`StartATransaction`/`WriteOutstandingChanges`/`WaitForUpgradeTransactionToFinish`/`FinishDeletingADatabase`/`CloseADatabaseConnection`/`ForceCloseADatabaseConnection`/`RequestEventFinished`/`TransactionInactive`/`AutomaticallyCommitATransaction`, content `FireUpgradeNeededEvent`/`FireEventAtOpenRequest`/`FireVersionChangeEvent`/`FireASuccessEvent`/`FireAnErrorEvent`/`FireAbortErrorAtRequest`/`AbortTransactionSteps`/`FireCompleteEvent`/`FireAbortEvent`/`FireCloseEvent`/`SettlePromise`/`ReturnFromUpgradeNeededHandler`/`ReturnFromVersionChangeHandler`/`ReturnFromSuccessHandler`/`ReturnFromErrorHandler`/`ReturnFromCompleteHandler`/`ReturnFromAbortHandler`/`ReturnFromOtherHandler`/`CleanupATransaction` | the Indexed Database state machine from `IndexedDB.tla` (the design document's model): connection queues, open/upgrade/blocking waits, upgrade transactions, request execution and transaction commit, with transaction ids aliased from the implementation's ids to the model's creation sequence |
| `MessagePort` | content `NewChannel`/`PostMessage`/`ReceiveMessage`/`Transfer`/`TransferReceive`, UA `RouteMessage`, content `RunTask` (the last two are the implementation-level routing/task events, skipped by the coarse trace consumer) | the cross-process port workflow mapped to the HTML spec's channel messaging steps: channel creation, the FIFO port message queue ordering (each `ReceiveMessage` pop is checked against the abstract queue head), and the transfer/transfer-receive transitions |
| `FileSystem` | content `StorageManagerGetDirectory`/`FileSystemDirectoryHandleGetFileHandle`/`FileSystemDirectoryHandleRemoveEntry`/`FileSystemFileHandleCreateWritable`/`WriteAChunkWithBufferSource`/`WriteAChunkWithFile`/`CloseAlgorithm`/`WriteAChunkRejectedInScript`/`WritableStreamAbort`/`FileSystemFileHandleCreateSyncAccessHandle`/`FileSystemSyncAccessHandleRead`/`FileSystemSyncAccessHandleWrite`/`FileSystemSyncAccessHandleClose`/`FileSystemFileHandleGetFile`/`BlobGetStream`/`RunTask`/`ResumeWorker`/`Unload`, net `GetDirectorySteps`/`GetFileHandleSteps`/`RemoveEntrySteps`/`CreateWritableSteps`/`WriteAChunkSteps`/`WriteCopyChunk`/`CloseAlgorithmSteps`/`AbortAlgorithmSteps`/`CreateSyncAccessHandleSteps`/`ReadSteps`/`WriteSteps`/`CloseSteps`/`GetFileSteps`/`GetStreamSteps`/`ReadChunk`/`CancelStream`/`ReleaseEnvironment` | the File System Standard state machine from `FileSystem.tla`: locators, entries and locks, writable streams, sync access handles, get stream reads, script/parallel task queues and worker resumption, in a window and a dedicated worker |

### Navigation scope

Creating a navigable takes two steps: the content process creates the
document, realm and environment settings object, and the user agent creates the
agent, browsing context, group membership and navigable record.  Which step
runs first is decided by which process started the flow.

- A content process that creates the document itself (an iframe, or
  `window.open` with an opener) sends `BrowsingContextCreationRequest`:
  `ContentCreateChildNavigable` (an iframe, with its parent navigable)
  or `ContentCreateTopLevelNavigable` (a new top-level traversable), then
  `UserAgentCompleteNavigableCreation`.
- The user agent that starts the flow (the initial traversable, an anchor
  target, `window.open` with noopener) creates the agent and sends
  `Command::CreateBrowsingContextDocument` to it: `UserAgentCreateNavigable`
  then `ContentCompleteNavigableCreation`.

`Navigate` is traced by the user agent's navigate algorithm and the
model gates it on the navigable's user-agent step.  For a content-initiated
creation that also means the content document step ran first.  For a
user-agent-initiated creation the navigable can be navigated while its
document's content-side command is still in flight: the user agent queues that
command before the navigation, so the document exists in the agent's content
process before any document the navigation creates, and the model records the
code's order rather than gating navigation on the document step.

Several navigations can be in flight at once.  A navigable's ongoing
navigation is a single navigation id that a newer navigation replaces
([`navigate`](https://html.spec.whatwg.org/#navigate) step 21), so an older
navigation still fetching or waiting for beforeunload finds its continuation
stale: `navigate` step 25.2 after the beforeunload check,
[`attempt to populate the history entry's document`](https://html.spec.whatwg.org/#populating-a-session-history-entry)
step 5.1 after the fetch, and the finalize path's stale-continuation guard.
Each of those traces `AbandonNavigation`; the model marks that navigation
aborted and leaves the newer navigation's ongoing id alone.  A navigation is
abandoned at most once, since the three checks run in sequence.
`verify-specs.sh` records concurrent navigations with
`verification/concurrent-navigation-trace-page.html`: two child navigables
navigate while each other's navigation is in flight, and a third navigates
twice in one task so the first navigation is abandoned by the second.

The destination document's agent is fixed while the user agent handles the
navigation response, which is one step
([`attempt to populate the history entry's document`](https://html.spec.whatwg.org/#attempt-to-populate-the-history-entry's-document))
and one action:

- `AttemptToPopulateTheHistoryEntrysDocument` runs
  [`obtain a browsing context to use for a navigation response`](https://html.spec.whatwg.org/#obtain-browsing-context-navigation)
  and the document-owning steps of
  [`initialise the document object`](https://html.spec.whatwg.org/#initialise-the-document-object).
  Step 9.2 keeps the navigable's browsing context and group; step 10's Window
  reuse keeps the active document's agent cluster and step 11.4 obtains a
  similar-origin window agent for the origin.  The traced placement events
  (`ObtainSimilarOriginWindowAgent`, `ReuseActiveWindow`) mark which branch ran.
- Step 10 of that algorithm is the browsing context group switch: a new group,
  a new agent cluster and a new top-level browsing context and document, with
  the navigable moving to the new group and the opener relationships that
  pointed at it dropped.  No trace exercises it, because `swapGroup` stays
  false until COOP is computed.

### Browsing context groups and agent clusters in the model

Each navigable carries its origin, site and agent cluster.  The model also
keeps each group's top-level browsing context set and site→cluster map, and
each cluster's site and group.  `UserAgentCreateNavigable` creates a group and
its first cluster (when the user agent starts the creation),
`UserAgentCompleteNavigableCreation` joins the creator's group and records the
cluster the origin resolved to there, and
`AttemptToPopulateTheHistoryEntrysDocument` puts a later document on a cluster
of the same group unless the response swaps the group.  The group changes only for a COOP
enforcement result, which the code does not compute yet.

Origins and sites are trace atoms.  Every opaque origin serializes as `null`,
so the producers trace `partition_key()` and `identity_key()` instead and the
model compares those strings.  A cluster is keyed by site (an origin-keyed
cluster needs an `Origin-Agent-Cluster` request, which the code does not
compute), so two same-site cross-origin documents share a cluster.
`DocumentsInAClusterShareSite` states that guarantee: documents sharing an agent
cluster share a site.  The spec makes them same origin only for an origin-keyed
cluster, and two same-origin documents can still be in different agents when
they are in different browsing context groups.

`DestroyChildNavigable` empties a destroyed group's top-level browsing context set
and keeps its site→cluster map, so the group is never reused.  The spec's agent
cluster map is a weak map whose entries disappear with their clusters; the
model keeps the map entries for the life of the run.

A sandboxed creation is not modeled.  `ContentCreateChildNavigable` and
`ContentCreateTopLevelNavigable` require the creation origin to be the
creator's, so an opaque-origin (sandboxed) child or popup — a new agent cluster
in its own process — has no base action, and a trace that records one fails
validation.  The verification pages create same-origin children only.

### Document load scope

`Navigation` models each document's load lifecycle from the moment the user
agent places a navigation response on a navigable to
`finalize a cross-document navigation`.  It models the asynchronous points,
not each step of the code:

| Action | Async point |
|---|---|
| `ParsingDone` | parsing stops and `the end` starts; a parse-time fetch may leave the load event delayed |
| `DomContentLoaded` | the task `the end` step 8 queues fires `DOMContentLoaded` |
| `NothingDelaysLoad` | the spins of steps 9 and 10 end: no script can run later and nothing delays the load event any more |
| `DocumentLoad` | the task step 11 queues fires `load`, after the `DOMContentLoaded` task it shares a queue with |

`DocumentLoad` requires `DomContentLoaded` and no load event delay, so the
model checks that `load` never precedes `DOMContentLoaded`;
`InteractiveDocumentCompletes` is the liveness property: a document that
stopped parsing and fired `DOMContentLoaded` eventually completes.

`AttemptToPopulateTheHistoryEntrysDocument` records the destination document
itself (it places the document on the navigable, in phase `parsing`).  The
model's `FinalizeCrossDocumentNavigation` requires the document to be
`complete`: the user agent finalizes after the content process reported the
load, which is the order the code runs.

### Actions and their spec algorithms

Each model action names the algorithm it runs and carries that algorithm's
anchor as a comment above its definition.

| Action | Spec algorithm |
|---|---|
| `ContentCreateChildNavigable` | `create a new child navigable` step 3, which runs the content half of `creating a new browsing context and document` |
| `ContentCreateTopLevelNavigable` | `creating a new auxiliary browsing context and document` step 4, which runs the content half of `creating a new browsing context and document` |
| `UserAgentCreateNavigable` | `creating a new browsing context group and document` |
| `UserAgentCompleteNavigableCreation` | `creating a new browsing context and document` steps 1, 9 and 23 in the user agent |
| `ContentCompleteNavigableCreation` | `creating a new browsing context and document` steps 10, 13, 15 and 22 in content |
| `AttemptToPopulateTheHistoryEntrysDocument` | `attempt to populate the history entry's document`: `obtain a browsing context to use for a navigation response` (step 9.2, or step 10's group switch) and `initialise the document object` steps 10 and 11.4 |
| `DestroyChildNavigable` | `destroy a child navigable` |
| `Navigate` | `navigate` step 7, which creates the navigation id |
| `SetOngoingNavigation` | `navigate` step 21 |
| `StepsToFireBeforeUnload` | `steps to fire beforeunload` |
| `CheckIfUnloadingIsCanceled` | `check if unloading is canceled`, with `navigate` step 25.2 continuing unless it aborts or a newer navigation replaced the ongoing navigation |
| `AbandonNavigation` | `navigate` step 25.2 and `attempt to populate the history entry's document` step 5.1, which abort a navigation whose navigable's ongoing navigation changed |

### IndexedDB scope

`IndexedDB.tla` models the Indexed Database parallel and event-loop algorithms.
TLC checks the transaction scheduling liveness property `LiveTransactionsStart`
over `LivenessSpec` with `IndexedDBLiveness.cfg`: a reduced action set
(open/upgrade, transaction lifecycle, parallel-queue and task dispatch, without
request or data branches) and minimal universes.  The `CanStart` constraints
allow overlapping read-only transactions to start together while a
read/write transaction waits for earlier overlapping transactions, and include
the SQLite single-writer rule, so a read/write transaction waits only for
another writer that has started; waiting for every unfinished writer would
deadlock two read/write transactions and make `LiveTransactionsStart` fail.
`CanDispatchRequest` orders request dispatch across overlapping transactions
in creation order, so read-only transactions still run concurrently while an
earlier transaction's unprocessed request dispatches first.  The recorded
events are replayed against the model by `IndexedDBTrace.tla`;
`verification/indexeddb-trace-page.html` opens database `d1`, creates object
store `s1` and adds one record during `upgradeneeded`, lets the upgrade
transaction commit, aborts a transaction, opens a database and runs a read/write
transaction followed by two empty read-only transactions (whose `complete`
events must stay in creation order), closes a connection during an upgrade
(which must fail the open request with `AbortError`), and runs two
`about:srcdoc` environments that open a shared database.  `IndexedDB.tla`'s
`DispatchExecuteRequest` requires `CanDispatchRequest(tx)` and
`WriteOutstandingChanges` requires `CanCommit(tx)`, so trace validation rejects
an event where a later overlapping transaction dispatches a request or commits
before an earlier live overlapping transaction on the same database has
finished its corresponding step, including read-only transactions;
disjoint-scope transactions start and complete independently.  Content records script calls and the task and
handler-return actions, recording each environment by its document id; net
records the parallel steps and message processing.  Script-call events,
task-dispatch events, handler-return events and net events are named after the
Indexed Database algorithm or model action they run; each method records a
trace event for the specific model action it performs (`AddToConnectionQueue`,
`CreateTransaction`, `FireVersionChangeEvent`, `ReturnFromSuccessHandler`, and
so on) rather than a generic queue processing or task-dispatch event.  The
transaction request list lives on the parallel side: content sends
`TransactionInactive` when an event finishes or cleanup deactivates a
transaction, net removes the request from the list, and net starts
`AutomaticallyCommitATransaction` when the list is empty.  The manager
dispatches a request's operation to the database worker through
`DispatchExecuteRequest`, which records the request as in flight once it is at
the head of the transaction's unprocessed request list, and `ExecuteRequest`
runs when the worker returns.  In the base model each request is processed once
and schema changes per upgrade transaction are capped (`MaxSchemaChanges`), so
repeated cursor re-execution is left to the trace consumer's recording.
`CleanupATransaction` models the script-side cleanup around control returning
to the event loop.  For a task that finalizes script state without firing an
event (the abort finalize task and a skipped versionchange event),
`AbortTransactionSteps` or `FireVersionChangeEvent` is traced without a return
action, matching the model's `NoDispatch` actions.  `OpenADatabaseConnection`
and `DeleteADatabase` collect the versionchange targets and queue their tasks in
the same action: the continuation has no asynchronous boundary between them, so
a separate action would allow interleavings the code cannot produce.  The
content process's shared counter gives each factory's open requests, requests,
promises and transactions distinct ids, and an upgrade transaction reuses its
open request's id (which is also its connection id).  Every id in the recorded
args is prefixed with the owning factory's UUID so ids from different content
processes do not collide; the trace consumer then renumbers each kind's code
ids into the model's id universes in trace order and passes `tx_alias`, the set
of `<<code id, model id>>` pairs populated when the model's
`UpgradeADatabase` or `IDBDatabaseTransaction` action creates a transaction.
Content sends `TransactionCommitted` when step 2.5.2 sets a transaction's state
to finished and before firing its `complete` event, so net records the commit
and runs `WaitForUpgradeTransactionToFinish` before a `complete` handler's new
transaction can reach the parallel side.  The trace consumer also accepts the
`IDBFactoryDatabases`, `IDBDatabaseClose`, `IDBObjectStoreDeleteIndex`,
`IDBTransactionAbort`, `AsynchronouslyExecuteRequestAgain`,
`FinishDeletingADatabase`, `ForceCloseADatabaseConnection` and
`CloseADatabaseConnection` actions, and TLC checks the base model's invariants
from `IndexedDBTrace.cfg` at every replay step.  Opaque `file:` origins are
given their own storage key so the `file:` verification page and its srcdoc
children can use IndexedDB.

### MessagePort scope

The trace consumer replays the recorded events against `MessagePort.tla`,
which maps one-to-one to the HTML spec's channel messaging steps
(`NewMessageChannel` = entangle, `PostMessage` = step 7 of the message port
post message steps, `ReceiveMessage` = the message task firing,
`Transfer`/`TransferReceive` = the transfer steps).  The fine-grained routing
queue and per-event-loop task queues of `MessagePortExtraFG.tla` (the
refinement model; `MessagePortFG.tla` is the finite-state variant) are an
implementation detail: the abstract `MessagePort` model's per-port queue
preserves the FIFO ordering the message tasks must respect, and the
`ReceiveMessage` trace carries the popped message id so the consumer checks
the pop against the queue head.

`verification/messageport-trace.html` drives the actions in the
verification session: it creates channels, delivers messages directly, runs
the multi-transfer ordering flow of
`Channel_postMessage_with_transfer_incoming_messages.any.js` (messages
posted at each transfer step are received in post order), and delivers
through a transferred port.  The content processes trace
`NewChannel`/`PostMessage`/`ReceiveMessage`/`Transfer`/`TransferReceive`,
the user agent traces `RouteMessage`, and `RunTask` (the physical task
handling) is traced by the content processes; the coarse consumer skips the
latter two event kinds.

### RenderingOpportunity scope

The model tracks the frame-production cycle per **top-level traversable** and
its **child frames** (iframes). `RenderingOpportunity` and the composition
actions (`GraphicsComputed`, `Deadline`, `OutOfBandComputed`) only ever fire for
top-levels (the embedder sends `frame_needed` for webviews; the graphics process
traces the composition action its kind names before it sends the frame), while
`NoteUiStateUpdate`/`UpdateTheRendering` are traced for every frame. The
pipeline itself is documented in `user_agent/README.md` ("Rendering pipeline");
this section covers what the trace model records.

Frames are created dynamically by the `CreateFrame` action: the initial
top-level traversable (parent `NoParent`) and iframes (parent is an existing frame)
can be born at any time. The browsable context creation paths' graphics-relevant
part is therefore traced for this spec too as `CreateFrame`, so the model's
frame set grows from the trace alone.
The verification session (`verify-specs.sh`) navigates through
`verification/iframe-trace-page.html`, which embeds a cross-site `file://`
iframe containing a leaf iframe, so the child rendering path and the removal of
a subtree are actually traced and validated; its `deadline-trace-page.html` and
`outofband-trace-page.html` record the deadline and out-of-band composition
kinds, and `animating-trace-page.html` keeps an animation frame callback
pending so every composed frame notes the next cycle (the only way animated
content reaches the model).

A render cycle is numbered: the user agent stamps the number on the updates it
queues, content carries it on the frames it paints, and graphics drops a frame
whose cycle a newer one superseded (`FrameDropped`). Only a composition that
presents the top-level content frame advances the number. A cycle whose update
stays outstanding past the user agent's timeout is a missed frame: the user
agent stops waiting for it, drops the cycle and starts the next one
(`MissedFrame`), so the abandoned cycle's late frames are dropped instead of
composing. Frames are accounted for as presented (`GraphicsComputed`) or
dropped (`FrameDropped`), which is what keeps the pipeline bounded.

The model keeps its state space finite with a cap (`CommandDepth`) on the
updates content was sent and has not run, and a `Done` action that stutters
once every cap is hit: the real pipeline has no such cap, so a trace that
overflows it fails validation. The base-model configuration caps the frame
universe at one top-level and one child (`RenderingOpportunity.cfg`) to keep
the invariant and liveness check fast; the trace validation uses every frame
id the trace references and a larger `TraceCommandDepth`, because a document
that blocks its event loop while out-of-band layers keep arming cycles builds
a deeper backlog than the base model's cap.  A page with more concurrent child
navigables deepens that backlog again: when a trace overflows the bound, raise
`TraceCommandDepth` in `render_rendering_opportunity_trace_module` — the bound
is a replay cap, not a property of the pipeline.

### RenderingOpportunity remaining work

The model's counters are relative to the last paint: a paint rebases them by
the compositions it consumed (the embedder presents what was composed), which
is what keeps them within `CommandDepth` across a long trace.

What graphics composes out of band depends on environment state the model does
not carry: `Deadline` needs a changed out-of-band layer (a video frame or a
worker's canvas commit) and `OutOfBandComputed` needs one to present.  The
model's cycle flag is arm-and-clear: `RenderStarted` arms it and `FrameStored`
or a composition clears it.  Neither `Deadline` nor `OutOfBandComputed` carries
a state guard: graphics decides the composition when its trigger arrives (a
deadline expiring, a `ComposeOutOfBand` command with no deadline armed) and
delivers it once the GPU finishes, which can be after the trigger's state
changed — a deadline composition can follow the update it was decided for, and
an out-of-band composition decided before `RenderStarted` can be traced after
it.  The trace carries only the delivery.

The recorded session's pages do not miss a frame, so `MissedFrame` is only
checked by the base model. A miss needs a cycle's wait to stay unserved for the
user agent's timeout with a paint after it, and the session's pages either
finish in time or have a dirty out-of-band layer: the deadline composition ends
the wait and starts the next one, so an out-of-band-animated page keeps the
pipeline alive while its content event loop is blocked and never misses.

`FrameDropped` has no session coverage yet. A page whose worker-driven
offscreen canvas keeps arming cycles while the document blocks its event loop
records drops, but its trace does not replay: content falls far enough behind
that the model's counter abstraction stops matching. The counters are relative
to the last paint (`composed` is rebased at each one) while content's backlog is
a task queue that a paint does not shrink, so a deep backlog makes the model
run out of `queued` commands that content still owes (`UpdateTheRendering` with
nothing left to render). Closing that needs the model to carry the backlog
without the paint rebase, or a content-side bound on queued commands.

The base model passes its invariants (`TypeOK`, `QueuedLeadsRendering`,
`RenderingLeadsComposed`, `DoubleBufferBound`, `PendingUpdateLeadsComposition`)
and the `UiStateUpdatesServiced` liveness property.

A capture occasionally fails `GraphicsComputed`'s guard
(`rendering_updated > composed`): one `GraphicsComputed` arriving after the
update it belongs to was already composed.  It failed once in six consecutive
captures of the same pages, with the failing entry among a run of
`NoteUiStateUpdate`s at startup, and passed all other runs; the cause was not
investigated.  `UiStateUpdatesServiced` and the counters are the model's, so a
second composition for one update has no state to match.

The model abstracts all UI state update notes into `NoteUiStateUpdate` and
relies on `RenderingOpportunity` fairness to eventually service a batched
update, so it does not distinguish a cross-origin content change arriving out
of band (the graphics-side `CompositionChanged` that notes a non-top-level
frame) from any other note. The model batches the whole hierarchy, while the UA
drains each navigable independently (see `user_agent/README.md`, "Rendering
pipeline"). Expressing that recovery in the model would need a distinct
`CompositionChanged`-style note event and a `request_next_frame` recovery
action, and is deferred.

### FileSystem scope

`FileSystem.tla` models the script objects on the content side and the parallel
state on net, joined by `fileSystemQueue` and per-environment task queues.
Each realm (window or dedicated worker) has its own file system environment id,
which every `FileSystem` trace event carries as its first argument; the trace
consumer's `TraceEnvironments` is the set of ids in the trace and
`TraceWorkers` comes from the sync-access-handle script events.  Code ids for
entries, writable streams, access handles, readable streams and promises are
code-local counters, so the trace data renderer renumbers them to the model's
1-based id spaces in event order; file handles are found by environment and
name, and `File` script objects by environment, entry and version.

Content traces script calls before sending their request to net (the script
actions), traces `RunTask` when a `FileSystemTask` runs on the window or worker
event loop, `ResumeWorker` after a synchronous reply returns, and `Unload`
when a document or worker tears down before sending `ReleaseEnvironment`.  Net
traces each file system queue step before queueing its task back to content,
each `ReadChunk` before sending a stream chunk task, `CancelStream` when a
cancelled stream releases its entry lock, and `ReleaseEnvironment` when the
request arrives.  A get-stream reader takes a shared lock on its file entry and
keeps it until the last chunk, an error, cancellation, or environment release;
the model's `LocksMatchHolders` counts those readers.  Net's `GetDirectorySteps`/`GetFileHandleSteps`/
`CreateWritableSteps`/`CreateSyncAccessHandleSteps` events carry the code id
the request created so the renderer can renumber later references.

The model omits subdirectories, directory iteration, `resolve()`,
`isSameEntry()`, `getDirectoryHandle()`, `seek` and `truncate`, so those
operations produce no `FileSystem` trace events and the verification page
uses only modeled operations.  The model's file data is a sequence of abstract
chunks (one per write), while code's get stream chunks bytes by 64 KiB; a file
streamed after more than one write therefore has a different chunk count than
the model's `ReadChunk` actions.  The verification page writes a single chunk
to the file it streams.  `verification/filesystem-trace-page.html` drives the
window workflow (getDirectory, getFileHandle, createWritable with buffer and
File chunks, close, rejected write, abort, getFile, get stream, removeEntry)
and a data-URL dedicated worker that creates a sync access handle and runs
write, read and close.

### Adding a spec

1. Write `{Name}.tla` (the model) and `{Name}Trace.tla` (the trace consumer) plus `{Name}.cfg` / `{Name}Trace.cfg` in `verification/tla_specs/`. Discovery is automatic from the flat `.tla` files.
2. Emit events from code with `verification::tla_log!(tracer, -> "{Name}", "Event", args...)`; content realms use the spec-parameterized `content/src/js/platform_objects.rs` helpers (`log_tla_event`, `log_tla_event_with_environment`). Trace helpers stay general across specs — pass the spec and event at the call site instead of adding a per-spec or per-event wrapper. Producers holding a `TraceSender`/`TLATracer` are the UA, content processes, the graphics process, and the embedder apps. A producer that owns the state a composition decides traces it before sending the message that reports it: a stamp taken after the send can land behind the receiver's own events on the shared clock.
3. For specs whose event args need TLA+ numeric types (e.g. generation counters), extend `collect_trace_ids_for_spec` / `render_trace_data_module_for_spec` in `verification/src/validate.rs` with a custom event renderer (see `render_gpu_rendering_trace_event`, which renders generation/region args as integer literals).
4. `./verification/verify-specs.sh` picks the new spec up automatically; a `CHECK {Name} ... OK` line means the recorded trace is consistent with the model.

### Spec file style

- The `.tla` model files carry **no prose**: at most a one-line comment stating the
  reason the spec exists. The model's definitions, action names, and invariants
  are the documentation — explanatory paragraphs about the modeled system live in
  this README and the owning feature's README, not in the spec.
- **Every base model is a capped instance, one config per spec.**  Keep every
  constant universe at **two or more ids** — a one-id universe hides the
  ordering and aliasing the model exists to check — and cap the graph by
  removing re-entrancy instead of shrinking a universe: `Navigation.cfg`
  gives a navigable one navigation (`MaxNavigationsPerNavigable`) and retires
  a destroyed navigable's id, so creation and destruction cannot repeat.  The
  trace consumer's config takes its universes from the recording and allows
  the navigations the recording contains.  Unbounded input is the trace
  consumer's job.

- **A liveness check gets its own reduced action set and config.**  TLC
  explores a temporal property over the entire reachable state graph, so
  attaching a liveness check to the full safety model (all actions and constant
  universes) makes TLC run for minutes over hundreds of thousands of states
  even after shrinking the constants.  Keep the full `Next`/`Spec` and
  invariants for safety, and define a `*Next`/`*Spec` (for example `LivenessNext` /
  `LivenessSpec` in `IndexedDB.tla`) whose actions include only those required
  to check the liveness property, with a separate liveness config.  Universes
  the property does not distinguish (one environment, storage key and database
  for a per-transaction liveness property) may be collapsed in the liveness
  config, and the state count must stay small enough to finish in seconds;
  re-run the liveness config when adding an action to its reduced next relation.

### TLA+/TLC gotchas (all confirmed with the bundled tla2tools.jar)

- TLC evaluates a module's **`Symmetry`** operator when another module
  instantiates it (`Base == INSTANCE Navigation`), even if the config does not
  select it.  `Permutations` over the trace model's atom sets — one atom per id,
  site and origin in the recording — is then enumerated before the first step
  and trace validation appears to hang (nine site atoms is already hundreds of
  thousands of sequences).  A model that a trace consumer instantiates therefore
  carries no `Symmetry` operator; the capped base model stays small without it
  (183k distinct states).

- The macOS `/usr/bin/java` stub may fail to locate an installed JVM (e.g. under a
  restrictive sandbox). The verifier resolves `$JAVA_HOME/bin/java` when `JAVA_HOME`
  is set, so point it at a JDK home (e.g. `/Library/Java/JavaVirtualMachines/temurin-21.jdk/Contents/Home`)
  instead of relying on launch-services discovery.

- The TLC **config parser** accepts only simple constant values: numbers,
  identifiers, strings, and sets. It rejects function-constructor `|->` syntax,
  tuples `<<>>`, and a trailing `====` line. To give the model a function-valued
  configuration (e.g. a hierarchy), make the universe a plain set constant and
  derive the function as an operator in the module, or make it a variable that
  the actions grow.
- TLC's `EXCEPT` does **not** add new domain elements: `[f EXCEPT ![x] = v]`
  with `x \notin DOMAIN f` warns and leaves `f` unchanged. When an action grows
  a function's domain, rebuild the function explicitly over the new domain
  (e.g. `[g \in live' |-> IF g = f THEN ... ELSE f[g]]`).
- TLC cannot quantify **temporal formulas** over a variable set
  (`\A f \in live: WF_vars(...)` fails at parse/evaluation time). Quantify over
  a constant universe with a live guard, and keep the per-frame state total
  over that universe (default values for not-yet-created elements) — applying
  a function outside its domain is a hard TLC error, not a disabled action.
- TLC2 resolves operator definitions in order of appearance — no forward
  references (relevant when generating trace-data modules: define the
  referenced operators before the operators that use them).
- Every action must list every variable it does not assign in `UNCHANGED`,
  including ones it only reads; TLC errors on a successor state it cannot
  fully specify.
- The `f \in live` guard also protects the trace consumer: a trace event
  referencing a frame that was never created fails the validation at that
  entry (deadlock at that state) instead of crashing TLC.

### Model fidelity lessons

These hold for every action added to a trace model:

- **A variable no event can set is a hole in the model.** An `animating` flag
  that no trace event sets lets animated pages diverge from the model in a way
  that only surfaces as a rejected trace. The animation state is carried by the
  `NoteUiStateUpdate` events an animating composition queues for the next cycle.
- **Clear state where the code clears it.** Graphics satisfies the render
  cycle's deadline when the top-level frame is *stored* (`FrameStored`), not
  when content runs the update: a deadline composition between those two points
  is real, and the model rejected it while it treated `UpdateTheRendering` as
  the end of the wait.
- **A composition can be delivered later than it was decided.** Graphics marks
  a deadline composition when the deadline expires — and an out-of-band
  composition when `ComposeOutOfBand` arrives with no deadline armed — and
  delivers it once the GPU finishes, so `Deadline` and `OutOfBandComputed`
  carry no state guard; their effects are gated the way the user agent gates
  them (an update a composition released is what leaves batched notes to
  service).
- **Follow the code's order when a navigable is destroyed.** The user agent
  removes the traversable it was told about and destroys the document (and its
  descendants) from there, so `DestroyChildNavigable` removes the subtree and the
  descendants' own removal events are consumed as already applied.
- **A trace that overflows a model bound is the bound's problem if the code is
  right.** `TraceCommandDepth` is a replay bound, not a property of the
  pipeline: it has to exceed the deepest backlog the recorded pages reach.