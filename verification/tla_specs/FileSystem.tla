----------------------------- MODULE FileSystem -----------------------------
(***************************************************************************)
(* A model of the File System Standard, https://fs.spec.whatwg.org/, with  *)
(* "get stream" from the File API, https://w3c.github.io/FileAPI/, and the *)
(* writable stream error paths of https://streams.spec.whatwg.org/, as     *)
(* formal-web implements them.                                             *)
(*                                                                         *)
(* Each definition links to the algorithm it models. "Step N" is the       *)
(* numbering of that algorithm's list, nested steps as N.M. Quoted words   *)
(* are fragments of the steps. "Discrepancy:" marks a place where the      *)
(* model departs from the standard, with the reason.                       *)
(*                                                                         *)
(* STRUCTURE                                                               *)
(* Script objects (FileSystemDirectoryHandle, FileSystemFileHandle,      *)
(* FileSystemWritableFileStream, FileSystemSyncAccessHandle, File and      *)
(* ReadableStream) are owned by event loops. Parallel state (locators,     *)
(* entries, writable streams, access handles and reads) is what the        *)
(* standards work on "in parallel". The two sides share no state and refer *)
(* to each other by id. Script calls change script objects and add         *)
(* messages to the file system queue. Parallel steps change parallel state *)
(* and add tasks to task queues.                                           *)
(*                                                                         *)
(* Actions are named after the method or algorithm of the standard that    *)
(* they model.                                                             *)
(*                                                                         *)
(* ABSTRACTIONS                                                            *)
(* The bucket file system is one root directory holding files. An element  *)
(* of a file's data stands for a chunk of bytes. A File refers to a whole  *)
(* file. Left out: subdirectories, resolve, iteration, move, seek,         *)
(* truncate, getSize, flush, slice, serialization, and                    *)
(* permissions, which always grant in a bucket file system. There is one   *)
(* storage key.                                                            *)
(*                                                                         *)
(* Quoted fragments are from the File System and Streams Standards         *)
(* (WHATWG, CC BY 4.0) and the File API (W3C Software and Document         *)
(* License).                                                               *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    \* Windows and dedicated workers, and which of them are workers.
    Environments,
    Workers,
    \* File names in the root, chunk values, and the most chunks a file holds.
    Names,
    Values,
    MaxLength,
    \* Bounds that keep the state space finite.
    MaxEntries,
    MaxPromises,
    MaxSyncCalls,
    MaxWritables, MaxAccessHandles, MaxFiles, MaxStreams,
    MaxUnloads,
    \* Switches: a shorter start, and our release on sink failure.
    Preopened,
    ReleaseOnSinkFailure

VARIABLES
    \* Parallel state
    locators,        \* file system locators
    entries,         \* file entries, with their locks
    writables,       \* parallel side of each FileSystemWritableFileStream
    accessHandles,   \* parallel side of each FileSystemSyncAccessHandle
    reads,           \* running "get stream" reads
    releasedEnvironments,

    \* Script objects
    fsDirectoryHandles,    \* FileSystemDirectoryHandle
    fsFileHandles,         \* FileSystemFileHandle
    fsWritables,           \* FileSystemWritableFileStream
    fsSyncAccessHandles,   \* FileSystemSyncAccessHandle
    blobFiles,             \* File
    readableStreams,       \* ReadableStream of a File
    promises,              \* promises returned by methods and sink algorithms
    alive, paused,         \* the event loops themselves

    \* Communication
    fileSystemQueue,  \* messages from event loops to parallel steps
    taskQueues,       \* environment -> sequence of queued tasks
    syncReply,        \* what each paused worker receives

    \* Bound, and history read by properties only
    syncCount, history, copies

parallelState == << locators, entries, writables, accessHandles, reads,
                    releasedEnvironments >>
scriptObjects == << fsDirectoryHandles, fsFileHandles, fsWritables,
                    fsSyncAccessHandles, blobFiles, readableStreams, promises,
                    alive, paused >>
communication == << fileSystemQueue, taskQueues, syncReply >>
vars == << parallelState, scriptObjects, communication, syncCount, history,
           copies >>

\* Finite id spaces. An id is never reused.
EntryIds == 1..MaxEntries
WritableIds == 1..MaxWritables
AccessIds == 1..MaxAccessHandles
FileIds == 1..MaxFiles
StreamIds == 1..MaxStreams
PromiseIds == 1..MaxPromises
\* One locator for the root directory and one for each file name, and one file
\* handle for each environment and name. 0 stands for null.
LocatorIds == 1..(Cardinality(Names) + 1)
FileHandleIds == 1..(Cardinality(Environments) * Cardinality(Names))

\* Identifiers are handed out in increasing order.
IsNext(id, ids, IsUsed(_)) ==
    /\ ~IsUsed(id)
    /\ \A other \in ids : other < id => IsUsed(other)

\* The contents a file or buffer can have: a sequence of chunk values.
Data == UNION { [1..n -> Values] : n \in 0..MaxLength }

\* Chunk values are interchangeable.
Symmetry == Permutations(Values)

-----------------------------------------------------------------------------
(* Values.                                                                 *)

\* A message on the file system queue, or a task on a task queue.
\*   https://fs.spec.whatwg.org/#file-system-queue
\*   https://html.spec.whatwg.org/multipage/webappapis.html#task-queue
\*   type     the queued steps or task that handle it
\*   env      the sending environment, or the one that runs the task
\*   call     the promise to settle, 0 when there is none
\*   id       a stream id, access handle id or reader id
\*   name     a file name
\*   locator  a signed file system locator
\*   flag     "create", "keepExistingData", or "data is a file reference"
\*   data     chunk values
\*   entry, version   a file reference
\*   error    the DOMException name, or "none"
Msg(type, env) ==
    [type |-> type, env |-> env, call |-> 0, id |-> 0, name |-> "",
     locator |-> 0,
     flag |-> FALSE, data |-> <<>>, entry |-> 0, version |-> 0,
     error |-> "none"]

\* The result handed to a paused worker. It stands for the variables that a
\* synchronous method reads once "Pause" returns, such as lockReleased in
\* https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-close
NoReply == [ready |-> FALSE, ok |-> FALSE, data |-> <<>>]
Reply(ok, data) == [ready |-> TRUE, ok |-> ok, data |-> data]

\* A file entry: https://fs.spec.whatwg.org/#file
\*   present  the entry is a child of the root directory
\*   name     https://fs.spec.whatwg.org/#entry-name
\*   data     https://fs.spec.whatwg.org/#file-entry-binary-data
\*   version  counts changes to data. It stands for the File API snapshot state,
\*            https://w3c.github.io/FileAPI/#snapshot-state
\*   lock     https://fs.spec.whatwg.org/#file-entry-lock
\*   count    https://fs.spec.whatwg.org/#file-entry-shared-lock-count
\* "modification timestamp" and "query access" are left out.
AbsentEntry ==
    [used |-> FALSE, present |-> FALSE, name |-> "", data |-> <<>>,
     version |-> 0, lock |-> "open", count |-> 0]

\* A new child of the root, as created by getFileHandle() steps 5.5.6 to 5.5.10:
\* "Let child be a new file entry" with an empty byte sequence.
NewEntry(name) ==
    [used |-> TRUE, present |-> TRUE, name |-> name, data |-> <<>>,
     version |-> 1, lock |-> "open", count |-> 0]

\* Parallel state of a writable stream, keyed by stream id.
\*   entry  what [[file]] stands for
\*   data   the stream's [[buffer]], kept in a swap file
\*   seek   the stream's [[seekOffset]]
\* https://fs.spec.whatwg.org/#filesystemwritablefilestream
NoSwap == [open |-> FALSE, env |-> CHOOSE e \in Environments : TRUE,
           entry |-> 0, data |-> <<>>, seek |-> 0,
           copyActive |-> FALSE, copyEntry |-> 0, copyVersion |-> 0,
           copyPos |-> 0]

\* Parallel state of a sync access handle: the entry its [[file]] stands for.
\* https://fs.spec.whatwg.org/#api-filesystemsyncaccesshandle
NoAccess == [open |-> FALSE, env |-> NoSwap.env, entry |-> 0]

\* Parallel state of a running "get stream": the file reference being read and
\* the number of chunks already read.
\* https://w3c.github.io/FileAPI/#blob-get-stream
NoReader == [active |-> FALSE, env |-> NoSwap.env, entry |-> 0,
             version |-> 0, position |-> 0, held |-> FALSE, failed |-> FALSE]

\* Script side of a FileSystemWritableFileStream.
\*   https://fs.spec.whatwg.org/#api-filesystemwritablefilestream
\* state is "none", "open", "aborting" (abort() waits for a write in flight),
\* "errored" or "closed". These fold the states of
\*   https://streams.spec.whatwg.org/#writablestream-state
\* busy names the sink algorithm in flight. A stream runs one at a time, because
\* step 6 of "create a new FileSystemWritableFileStream" sets highWaterMark to 1.
NoWritable == [state |-> "none", env |-> NoSwap.env, busy |-> "none"]

\* Script side of a FileSystemSyncAccessHandle: its [[state]].
\* https://fs.spec.whatwg.org/#api-filesystemsyncaccesshandle
NoHandle == [state |-> "none", env |-> NoSwap.env]

\* Script side of a File from getFile(). It holds a file reference in place of the
\* "underlying byte sequence", and version is the File's snapshot state.
\* https://w3c.github.io/FileAPI/#file-section
NoFile == [used |-> FALSE, env |-> NoSwap.env, entry |-> 0, version |-> 0]

\* Script side of the ReadableStream returned by "get stream": the chunks that
\* have been enqueued, and whether it is readable, closed or errored.
\* https://w3c.github.io/FileAPI/#blob-get-stream
NoStream == [state |-> "none", env |-> NoSwap.env, entry |-> 0,
             version |-> 0, chunks |-> <<>>]

-----------------------------------------------------------------------------
(* Operators.                                                              *)

\* A file system locator, https://fs.spec.whatwg.org/#file-system-locator
\*   created  net has created and signed it
\*   kind     "directory" or "file"
\*   root     the opaque string of the bucket file system
\*   path     the segments from the root, the first being the empty string
\* A message or handle holding a locator's id stands for holding a signed copy.
NoLocator == [created |-> FALSE, kind |-> "directory", root |-> "", path |-> <<>>]
Locator(kind, path) ==
    [created |-> TRUE, kind |-> kind, root |-> "bucket", path |-> path]
RootLocator == Locator("directory", <<"">>)
ChildLocator(name) == Locator("file", <<"", name>>)

\* "Enqueue the following steps to the file system queue".
\* https://fs.spec.whatwg.org/#file-system-queue
EnqueueToFileSystemQueue(message) ==
    fileSystemQueue' = Append(fileSystemQueue, message)

\* An environment runs script while it is loaded and its thread is not paused.
CanRun(env) == alive[env] /\ ~paused[env]

HoldsFileHandle(env, h) ==
    fsFileHandles[h].created /\ fsFileHandles[h].env = env

\* A promise, the result of "Let result be a new promise".
\*   env    its event loop
\*   state  "pending", "resolved" or "rejected"
NoPromise ==
    [created |-> FALSE, env |-> CHOOSE e \in Environments : TRUE,
     state |-> "pending"]
NextPromise ==
    CHOOSE p \in PromiseIds :
        IsNext(p, PromiseIds, LAMBDA o : promises[o].created)
NewCall(env) ==
    /\ \E p \in PromiseIds : ~promises[p].created
    /\ promises' = [promises EXCEPT ![NextPromise] =
          [created |-> TRUE, env |-> env, state |-> "pending"]]

\* "Queue a global task". A storage task is a global task on the storage task source.
\* A task for an unloaded
\* environment never runs.
QueueAGlobalTask(env, task) ==
    taskQueues' = IF alive[env]
                  THEN [taskQueues EXCEPT ![env] = Append(@, task)]
                  ELSE taskQueues

\* The id of an equal locator, or else the lowest free id.
LocatorId(value) ==
    IF \E l \in LocatorIds : locators[l] = value
    THEN CHOOSE l \in LocatorIds : locators[l] = value
    ELSE CHOOSE l \in LocatorIds :
            ~locators[l].created
            /\ \A k \in LocatorIds : k < l => locators[k].created

\* The file name in the path of a file locator.
NameOf(l) == locators[l].path[2]

\* https://fs.spec.whatwg.org/#locating-an-entry, for a file locator with path << "", name >>.
\* 0 stands for null. A locator follows whatever entry has that name now. Streams, access handles and Files keep an entry id.
Locate(name) ==
    IF \E e \in EntryIds : entries[e].present /\ entries[e].name = name
    THEN CHOOSE e \in EntryIds : entries[e].present /\ entries[e].name = name
    ELSE 0

\* https://fs.spec.whatwg.org/#file-entry-lock-take, the steps that decide "success" or "failure".
CanTake(e, value) ==
    \* Steps 3.1 and 4.1: the lock is "open".
    \/ entries[e].lock = "open"
    \* Step 4.2: a shared lock joins other shared locks.
    \/ value = "shared" /\ entries[e].lock = "taken-shared"

\* The state changes of https://fs.spec.whatwg.org/#file-entry-lock-take
Take(entry, value) ==
    IF value = "exclusive"
    \* Step 3.1.1: set lock to "taken-exclusive".
    THEN [entry EXCEPT !.lock = "taken-exclusive"]
    \* Steps 4.1 and 4.2: set lock to "taken-shared" and raise the count.
    ELSE [entry EXCEPT !.lock = "taken-shared",
                       !.count = @ + 1]

\* https://fs.spec.whatwg.org/#file-entry-lock-release
Release(entry) ==
    IF entry.lock = "taken-shared"
    \* Step 3.1: decrease the shared lock count by one.
    \* Step 3.2: at 0, set lock to "open".
    THEN [entry EXCEPT !.count = @ - 1,
                       !.lock = IF entry.count = 1
                                THEN "open" ELSE @]
    \* Step 4: otherwise set lock to "open".
    ELSE [entry EXCEPT !.lock = "open"]

\* The buffer update of https://fs.spec.whatwg.org/#write-a-chunk, steps 3.2.3.9 to 3.2.3.13:
\* head, then data, then whatever of the old buffer lies past data.
\* Step 3.2.3.9, padding with 0x00, needs seek() and is left out.
Splice(buffer, position, data) ==
    LET end == position + Len(data) IN
    SubSeq(buffer, 1, position) \o data
        \o SubSeq(buffer, end + 1, Len(buffer))

\* The values of a sequence.
Range(seq) == { seq[i] : i \in 1..Len(seq) }

\* The lowest free script-side slot.
FirstFree(set, IsFree(_)) ==
    CHOOSE i \in set : IsFree(i) /\ \A j \in set : j < i => ~IsFree(j)

-----------------------------------------------------------------------------
(* Script calls. Each is enabled by script objects alone.                  *)

\* Frame shorthands for script calls.
ScriptUnchanged == << alive, fsDirectoryHandles, fsFileHandles, fsSyncAccessHandles, blobFiles, readableStreams >>
Untouched == << parallelState, syncReply, taskQueues, history, copies >>

\* https://fs.spec.whatwg.org/#dom-storagemanager-getdirectory
\* Script creates the promise, obtains the storage key and enqueues the rest.
\* Discrepancy: the standard runs every step on the event loop.
StorageManagerGetDirectory(env) ==
    /\ CanRun(env) /\ ~fsDirectoryHandles[env].created
    /\ NewCall(env)
    /\ EnqueueToFileSystemQueue([Msg("get_directory", env) EXCEPT !.call = NextPromise])
    /\ UNCHANGED << ScriptUnchanged, fsWritables, paused, syncCount, Untouched >>

\* https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getfilehandle
FileSystemDirectoryHandleGetFileHandle(env, name, create) ==
    \* The caller holds the directory handle and no file handle for name yet.
    /\ CanRun(env) /\ fsDirectoryHandles[env].created
    /\ \A h \in FileHandleIds :
          ~(/\ fsFileHandles[h].created /\ fsFileHandles[h].env = env
            /\ fsFileHandles[h].name = name)
    \* Step 1: "Let result be a new promise."
    /\ NewCall(env)
    \* Step 5: "Enqueue the following steps". Step 3, "this's locator", is read by
    \* net from the signed locator in the message.
    \* flag is options["create"].
    /\ EnqueueToFileSystemQueue([Msg("get_file_handle", env) EXCEPT
             !.call = NextPromise, !.locator = fsDirectoryHandles[env].locator,
             !.name = name, !.flag = create])
    /\ UNCHANGED << ScriptUnchanged, fsWritables, paused, syncCount, Untouched >>

\* https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-removeentry
FileSystemDirectoryHandleRemoveEntry(env, name) ==
    /\ CanRun(env) /\ fsDirectoryHandles[env].created
    \* Step 1: "Let result be a new promise."
    /\ NewCall(env)
    \* Step 4: "Enqueue the following steps to the file system queue".
    /\ EnqueueToFileSystemQueue([Msg("remove_entry", env) EXCEPT
             !.call = NextPromise, !.locator = fsDirectoryHandles[env].locator, !.name = name])
    /\ UNCHANGED << ScriptUnchanged, fsWritables, paused, syncCount, Untouched >>

\* https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createwritable
FileSystemFileHandleCreateWritable(env, h, keepExistingData) ==
    /\ CanRun(env) /\ HoldsFileHandle(env, h)
    \* Step 1: "Let result be a new promise."
    /\ NewCall(env)
    \* Step 5: "Enqueue the following steps".
    \* flag is options["keepExistingData"].
    /\ EnqueueToFileSystemQueue([Msg("create_writable", env) EXCEPT
             !.call = NextPromise, !.locator = fsFileHandles[h].locator,
             !.flag = keepExistingData])
    /\ UNCHANGED << ScriptUnchanged, fsWritables, paused, syncCount, Untouched >>

\* The stream is open and no sink algorithm is in flight.
Idle(env, w) ==
    /\ CanRun(env) /\ fsWritables[w].env = env
    /\ fsWritables[w].state = "open" /\ fsWritables[w].busy = "none"

\* Starts the write or close algorithm: make its promise, mark the stream busy and
\* send the message. https://streams.spec.whatwg.org/#writable-stream-default-controller-process-write
SinkCall(env, w, algorithm, message) ==
    /\ NewCall(env)
    /\ fsWritables' = [fsWritables EXCEPT ![w].busy = algorithm]
    /\ EnqueueToFileSystemQueue([message EXCEPT !.call = NextPromise, !.id = w])
    /\ UNCHANGED << ScriptUnchanged, paused, syncCount, Untouched >>

\* https://fs.spec.whatwg.org/#write-a-chunk with a BufferSource chunk.
\* Reached from write() (https://fs.spec.whatwg.org/#dom-filesystemwritablefilestream-write) or
\* from a writer or pipe.
WriteAChunkWithBufferSource(env, w, value) ==
    /\ Idle(env, w)
    \* Step 1: convert chunk to a FileSystemWriteChunkType.
    \* Step 2: "Let p be a new promise."
    \* Step 3: "Enqueue the following steps to the file system queue".
    /\ SinkCall(env, w, "write", [Msg("write", env) EXCEPT !.data = <<value>>])

\* https://fs.spec.whatwg.org/#write-a-chunk with a File obtained from getFile().
\*
\* Discrepancy: the message carries the file reference, and the bytes
\* stay in net. The standard reads them in step 3.2.3.7.1.
WriteAChunkWithFile(env, w, f) ==
    /\ Idle(env, w) /\ blobFiles[f].used /\ blobFiles[f].env = env
    /\ SinkCall(env, w, "write", [Msg("write", env) EXCEPT !.flag = TRUE,
                        !.entry = blobFiles[f].entry,
                        !.version = blobFiles[f].version])

\* close() on the stream runs closeAlgorithm, step 4 of
\* https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream
\*   https://streams.spec.whatwg.org/#writable-stream-close
CloseAlgorithm(env, w) ==
    /\ Idle(env, w)
    \* Step 4.1: "Let closeResult be a new promise."
    \* Step 4.2: "Enqueue the following steps to the file system queue".
    /\ SinkCall(env, w, "close", Msg("close_writable", env))

\* A chunk that content rejects before anything is sent: https://fs.spec.whatwg.org/#write-a-chunk
\* step 1 (conversion), or a TypeError such as step 3.2.4.2 (a seek with no
\* position). The rejected promise errors the stream:
\*   https://streams.spec.whatwg.org/#writable-stream-finish-in-flight-write-with-error
\*   https://streams.spec.whatwg.org/#writable-stream-deal-with-rejection
\*   https://streams.spec.whatwg.org/#writable-stream-finish-erroring
\* None of these runs the close or abort algorithm.
\*
\* Discrepancy: the standard releases no lock here. With ReleaseOnSinkFailure we
\* enqueue the release, reusing the abort message.
WriteAChunkRejectedInScript(env, w) ==
    /\ Idle(env, w)
    \* The stream's state becomes "errored".
    /\ fsWritables' = [fsWritables EXCEPT ![w].state = "errored"]
    /\ IF ReleaseOnSinkFailure
       THEN EnqueueToFileSystemQueue([Msg("abort_writable", env) EXCEPT !.id = w])
       ELSE UNCHANGED fileSystemQueue
    /\ UNCHANGED << ScriptUnchanged, promises, paused, syncCount, Untouched >>

\* abort() on the stream: https://streams.spec.whatwg.org/#writable-stream-abort
\* It starts erroring at once and runs abortAlgorithm (step 5 of "create a new
\* FileSystemWritableFileStream") after any write in flight has settled.
\*   https://streams.spec.whatwg.org/#writable-stream-start-erroring
\* During close() the abort adds nothing: if the close fails, the pending abort is
\* rejected without running abortAlgorithm, and if it succeeds the data is
\* committed.
\*   https://streams.spec.whatwg.org/#writable-stream-finish-in-flight-close-with-error
WritableStreamAbort(env, w) ==
    /\ CanRun(env) /\ fsWritables[w].env = env /\ fsWritables[w].state = "open"
    /\ fsWritables[w].busy # "close"
    \* Nothing in flight: abortAlgorithm step 5.1, "Enqueue this step".
    /\ IF fsWritables[w].busy = "none"
       THEN /\ fsWritables' = [fsWritables EXCEPT ![w].state = "closed"]
            /\ EnqueueToFileSystemQueue([Msg("abort_writable", env) EXCEPT !.id = w])
       \* A write is in flight: RunTask enqueues the step when it settles.
       ELSE /\ fsWritables' = [fsWritables EXCEPT ![w].state = "aborting"]
            /\ UNCHANGED fileSystemQueue
    /\ UNCHANGED << ScriptUnchanged, promises, paused, syncCount, Untouched >>

\* https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createsyncaccesshandle
\* Exposed in dedicated workers only.
FileSystemFileHandleCreateSyncAccessHandle(env, h) ==
    /\ env \in Workers /\ CanRun(env) /\ HoldsFileHandle(env, h)
    \* Step 1: "Let result be a new promise."
    /\ NewCall(env)
    \* Step 6: "Enqueue the following steps". Parallel steps run step 5,
    \* isInABucketFileSystem, which is always true here.
    /\ EnqueueToFileSystemQueue([Msg("create_access", env) EXCEPT
             !.call = NextPromise, !.locator = fsFileHandles[h].locator])
    /\ UNCHANGED << ScriptUnchanged, fsWritables, paused, syncCount, Untouched >>

\* The common part of the synchronous methods: check [[state]], send, and pause
\* the worker until net replies.
SyncCall(env, a, message) ==
    /\ CanRun(env) /\ fsSyncAccessHandles[a].env = env
    /\ fsSyncAccessHandles[a].state = "open"
    /\ syncCount < MaxSyncCalls
    /\ syncCount' = syncCount + 1
    /\ paused' = [paused EXCEPT ![env] = TRUE]
    /\ EnqueueToFileSystemQueue([message EXCEPT !.id = a])
    /\ UNCHANGED << ScriptUnchanged, fsWritables, promises, Untouched >>

\* https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-read
\*
\* Standard steps: 1 throw "InvalidStateError" if closed, then compute the range,
\* copy the entry's bytes into buffer and move the file position cursor, all on the
\* worker thread.
\*
\* Discrepancy: the bytes live in net, so the worker pauses and queued steps read
\* them. This is the shape of close().
FileSystemSyncAccessHandleRead(env, a) == SyncCall(env, a, Msg("access_read", env))

\* https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-write
\* Discrepancy: as for read(). The model writes one chunk at offset 0.
FileSystemSyncAccessHandleWrite(env, a, value) ==
    SyncCall(env, a, [Msg("access_write", env) EXCEPT !.data = <<value>>])

\* https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-close
FileSystemSyncAccessHandleClose(env, a) ==
    /\ CanRun(env) /\ fsSyncAccessHandles[a].env = env
    \* Step 1: "If this's [[state]] is "closed", return."
    /\ fsSyncAccessHandles[a].state = "open"
    \* Step 2: set [[state]] to "closed".
    /\ fsSyncAccessHandles' = [fsSyncAccessHandles EXCEPT ![a].state = "closed"]
    \* Steps 3 and 6: lockReleased is false, so "Pause".
    /\ paused' = [paused EXCEPT ![env] = TRUE]
    \* Step 5: "Enqueue the following steps to the file system queue".
    /\ EnqueueToFileSystemQueue([Msg("access_close", env) EXCEPT !.id = a])
    /\ UNCHANGED << alive, fsDirectoryHandles, fsFileHandles, fsWritables, blobFiles, readableStreams,
                    promises, syncCount, Untouched >>

\* https://fs.spec.whatwg.org/#dom-filesystemfilehandle-getfile
FileSystemFileHandleGetFile(env, h) ==
    /\ CanRun(env) /\ HoldsFileHandle(env, h)
    \* Model bound: a slot is left for the File.
    /\ \E f \in FileIds : ~blobFiles[f].used
    \* Step 1: "Let result be a new promise."
    /\ NewCall(env)
    \* Step 4: "Enqueue the following steps".
    /\ EnqueueToFileSystemQueue([Msg("get_file", env) EXCEPT
             !.call = NextPromise, !.locator = fsFileHandles[h].locator])
    /\ UNCHANGED << ScriptUnchanged, fsWritables, paused, syncCount, Untouched >>

\* https://w3c.github.io/FileAPI/#blob-get-stream, called by stream(), text(), arrayBuffer(), bytes() and
\* FileReader.
\*   https://w3c.github.io/FileAPI/#stream-method-algo
BlobGetStream(env, f, s) ==
    /\ CanRun(env) /\ blobFiles[f].used /\ blobFiles[f].env = env
    \* A fresh stream. Ids are used in order.
    /\ readableStreams[s].state = "none"
    /\ \A t \in StreamIds : t < s => readableStreams[t].state # "none"
    \* Steps 1 and 2: a new ReadableStream with byte reading support.
    /\ readableStreams' = [readableStreams EXCEPT ![s] =
          [state |-> "readable", env |-> env, entry |-> blobFiles[f].entry,
           version |-> blobFiles[f].version, chunks |-> <<>>]]
    \* Step 3, "in parallel": net starts reading when it gets this message.
    \* Step 4 returns the stream.
    /\ EnqueueToFileSystemQueue([Msg("get_stream", env) EXCEPT !.id = s,
             !.entry = blobFiles[f].entry, !.version = blobFiles[f].version])
    /\ UNCHANGED << alive, fsDirectoryHandles, fsFileHandles, fsWritables, fsSyncAccessHandles, blobFiles,
                    promises, paused, syncCount, Untouched >>

-----------------------------------------------------------------------------
(* Parallel steps. They read and change parallel state only.                *)

\* The message being processed.
Head_ == Head(fileSystemQueue)

\* "Queue a storage task" back to the sender.
QueueAStorageTask(task) == QueueAGlobalTask(Head_.env, task)
Result(type, error) ==
    [Msg(type, Head_.env) EXCEPT !.call = Head_.call, !.id = Head_.id,
                                 !.error = error]

QueueUnchanged == << scriptObjects, syncCount, releasedEnvironments >>

\* https://fs.spec.whatwg.org/#dom-storagemanager-getdirectory
\* Steps 2 to 7: create or reuse the root directory of the storage key and its
\* locator. Every handle for the storage key gets the same locator, so
\* isSameEntry() holds across getDirectory() calls.
\* Discrepancy: the standard does not queue a task here.
GetDirectorySteps ==
    /\ locators' = [locators EXCEPT ![LocatorId(RootLocator)] = RootLocator]
    /\ QueueAStorageTask([Result("got_directory", "none") EXCEPT
                              !.locator = LocatorId(RootLocator)])
    /\ UNCHANGED << QueueUnchanged, entries, writables, accessHandles, reads,
                    syncReply, history, copies >>

\* https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-getfilehandle, steps 5.1 to 5.5.
\* Step 5.1 (valid file name) and step 5.3 (access) always pass here. Step
\* 5.5.4.1.1, a directory with that name, cannot occur.
GetFileHandleSteps ==
    LET m == Head_
        \* Step 5.2: locate the entry for name.
        found == Locate(m.name)
        \* Steps 5.5.6 to 5.5.10: create the child when "create" is true.
        create == found = 0 /\ m.flag
        free == {e \in EntryIds : ~entries[e].used}
        \* Step 5.5.5.1: "NotFoundError". The quota error is the model's bound.
        error == IF found = 0 /\ ~m.flag THEN "NotFoundError"
                 ELSE IF create /\ free = {} THEN "QuotaExceededError"
                 ELSE "none"
    IN
    /\ IF create /\ free # {}
       THEN LET e == CHOOSE i \in free : \A j \in free : i <= j IN
            /\ entries' = [entries EXCEPT ![e] = NewEntry(m.name)]
            /\ history' = [history EXCEPT ![e] = << <<>> >>]
       ELSE UNCHANGED << entries, history >>
    \* Steps 5.5 and 5.5.12: queue the task that resolves or rejects.
    \* "Create a child FileSystemFileHandle": parallel steps create the locator from
    \* this's locator and name, signs it, and sends it with the task.
    /\ locators' =
          IF error = "none"
          THEN [locators EXCEPT ![LocatorId(ChildLocator(m.name))] =
                    ChildLocator(m.name)]
          ELSE locators
    /\ QueueAStorageTask([Result("got_file_handle", error) EXCEPT
                              !.locator = IF error = "none"
                                   THEN LocatorId(ChildLocator(m.name)) ELSE 0,
                              !.name = m.name])
    /\ UNCHANGED << QueueUnchanged, writables, accessHandles, reads,
                    syncReply, copies >>

\* https://fs.spec.whatwg.org/#dom-filesystemdirectoryhandle-removeentry, steps 4.1 to 4.4.
\*
\* Discrepancy: these steps check no lock. We reject a locked entry with
\* "NoModificationAllowedError".
RemoveEntrySteps ==
    \* Step 4.2: locate the entry.
    LET e == Locate(Head_.name)
        \* Step 4.4.5: "NotFoundError" when no child matches.
        error == IF e = 0 THEN "NotFoundError"
                 ELSE IF entries[e].lock # "open"
                      THEN "NoModificationAllowedError"
                      ELSE "none"
    IN
    \* Step 4.4.4.1.2: "Remove child from" the directory's children.
    /\ entries' = IF error = "none"
                  THEN [entries EXCEPT ![e].present = FALSE]
                  ELSE entries
    \* Step 4.4.4.1.4: resolve with undefined.
    /\ QueueAStorageTask(Result("settled", error))
    /\ UNCHANGED << QueueUnchanged, locators, writables, accessHandles, reads,
                    syncReply, history, copies >>

\* https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createwritable, steps 5.1 to 5.7.
\* RunTask runs steps 5.7.2 and 5.7.4.
CreateWritableSteps ==
    LET m == Head_
        \* Step 5.1: locate the entry.
        e == Locate(NameOf(m.locator))
        free == {w \in WritableIds : ~writables[w].open /\ writables[w].entry = 0}
        \* Step 5.4: "NotFoundError". Step 5.7.1: "NoModificationAllowedError".
        error == IF e = 0 THEN "NotFoundError"
                 ELSE IF ~CanTake(e, "shared")
                      THEN "NoModificationAllowedError"
                      ELSE IF free = {} THEN "QuotaExceededError" ELSE "none"
    IN
    /\ IF error = "none"
       \* Step 5.6: take a "shared" lock.
       THEN LET w == CHOOSE i \in free : \A j \in free : i <= j IN
            /\ entries' = [entries EXCEPT ![e] = Take(@, "shared")]
            \* createWritable() step 5.7.3.1: when keepExistingData is true, set the new
            \* stream's [[buffer]] to a copy of the entry's data. Creating the stream (step
            \* 5.7.2) leaves the buffer empty. Later writes change the copy.
            \* Discrepancy: the standard copies in the storage task. The bytes are in net, so
            \* they are copied here, while the lock is held.
            /\ writables' = [writables EXCEPT ![w] =
                  [open |-> TRUE, env |-> m.env, entry |-> e, seek |-> 0,
                   data |-> IF m.flag THEN entries[e].data ELSE <<>>,
                   copyActive |-> FALSE, copyEntry |-> 0, copyVersion |-> 0,
                   copyPos |-> 0]]
            /\ QueueAStorageTask([Result("got_writable", error) EXCEPT !.id = w])
       ELSE /\ QueueAStorageTask(Result("settled", error))
            /\ UNCHANGED << entries, writables >>
    /\ UNCHANGED << QueueUnchanged, locators, accessHandles, reads, syncReply,
                    history, copies >>

\* The sender owns an open stream with this id.
OwnsSwap(m) == writables[m.id].open /\ writables[m.id].env = m.env

\* Delete the swap file and release the shared lock. Guarded by OwnsSwap or by an
\* open swap, so each stream id releases once.
DropSwap(w) ==
    /\ writables' = [writables EXCEPT ![w].open = FALSE, ![w].copyActive = FALSE]
    /\ entries' = [entries EXCEPT ![writables[w].entry] = Release(@)]

\* https://fs.spec.whatwg.org/#write-a-chunk, steps 3.1 and 3.2.
\*
\* Discrepancy: step 3.2 changes [[buffer]] inside a storage task. The buffer is
\* the swap file, so it changes here and the task only settles p.
WriteAChunkSteps ==
    LET m == Head_
        w == m.id
        \* Step 3.2.3.7.1: the bytes of a Blob. A file reference is readable while its
        \* snapshot state matches the entry. https://w3c.github.io/FileAPI/#snapshot-state
        readable == \/ ~m.flag
                    \/ /\ entries[m.entry].present
                       /\ entries[m.entry].version = m.version
        \* Steps 3.2.3.6 and 3.2.3.7: dataBytes from a BufferSource or a Blob.
        bytes == IF m.flag THEN history[m.entry][m.version] ELSE m.data
        \* Steps 3.2.3.9 to 3.2.3.13.
        result == Splice(writables[w].data, writables[w].seek, bytes)
        \* Step 3.2.3.7.1 rejects p with the read's exception. Step 3.2.3.14 is
        \* "QuotaExceededError", which in the model means the file length bound.
        error == IF ~readable THEN "NotReadableError"
                 ELSE IF m.flag /\ ~CanTake(m.entry, "shared")
                      THEN "NotReadableError"
                 ELSE IF Len(result) > MaxLength
                      THEN "QuotaExceededError" ELSE "none"
        emptyCopy == m.flag /\ error = "none" /\ Len(bytes) = 0
    IN
    /\ OwnsSwap(m)
    /\ IF error = "none"
       THEN IF m.flag
            \* A file reference copy runs beside the queue in chunk steps while the
            \* stream holds its shared lock. The write copy reserves a shared lock on
            \* the source entry too until the last chunk is copied.
            THEN /\ writables' = [writables EXCEPT
                     ![w].data = IF emptyCopy THEN result ELSE @,
                     ![w].seek = IF emptyCopy THEN @ + Len(bytes) ELSE @,
                     ![w].copyActive = ~emptyCopy,
                     ![w].copyEntry = IF emptyCopy THEN 0 ELSE m.entry,
                     ![w].copyVersion = IF emptyCopy THEN 0 ELSE m.version,
                     ![w].copyPos = 0]
                 /\ entries' = IF emptyCopy
                                THEN entries
                                ELSE [entries EXCEPT ![m.entry] = Take(@, "shared")]
            ELSE /\ writables' = [writables EXCEPT ![w].data = result,
                                                    ![w].seek = @ + Len(bytes)]
                 /\ UNCHANGED entries
       \* Discrepancy: the standard only rejects p. A rejected write errors the stream
       \* without running closeAlgorithm, and runs abortAlgorithm only if abort() is
       \* already waiting. We release here.
       \*   https://streams.spec.whatwg.org/#writable-stream-default-controller-process-write
       ELSE IF ReleaseOnSinkFailure
            THEN DropSwap(w)
            ELSE UNCHANGED << entries, writables >>
    \* History for CopiesAreExact.
    /\ copies' = IF m.flag /\ readable /\ error # "none"
                 THEN copies \cup {<<m.entry, m.version, bytes>>}
                 ELSE IF emptyCopy
                 THEN copies \cup {<<m.entry, m.version, bytes>>}
                 ELSE copies
    \* Steps 3.2.3.14 and 3.2.3.16: reject or resolve p.
    /\ QueueAStorageTask(Result("sink_done", error))
    /\ UNCHANGED << QueueUnchanged, locators, accessHandles, reads, syncReply,
                    history >>

\* One chunk of an off-queue file reference copy. The source is the version the
\* writable stream's File refers to, and the stream keeps its shared lock on the
\* source entry until the last chunk.
WriteCopyChunk(env, w, value) ==
    LET e == writables[w].copyEntry
        source == history[e][writables[w].copyVersion]
        pos == writables[w].copyPos
        next == pos + 1
    IN
    /\ writables[w].open /\ writables[w].copyActive
    /\ writables[w].env = env
    /\ pos < Len(source)
    /\ value = source[pos + 1]
    /\ writables' = [writables EXCEPT
          ![w].data = Splice(@, writables[w].seek + pos, <<value>>),
          ![w].copyPos = next,
          ![w].copyActive = next < Len(source)]
    /\ entries' = IF next = Len(source)
                  THEN [entries EXCEPT ![e] = Release(@)]
                  ELSE entries
    /\ copies' = IF next = Len(source)
                 THEN copies \cup {<<e, writables[w].copyVersion, source>>}
                 ELSE copies
    /\ UNCHANGED << locators, accessHandles, reads, releasedEnvironments,
                    scriptObjects, syncReply, fileSystemQueue, taskQueues,
                    syncCount, history >>

\* closeAlgorithm, steps 4.2.1 to 4.2.2.4.2 of
\* https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream
\* fails stands for a rejection in steps 4.2.2.1 to 4.2.2.3: access, malware scan,
\* or replacing the data.
\*
\* Discrepancy: the standard replaces the data in a storage task (step 4.2.2.3) and
\* then enqueues the release (step 4.2.2.4). Both happen in this one step.
\* Discrepancy: a rejection aborts "these steps" before step 4.2.2.4, and an
\* errored stream runs no further sink algorithm. We release the lock here.
\*   https://streams.spec.whatwg.org/#writable-stream-finish-in-flight-close-with-error
CloseAlgorithmSteps(fails) ==
    LET w == Head_.id
        e == writables[w].entry
    IN
    /\ OwnsSwap(Head_)
    /\ IF ~fails
       \* Step 4.2.2.3: set the entry's binary data to [[buffer]].
       \* Step 4.2.2.4.1: "Release the lock on" [[file]].
       THEN /\ writables' = [writables EXCEPT ![w].open = FALSE,
                                                    ![w].copyActive = FALSE]
            /\ entries' = [entries EXCEPT ![e] = Release(
                  [@ EXCEPT !.data = writables[w].data, !.version = @ + 1])]
            /\ history' = [history EXCEPT ![e] = Append(@, writables[w].data)]
       \* The failure path of steps 4.2.2.1 to 4.2.2.3.
       ELSE /\ IF ReleaseOnSinkFailure THEN DropSwap(w)
               ELSE UNCHANGED << entries, writables >>
            /\ UNCHANGED history
    \* Step 4.2.2.4.2: resolve closeResult, or reject it.
    /\ QueueAStorageTask(Result("sink_closed",
                     IF fails THEN "AbortError" ELSE "none"))
    /\ UNCHANGED << QueueUnchanged, locators, accessHandles, reads, syncReply,
                    copies >>

\* abortAlgorithm step 5.1.1, "Release the lock on" [[file]], of
\* https://fs.spec.whatwg.org/#create-a-new-filesystemwritablefilestream
\* Also the release after a rejected chunk. It does nothing when the lock has
\* already been released.
AbortAlgorithmSteps ==
    /\ IF OwnsSwap(Head_) THEN DropSwap(Head_.id)
       ELSE UNCHANGED << entries, writables >>
    /\ UNCHANGED << QueueUnchanged, locators, accessHandles, reads, syncReply,
                    taskQueues, history, copies >>

\* https://fs.spec.whatwg.org/#dom-filesystemfilehandle-createsyncaccesshandle, steps 6.1 to 6.8.
\* RunTask runs steps 6.8.2 and 6.8.3.
CreateSyncAccessHandleSteps ==
    LET m == Head_
        \* Step 6.1: locate the entry.
        e == Locate(NameOf(m.locator))
        free == {a \in AccessIds : ~accessHandles[a].open /\ accessHandles[a].entry = 0}
        \* Step 6.5: "NotFoundError". Step 6.8.1: "NoModificationAllowedError".
        error == IF e = 0 THEN "NotFoundError"
                 ELSE IF ~CanTake(e, "exclusive")
                      THEN "NoModificationAllowedError"
                      ELSE IF free = {} THEN "QuotaExceededError" ELSE "none"
    IN
    /\ IF error = "none"
       \* Step 6.7: take an "exclusive" lock.
       THEN LET a == CHOOSE i \in free : \A j \in free : i <= j IN
            /\ entries' = [entries EXCEPT ![e] = Take(@, "exclusive")]
            /\ accessHandles' = [accessHandles EXCEPT ![a] =
                  [open |-> TRUE, env |-> m.env, entry |-> e]]
            /\ QueueAStorageTask([Result("got_access", error) EXCEPT !.id = a])
       ELSE /\ QueueAStorageTask(Result("settled", error))
            /\ UNCHANGED << entries, accessHandles >>
    /\ UNCHANGED << QueueUnchanged, locators, writables, reads, syncReply,
                    history, copies >>

\* The sender owns an open access handle with this id.
OwnsAccess(m) == accessHandles[m.id].open /\ accessHandles[m.id].env = m.env

\* https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-read, the part that reads the entry's binary
\* data. The model reads the whole file. The position cursor is left out.
ReadSteps ==
    /\ OwnsAccess(Head_)
    /\ syncReply' = [syncReply EXCEPT ![Head_.env] =
          Reply(TRUE, entries[accessHandles[Head_.id].entry].data)]
    /\ UNCHANGED << parallelState, scriptObjects, taskQueues, syncCount, history, copies >>

\* https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-write, the part that changes the data: "Let
\* fileContents be a copy of" the binary data, splice the buffer in, and set the
\* binary data to the result. The version increases, so earlier Files become
\* unreadable.
WriteSteps ==
    LET e == accessHandles[Head_.id].entry
        result == Splice(entries[e].data, 0, Head_.data)
    IN
    /\ OwnsAccess(Head_)
    /\ entries' = [entries EXCEPT ![e].data = result, ![e].version = @ + 1]
    /\ history' = [history EXCEPT ![e] = Append(@, result)]
    /\ syncReply' = [syncReply EXCEPT ![Head_.env] = Reply(TRUE, <<>>)]
    /\ UNCHANGED << QueueUnchanged, locators, writables, accessHandles, reads,
                    taskQueues, copies >>

\* https://fs.spec.whatwg.org/#dom-filesystemsyncaccesshandle-close, step 5.
CloseSteps ==
    LET a == Head_.id IN
    /\ OwnsAccess(Head_)
    /\ accessHandles' = [accessHandles EXCEPT ![a].open = FALSE]
    \* Step 5.1: "Release the lock on file."
    /\ entries' = [entries EXCEPT ![accessHandles[a].entry] = Release(@)]
    \* Step 5.2: "Set lockReleased to true."
    /\ syncReply' = [syncReply EXCEPT ![Head_.env] = Reply(TRUE, <<>>)]
    /\ UNCHANGED << QueueUnchanged, locators, writables, reads, taskQueues,
                    history, copies >>

\* https://fs.spec.whatwg.org/#dom-filesystemfilehandle-getfile, steps 4.1 to 4.3.
\* RunTask runs steps 4.3.4 to 4.3.10.
GetFileSteps ==
    \* Step 4.1: locate the entry.
    LET e == Locate(NameOf(Head_.locator))
        ok == e # 0
    IN
    \* Step 4.3.2: "NotFoundError" when null. Steps 4.3.5 and 4.3.6: snapshot state and
    \* byte sequence, sent as the entry id and its current version.
    /\ QueueAStorageTask([Result("got_file", IF ok THEN "none" ELSE "NotFoundError")
               EXCEPT !.entry = e,
                      !.version = IF ok THEN entries[e].version ELSE 0])
    /\ UNCHANGED << QueueUnchanged, locators, entries, writables, accessHandles,
                    reads, syncReply, history, copies >>

\* https://w3c.github.io/FileAPI/#blob-get-stream, step 3: net starts the parallel reading steps. Spec "in
\* parallel" work is separate from the file system queue. The message shares the
\* channel so that it arrives after the sender's earlier requests. The read
\* takes a shared lock on the file entry and keeps it until the stream ends.
GetStreamSteps ==
    LET canLock == CanTake(Head_.entry, "shared")
    IN
    /\ reads' = [reads EXCEPT ![Head_.id] =
          [active |-> TRUE, env |-> Head_.env, entry |-> Head_.entry,
           version |-> Head_.version, position |-> 0,
           held |-> canLock, failed |-> ~canLock]]
    /\ entries' = IF canLock
                 THEN [entries EXCEPT ![Head_.entry] = Take(@, "shared")]
                 ELSE entries
    /\ UNCHANGED << QueueUnchanged, locators, writables, accessHandles,
                    syncReply, taskQueues, history, copies >>

\* https://w3c.github.io/FileAPI/#blob-get-stream, step 3.1: "While not all bytes" have been read. One step
\* reads one chunk. It runs beside the file system queue, so writes and removals
\* can happen between chunks.
ReadChunk(s) ==
    LET r == reads[s]
        entry == entries[r.entry]
        \* Step 3.1.1: "Let bytes be" a chunk, or failure. Failure here means that the
        \* lock could not be taken or the snapshot state no longer matches.
        matches == ~r.failed /\ entry.present /\ entry.version = r.version
        more == matches /\ r.position < Len(entry.data)
        release == r.held /\ ~more
        \* Step 3.1.2.1 errors the stream on failure. Step 3.1.2.3 enqueues the chunk.
        \* Discrepancy: the steps never close the stream. We close it after the last chunk.
        task == [Msg(IF ~matches THEN "stream_error"
                     ELSE IF more THEN "stream_chunk" ELSE "stream_close",
                     r.env) EXCEPT !.id = s,
                 !.data = IF more THEN <<entry.data[r.position + 1]>>
                          ELSE <<>>]
    IN
    /\ r.active
    \* Step 3.1.2: "Queue a global task on the file reading task source".
    /\ QueueAGlobalTask(r.env, task)
    /\ reads' = [reads EXCEPT ![s].active = more,
                                  ![s].position = IF more THEN @ + 1 ELSE @,
                                  ![s].held = IF more THEN @ ELSE FALSE]
    /\ entries' = IF release
                 THEN [entries EXCEPT ![r.entry] = Release(@)]
                 ELSE entries
    /\ UNCHANGED << locators, writables, accessHandles, releasedEnvironments, scriptObjects,
                    syncReply, fileSystemQueue, syncCount, history, copies >>

\* The content process cancels a running stream: it drops the reader and
\* releases the shared lock the reader held on its file entry.
CancelStream(env, s) ==
    LET r == reads[s]
    IN
    /\ r.active /\ r.env = env
    /\ reads' = [reads EXCEPT ![s].active = FALSE, ![s].held = FALSE]
    /\ entries' = IF r.held
                 THEN [entries EXCEPT ![r.entry] = Release(@)]
                 ELSE entries
    /\ UNCHANGED << locators, writables, accessHandles, releasedEnvironments, scriptObjects,
                    syncReply, fileSystemQueue, taskQueues, syncCount, history, copies >>

-----------------------------------------------------------------------\* The user agent's one file system queue. Steps from an environment that the
\* net has released are discarded: running them could take a lock that
\* nothing would release.
ProcessFileSystemQueueBody(fails) ==
    CASE Head_.type = "get_directory" -> GetDirectorySteps
      [] Head_.type = "get_file_handle" -> GetFileHandleSteps
      [] Head_.type = "remove_entry" -> RemoveEntrySteps
      [] Head_.type = "create_writable" -> CreateWritableSteps
      [] Head_.type = "write" -> WriteAChunkSteps
      [] Head_.type = "close_writable" -> CloseAlgorithmSteps(fails)
      [] Head_.type = "abort_writable" -> AbortAlgorithmSteps
      [] Head_.type = "create_access" -> CreateSyncAccessHandleSteps
      [] Head_.type = "access_read" -> ReadSteps
      [] Head_.type = "access_write" -> WriteSteps
      [] Head_.type = "access_close" -> CloseSteps
      [] Head_.type = "get_file" -> GetFileSteps
      [] Head_.type = "get_stream" -> GetStreamSteps

ProcessFileSystemQueue ==
    /\ fileSystemQueue # <<>>
    /\ fileSystemQueue' = Tail(fileSystemQueue)
    /\ IF Head_.env \in releasedEnvironments
       THEN UNCHANGED << parallelState, scriptObjects, syncReply, taskQueues, syncCount,
                        history, copies >>
       ELSE \E fails \in BOOLEAN : ProcessFileSystemQueueBody(fails)

------
(* Tasks and replies on the event loop.                                    *)

\* Resolve or reject the promise of a call.
Settle(call, ok) ==
    promises' = [promises EXCEPT ![call].state =
                    IF ok THEN "resolved" ELSE "rejected"]

\* An event loop runs its oldest task. This carries out the steps that the
\* standards place in storage tasks and file reading tasks. The model uses one
\* queue for both task sources.
RunTask(env) ==
    /\ CanRun(env) /\ taskQueues[env] # <<>>
    /\ ~(Head(taskQueues[env]).type = "sink_done"
         /\ writables[Head(taskQueues[env]).id].copyActive)
    /\ LET t == Head(taskQueues[env])
           ok == t.error = "none"
       IN
       /\ taskQueues' = [taskQueues EXCEPT ![env] = Tail(@)]
       \* Resolve or reject the promise.
       /\ IF t.call # 0 THEN Settle(t.call, ok) ELSE UNCHANGED promises
       \* getDirectory() steps 6 and 8: create the handle with the locator and resolve.
       /\ fsDirectoryHandles' =
             IF t.type = "got_directory"
             THEN [fsDirectoryHandles EXCEPT ![env] =
                     [created |-> TRUE, locator |-> t.locator]]
             ELSE fsDirectoryHandles
       \* getFileHandle() step 5.5.12: resolve with the file handle.
       /\ IF t.type = "got_file_handle" /\ ok
          THEN LET IsUsed(h) == fsFileHandles[h].created IN
               \E h \in FileHandleIds :
                  /\ IsNext(h, FileHandleIds, IsUsed)
                  /\ fsFileHandles' = [fsFileHandles EXCEPT ![h] =
                        [created |-> TRUE, env |-> env, locator |-> t.locator,
                         name |-> t.name]]
          ELSE UNCHANGED fsFileHandles
       \* createSyncAccessHandle() steps 6.8.2 and 6.8.3.
       /\ fsSyncAccessHandles' =
             IF t.type = "got_access"
             THEN [fsSyncAccessHandles EXCEPT ![t.id] =
                     [state |-> "open", env |-> env]]
             ELSE fsSyncAccessHandles
       \* getFile() steps 4.3.4 to 4.3.10: create the File and resolve.
       /\ blobFiles' =
             IF t.type = "got_file" /\ ok /\ \E f \in FileIds : ~blobFiles[f].used
             THEN [blobFiles EXCEPT ![FirstFree(FileIds,
                     LAMBDA f : ~blobFiles[f].used)] =
                     [used |-> TRUE, env |-> env, entry |-> t.entry,
                      version |-> t.version]]
             ELSE blobFiles
       \* createWritable() steps 5.7.2 and 5.7.4 create the stream. For sink results, a
       \* rejection errors the stream and a successful close closes it.
       \*   https://streams.spec.whatwg.org/#writable-stream-finish-in-flight-write
       \*   https://streams.spec.whatwg.org/#writable-stream-finish-in-flight-close
       /\ fsWritables' =
             IF t.type = "got_writable"
             THEN [fsWritables EXCEPT ![t.id] =
                     [state |-> "open", env |-> env, busy |-> "none"]]
             ELSE IF t.type \in {"sink_done", "sink_closed"}
             THEN [fsWritables EXCEPT ![t.id].busy = "none",
                     ![t.id].state =
                        IF ~ok THEN "errored"
                        ELSE IF t.type = "sink_closed" \/ @ = "aborting"
                             THEN "closed" ELSE @]
             ELSE fsWritables
       \* A waiting abort() now runs abortAlgorithm step 5.1, also after a failed write.
       \*   https://streams.spec.whatwg.org/#writable-stream-finish-erroring
       /\ IF t.type = "sink_done" /\ fsWritables[t.id].state = "aborting"
          THEN EnqueueToFileSystemQueue([Msg("abort_writable", env) EXCEPT !.id = t.id])
          ELSE UNCHANGED fileSystemQueue
       \* get stream steps 3.1.2.1 to 3.1.2.3: enqueue, close or error.
       /\ readableStreams' =
             IF t.type = "stream_chunk"
             THEN [readableStreams EXCEPT ![t.id].chunks = @ \o t.data]
             ELSE IF t.type = "stream_close"
             THEN [readableStreams EXCEPT ![t.id].state = "closed"]
             ELSE IF t.type = "stream_error"
             THEN [readableStreams EXCEPT ![t.id].state = "errored"]
             ELSE readableStreams
    /\ UNCHANGED << parallelState, alive, paused, syncReply, syncCount, history,
                    copies >>

\* "Pause" returns: close() step 6, and the return from read() and write().
\*   https://html.spec.whatwg.org/multipage/webappapis.html#pause
ResumeWorker(env) ==
    /\ alive[env] /\ paused[env] /\ syncReply[env].ready
    /\ paused' = [paused EXCEPT ![env] = FALSE]
    /\ syncReply' = [syncReply EXCEPT ![env] = NoReply]
    /\ UNCHANGED << parallelState, alive, fsDirectoryHandles, fsFileHandles, fsWritables,
                    fsSyncAccessHandles, blobFiles, readableStreams, promises, fileSystemQueue,
                    taskQueues, syncCount, history, copies >>

-----------------------------------------------------------------------------
(* Unloading. A process exit unloads each of its environments.             *)

\* A document unloads or a worker terminates. A process exit is modelled as each of
\* its environments unloading.
\*   https://html.spec.whatwg.org/multipage/document-lifecycle.html#unloading-documents
Unload(env) ==
    /\ alive[env]
    /\ Cardinality({e \in Environments : ~alive[e]}) < MaxUnloads
    /\ alive' = [alive EXCEPT ![env] = FALSE]
    /\ paused' = [paused EXCEPT ![env] = FALSE]
    /\ taskQueues' = [taskQueues EXCEPT ![env] = <<>>]
    /\ syncReply' = [syncReply EXCEPT ![env] = NoReply]
    /\ UNCHANGED promises
    /\ UNCHANGED << parallelState, fsDirectoryHandles, fsFileHandles, fsWritables, fsSyncAccessHandles,
                    blobFiles, readableStreams, fileSystemQueue, syncCount, history, copies >>

\* Net learns of the unload, at any later time. It releases the environment's
\* locks, drops its swap files and stops its readers. The File System Standard has
\* no steps for this.
ReleaseEnvironment(env) ==
    LET HeldCount(e) ==
          Cardinality({w \in WritableIds : writables[w].open /\ writables[w].env = env
                                           /\ writables[w].entry = e})
          + Cardinality({w \in WritableIds : writables[w].open /\ writables[w].env = env
                                           /\ writables[w].copyActive
                                           /\ writables[w].copyEntry = e})
          + Cardinality({s \in StreamIds : reads[s].active /\ reads[s].held
                                           /\ reads[s].env = env /\ reads[s].entry = e})
        Exclusive(e) ==
          \E a \in AccessIds : accessHandles[a].open /\ accessHandles[a].env = env
                               /\ accessHandles[a].entry = e
    IN
    /\ ~alive[env] /\ env \notin releasedEnvironments
    /\ releasedEnvironments' = releasedEnvironments \cup {env}
    /\ entries' = [e \in EntryIds |->
          IF Exclusive(e) THEN Release(entries[e])
          ELSE IF HeldCount(e) = 0 THEN entries[e]
          ELSE [entries[e] EXCEPT !.count = @ - HeldCount(e),
                  !.lock = IF entries[e].count = HeldCount(e)
                           THEN "open" ELSE @]]
    /\ writables' = [w \in WritableIds |->
          IF writables[w].env = env
          THEN [writables[w] EXCEPT !.open = FALSE, !.copyActive = FALSE]
          ELSE writables[w]]
    /\ accessHandles' = [a \in AccessIds |->
          IF accessHandles[a].env = env THEN [accessHandles[a] EXCEPT !.open = FALSE]
          ELSE accessHandles[a]]
    /\ reads' = [s \in StreamIds |->
          IF reads[s].env = env
          THEN [reads[s] EXCEPT !.active = FALSE, !.held = FALSE]
          ELSE reads[s]]
    /\ UNCHANGED << locators, scriptObjects, syncReply, fileSystemQueue, taskQueues,
                    syncCount, history, copies >>

-----------------------------------------------------------------------------

\* The initial state. With Preopened, the root and one empty file exist and each
\* environment holds both handles.
Init ==
    \* Parallel state. With Preopened the root and first file locators exist.
    LET first == CHOOSE n \in Names : TRUE IN
    /\ locators = [l \in LocatorIds |->
          IF Preopened /\ l = 1 THEN RootLocator
          ELSE IF Preopened /\ l = 2 THEN ChildLocator(first) ELSE NoLocator]
    \* An entry, documented at AbsentEntry.
    /\ entries = [e \in EntryIds |->
          IF Preopened /\ e = 1
          THEN NewEntry(CHOOSE n \in Names : TRUE) ELSE AbsentEntry]
    /\ history = [e \in EntryIds |->
          IF Preopened /\ e = 1 THEN << <<>> >> ELSE <<>>]
    /\ writables = [w \in WritableIds |-> NoSwap]
    /\ accessHandles = [a \in AccessIds |-> NoAccess]
    /\ reads = [s \in StreamIds |-> NoReader]
    /\ releasedEnvironments = {}
    /\ alive = [e \in Environments |-> TRUE]
    \* Script objects
    \* FileSystemDirectoryHandle of the root: the id of its locator.
    \* A FileSystemDirectoryHandle: whether it exists, and its locator.
    /\ fsDirectoryHandles = [e \in Environments |->
          [created |-> Preopened, locator |-> IF Preopened THEN 1 ELSE 0]]
    \* A FileSystemFileHandle: whether it exists, its event loop, its locator and
    \* its name. When Preopened, each event loop holds one for the first name.
    /\ fsFileHandles =
          LET n == Cardinality(Environments)
              order == CHOOSE o \in [1..n -> Environments] :
                          \A x, y \in 1..n : x # y => o[x] # o[y]
          IN [h \in FileHandleIds |->
                IF Preopened /\ h <= n
                THEN [created |-> TRUE, env |-> order[h], locator |-> 2,
                      name |-> first]
                ELSE [created |-> FALSE, env |-> NoSwap.env, locator |-> 0,
                      name |-> first]]
    /\ fsWritables = [w \in WritableIds |-> NoWritable]
    /\ fsSyncAccessHandles = [a \in AccessIds |-> NoHandle]
    /\ blobFiles = [f \in FileIds |-> NoFile]
    /\ readableStreams = [s \in StreamIds |-> NoStream]
    /\ promises = [p \in PromiseIds |-> NoPromise]
    /\ paused = [e \in Environments |-> FALSE]
    /\ syncReply = [e \in Environments |-> NoReply]
    /\ fileSystemQueue = <<>>
    /\ taskQueues = [e \in Environments |-> <<>>]
    /\ syncCount = 0
    /\ copies = {}

\* Any script call by any environment.
ScriptStep ==
    \E env \in Environments :
        \/ StorageManagerGetDirectory(env)
        \/ \E n \in Names :
              \/ \E flag \in BOOLEAN :
                    FileSystemDirectoryHandleGetFileHandle(env, n, flag)
              \/ FileSystemDirectoryHandleRemoveEntry(env, n)
        \/ \E h \in FileHandleIds :
              \/ \E flag \in BOOLEAN :
                    FileSystemFileHandleCreateWritable(env, h, flag)
              \/ FileSystemFileHandleGetFile(env, h)
              \/ FileSystemFileHandleCreateSyncAccessHandle(env, h)
        \/ \E w \in WritableIds :
              \/ CloseAlgorithm(env, w) \/ WritableStreamAbort(env, w)
              \/ WriteAChunkRejectedInScript(env, w)
              \/ \E v \in Values : WriteAChunkWithBufferSource(env, w, v)
              \/ \E f \in FileIds : WriteAChunkWithFile(env, w, f)
        \/ \E a \in AccessIds :
              \/ FileSystemSyncAccessHandleRead(env, a)
              \/ FileSystemSyncAccessHandleClose(env, a)
              \/ \E v \in Values : FileSystemSyncAccessHandleWrite(env, a, v)
        \/ \E f \in FileIds, s \in StreamIds : BlobGetStream(env, f, s)

WriteCopyChunkFor(w) ==
    \E env \in Environments, value \in Values :
        WriteCopyChunk(env, w, value)

Next ==
    \/ ScriptStep
    \/ ProcessFileSystemQueue
    \/ \E s \in StreamIds : ReadChunk(s)
    \/ \E env \in Environments, s \in StreamIds : CancelStream(env, s)
    \/ \E w \in WritableIds : WriteCopyChunkFor(w)
    \/ \E env \in Environments :
          \/ RunTask(env) \/ ResumeWorker(env)
          \/ Unload(env) \/ ReleaseEnvironment(env)

\* Queued steps, reads, tasks, resumption and release eventually happen. Script is
\* never forced to make a call or to unload.
Fairness ==
    /\ WF_vars(ProcessFileSystemQueue)
    /\ \A s \in StreamIds : WF_vars(ReadChunk(s))
    /\ \A w \in WritableIds : WF_vars(WriteCopyChunkFor(w))
    /\ \A env \in Environments :
          /\ WF_vars(RunTask(env))
          /\ WF_vars(ResumeWorker(env))
          /\ WF_vars(ReleaseEnvironment(env))

Spec == Init /\ [][Next]_vars /\ Fairness

-----------------------------------------------------------------------------
(* Properties.                                                             *)

\* Values stay in their domains.
TypeOK ==
    /\ \A l \in LocatorIds :
          locators[l].created => locators[l].kind \in {"directory", "file"}
    /\ \A e \in EntryIds :
          /\ entries[e].data \in Data
          /\ entries[e].lock \in {"open", "taken-shared", "taken-exclusive"}
          /\ entries[e].count \in 0..(2 * MaxWritables + MaxStreams)
    /\ \A w \in WritableIds :
          /\ writables[w].data \in Data
          /\ writables[w].copyActive \in BOOLEAN
          /\ writables[w].copyActive => writables[w].copyEntry \in EntryIds
          /\ fsWritables[w].state \in
                {"none", "open", "aborting", "errored", "closed"}
    /\ \A s \in StreamIds :
          readableStreams[s].state \in {"none", "readable", "closed", "errored"}
    /\ releasedEnvironments \subseteq {e \in Environments : ~alive[e]}

\* The holders of an entry's lock.
SwapsOn(e) == {w \in WritableIds : writables[w].open /\ writables[w].entry = e}
CopyHoldersOn(e) ==
    {w \in WritableIds : writables[w].open /\ writables[w].copyActive
                         /\ writables[w].copyEntry = e}
AccessesOn(e) == {a \in AccessIds : accessHandles[a].open /\ accessHandles[a].entry = e}
ReadsOn(e) ==
    {s \in StreamIds : reads[s].active /\ reads[s].held /\ reads[s].entry = e}

\* A lock state describes exactly who holds the entry, so an exclusive lock
\* excludes every other holder. https://fs.spec.whatwg.org/#file-entry-lock
LocksMatchHolders ==
    \A e \in EntryIds :
        CASE entries[e].lock = "open" ->
                SwapsOn(e) = {} /\ CopyHoldersOn(e) = {} /\ AccessesOn(e) = {}
                /\ ReadsOn(e) = {}
          [] entries[e].lock = "taken-shared" ->
                /\ AccessesOn(e) = {}
                /\ SwapsOn(e) \cup CopyHoldersOn(e) \cup ReadsOn(e) # {}
                /\ entries[e].count = Cardinality(SwapsOn(e))
                                         + Cardinality(CopyHoldersOn(e))
                                         + Cardinality(ReadsOn(e))
          [] OTHER ->
                /\ SwapsOn(e) = {} /\ CopyHoldersOn(e) = {}
                /\ ReadsOn(e) = {}
                /\ Cardinality(AccessesOn(e)) = 1

\* A locked entry stays in its directory.
LockedEntriesArePresent ==
    \A e \in EntryIds : entries[e].lock # "open" => entries[e].present

\* Every change of data was recorded and raised the version.
HistoryMatchesContents ==
    \A e \in EntryIds :
        entries[e].used =>
            /\ entries[e].version = Len(history[e])
            /\ entries[e].data = history[e][entries[e].version]

\* a is a prefix of b.
IsPrefix(a, b) == Len(a) <= Len(b) /\ SubSeq(b, 1, Len(a)) = a

\* A stream yields bytes of the version its File refers to, and a closed stream
\* yields all of them. https://w3c.github.io/FileAPI/#snapshot-state
ChunksComeFromTheReferencedVersion ==
    \A s \in StreamIds :
        readableStreams[s].state # "none" =>
            LET bytes == history[readableStreams[s].entry][readableStreams[s].version] IN
            /\ IsPrefix(readableStreams[s].chunks, bytes)
            /\ readableStreams[s].state = "closed" => readableStreams[s].chunks = bytes

\* A file reference copy holds exactly the bytes of its version.
CopiesAreExact == \A c \in copies : c[3] = history[c[1]][c[2]]

\* Release leaves nothing behind.
NoHolderForReleasedEnvironment ==
    /\ \A w \in WritableIds : writables[w].open => writables[w].env \notin releasedEnvironments
    /\ \A a \in AccessIds : accessHandles[a].open => accessHandles[a].env \notin releasedEnvironments
    /\ \A s \in StreamIds :
          reads[s].active /\ reads[s].held => reads[s].env \notin releasedEnvironments

\* Script cannot close or abort an errored stream, so its lock is free or the
\* message that frees it is queued.
ErroredStreamHoldsNoLock ==
    \A w \in WritableIds :
        fsWritables[w].state = "errored" =>
            \/ ~writables[w].open
            \/ \E i \in 1..Len(fileSystemQueue) :
                  /\ fileSystemQueue[i].type = "abort_writable"
                  /\ fileSystemQueue[i].id = w

\* A paused worker has a reply ready or a request still queued.
PausedWorkerGetsAReply ==
    \A env \in Environments :
        paused[env] =>
            \/ syncReply[env].ready
            \/ \E i \in 1..Len(fileSystemQueue) :
                  /\ fileSystemQueue[i].env = env
                  /\ fileSystemQueue[i].type \in
                        {"access_read", "access_write", "access_close"}

\* Every locator that script holds was created in parallel.
HandlesHaveLocators ==
    /\ \A env \in Environments :
          fsDirectoryHandles[env].created =>
              /\ locators[fsDirectoryHandles[env].locator].created
              /\ locators[fsDirectoryHandles[env].locator].kind = "directory"
    /\ \A h \in FileHandleIds :
          fsFileHandles[h].created =>
              LET l == fsFileHandles[h].locator IN
              /\ locators[l].created /\ locators[l].kind = "file"
              /\ NameOf(l) = fsFileHandles[h].name

\* File contents change only under a lock, with a new version.
ContentsChangeUnderALock ==
    [][\A e \in EntryIds :
          entries[e].used /\ entries'[e].data # entries[e].data
              => /\ entries[e].lock # "open"
                 /\ entries'[e].version = entries[e].version + 1]_vars

\* No step changes both parallel state and script objects.
SidesStaySeparate == [][parallelState' = parallelState \/ scriptObjects' = scriptObjects]_vars

\* Liveness: every pause ends.
PausedWorkersResume ==
    \A env \in Environments : paused[env] ~> ~paused[env]

\* Liveness: an errored stream's lock is eventually released.
ErroredStreamsAreReleased ==
    \A w \in WritableIds :
        fsWritables[w].state = "errored" ~> ~writables[w].open

\* Liveness: every promise is settled, or dropped with its environment.
PromisesSettle ==
    \A p \in PromiseIds :
        promises[p].created
            ~> (promises[p].state # "pending" \/ ~alive[promises[p].env])

\* Liveness: net releases every unloaded environment.
UnloadReleasesEverything ==
    \A env \in Environments : ~alive[env] ~> env \in releasedEnvironments
=============================================================================
