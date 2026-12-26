------------------------- MODULE FileSystemTrace -------------------------
EXTENDS Naturals, Sequences, FiniteSets, TLC, FileSystemTraceData

VARIABLES
    locators,
    entries,
    writables,
    accessHandles,
    reads,
    releasedEnvironments,
    fsDirectoryHandles,
    fsFileHandles,
    fsWritables,
    fsSyncAccessHandles,
    blobFiles,
    readableStreams,
    promises,
    alive,
    paused,
    fileSystemQueue,
    taskQueues,
    syncReply,
    syncCount,
    history,
    copies,
    trace_index

vars == <<locators, entries, writables, accessHandles, reads,
          releasedEnvironments, fsDirectoryHandles, fsFileHandles, fsWritables,
          fsSyncAccessHandles, blobFiles, readableStreams, promises, alive,
          paused, fileSystemQueue, taskQueues, syncReply, syncCount, history,
          copies, trace_index>>

Base == INSTANCE FileSystem WITH
    Environments <- TraceEnvironments,
    Workers <- TraceWorkers,
    Names <- TraceNames,
    Values <- TraceValues,
    MaxLength <- TraceMaxLength,
    MaxEntries <- TraceMaxEntries,
    MaxPromises <- TraceMaxPromises,
    MaxSyncCalls <- TraceMaxSyncCalls,
    MaxWritables <- TraceMaxWritables,
    MaxAccessHandles <- TraceMaxAccessHandles,
    MaxFiles <- TraceMaxFiles,
    MaxStreams <- TraceMaxStreams,
    MaxUnloads <- TraceMaxUnloads,
    Preopened <- FALSE,
    ReleaseOnSinkFailure <- TRUE,
    locators <- locators,
    entries <- entries,
    writables <- writables,
    accessHandles <- accessHandles,
    reads <- reads,
    releasedEnvironments <- releasedEnvironments,
    fsDirectoryHandles <- fsDirectoryHandles,
    fsFileHandles <- fsFileHandles,
    fsWritables <- fsWritables,
    fsSyncAccessHandles <- fsSyncAccessHandles,
    blobFiles <- blobFiles,
    readableStreams <- readableStreams,
    promises <- promises,
    alive <- alive,
    paused <- paused,
    fileSystemQueue <- fileSystemQueue,
    taskQueues <- taskQueues,
    syncReply <- syncReply,
    syncCount <- syncCount,
    history <- history,
    copies <- copies

TraceLength == Len(Trace)

CurrentEntry ==
    IF trace_index \in 1..TraceLength
    THEN Trace[trace_index]
    ELSE [event |-> "", event_args |-> <<>>]

CurrentEvent == CurrentEntry.event
CurrentArgs == CurrentEntry.event_args

EventArg(position) == CurrentArgs[position]

Advance == trace_index' = trace_index + 1

HeadMessage ==
    IF fileSystemQueue = <<>> THEN [type |-> "", env |-> ""] ELSE Head(fileSystemQueue)

HandleOf(env, name) ==
    CHOOSE h \in 1..(Cardinality(TraceEnvironments) * Cardinality(TraceNames)) :
        fsFileHandles[h].created /\ fsFileHandles[h].env = env
        /\ fsFileHandles[h].name = name

FileOf(env, entry, version) ==
    CHOOSE f \in 1..TraceMaxFiles :
        blobFiles[f].used /\ blobFiles[f].env = env
        /\ blobFiles[f].entry = entry /\ blobFiles[f].version = version

Init ==
    /\ Base!Init
    /\ trace_index = 1

StorageManagerGetDirectoryTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "StorageManagerGetDirectory"
    /\ Len(CurrentArgs) = 1
    /\ Base!StorageManagerGetDirectory(EventArg(1))
    /\ Advance

FileSystemDirectoryHandleGetFileHandleTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FileSystemDirectoryHandleGetFileHandle"
    /\ Len(CurrentArgs) = 3
    /\ Base!FileSystemDirectoryHandleGetFileHandle(EventArg(1), EventArg(2), EventArg(3))
    /\ Advance

FileSystemDirectoryHandleRemoveEntryTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FileSystemDirectoryHandleRemoveEntry"
    /\ Len(CurrentArgs) = 2
    /\ Base!FileSystemDirectoryHandleRemoveEntry(EventArg(1), EventArg(2))
    /\ Advance

FileSystemFileHandleCreateWritableTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FileSystemFileHandleCreateWritable"
    /\ Len(CurrentArgs) = 3
    /\ LET h == HandleOf(EventArg(1), EventArg(2))
       IN Base!FileSystemFileHandleCreateWritable(EventArg(1), h, EventArg(3))
    /\ Advance

WriteAChunkWithBufferSourceTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "WriteAChunkWithBufferSource"
    /\ Len(CurrentArgs) = 3
    /\ Base!WriteAChunkWithBufferSource(EventArg(1), EventArg(2), EventArg(3))
    /\ Advance

WriteCopyChunkTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "WriteCopyChunk"
    /\ Len(CurrentArgs) = 3
    /\ Base!WriteCopyChunk(EventArg(1), EventArg(2), EventArg(3))
    /\ Advance

WriteAChunkWithFileTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "WriteAChunkWithFile"
    /\ Len(CurrentArgs) = 4
    /\ LET f == FileOf(EventArg(1), EventArg(3), EventArg(4))
       IN Base!WriteAChunkWithFile(EventArg(1), EventArg(2), f)
    /\ Advance

CloseAlgorithmTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CloseAlgorithm"
    /\ Len(CurrentArgs) = 2
    /\ Base!CloseAlgorithm(EventArg(1), EventArg(2))
    /\ Advance

WriteAChunkRejectedInScriptTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "WriteAChunkRejectedInScript"
    /\ Len(CurrentArgs) = 2
    /\ Base!WriteAChunkRejectedInScript(EventArg(1), EventArg(2))
    /\ Advance

WritableStreamAbortTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "WritableStreamAbort"
    /\ Len(CurrentArgs) = 2
    /\ Base!WritableStreamAbort(EventArg(1), EventArg(2))
    /\ Advance

FileSystemFileHandleCreateSyncAccessHandleTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FileSystemFileHandleCreateSyncAccessHandle"
    /\ Len(CurrentArgs) = 2
    /\ LET h == HandleOf(EventArg(1), EventArg(2))
       IN Base!FileSystemFileHandleCreateSyncAccessHandle(EventArg(1), h)
    /\ Advance

FileSystemSyncAccessHandleReadTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FileSystemSyncAccessHandleRead"
    /\ Len(CurrentArgs) = 2
    /\ Base!FileSystemSyncAccessHandleRead(EventArg(1), EventArg(2))
    /\ Advance

FileSystemSyncAccessHandleWriteTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FileSystemSyncAccessHandleWrite"
    /\ Len(CurrentArgs) = 3
    /\ Base!FileSystemSyncAccessHandleWrite(EventArg(1), EventArg(2), EventArg(3))
    /\ Advance

FileSystemSyncAccessHandleCloseTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FileSystemSyncAccessHandleClose"
    /\ Len(CurrentArgs) = 2
    /\ Base!FileSystemSyncAccessHandleClose(EventArg(1), EventArg(2))
    /\ Advance

FileSystemFileHandleGetFileTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FileSystemFileHandleGetFile"
    /\ Len(CurrentArgs) = 2
    /\ LET h == HandleOf(EventArg(1), EventArg(2))
       IN Base!FileSystemFileHandleGetFile(EventArg(1), h)
    /\ Advance

BlobGetStreamTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "BlobGetStream"
    /\ Len(CurrentArgs) = 4
    /\ LET f == FileOf(EventArg(1), EventArg(2), EventArg(3))
       IN Base!BlobGetStream(EventArg(1), f, EventArg(4))
    /\ Advance

ParallelStep(type, fails) ==
    /\ trace_index \in 1..TraceLength
    /\ fileSystemQueue # <<>>
    /\ HeadMessage.type = type
    /\ HeadMessage.env \notin releasedEnvironments
    /\ fileSystemQueue' = Tail(fileSystemQueue)
    /\ Base!ProcessFileSystemQueueBody(fails)
    /\ Advance

GetDirectoryStepsTrace ==
    /\ CurrentEvent = "GetDirectorySteps"
    /\ Len(CurrentArgs) = 1
    /\ ParallelStep("get_directory", TRUE)

GetFileHandleStepsTrace ==
    /\ CurrentEvent = "GetFileHandleSteps"
    /\ Len(CurrentArgs) = 2
    /\ ParallelStep("get_file_handle", TRUE)

RemoveEntryStepsTrace ==
    /\ CurrentEvent = "RemoveEntrySteps"
    /\ Len(CurrentArgs) = 1
    /\ ParallelStep("remove_entry", TRUE)

CreateWritableStepsTrace ==
    /\ CurrentEvent = "CreateWritableSteps"
    /\ Len(CurrentArgs) = 2
    /\ ParallelStep("create_writable", TRUE)

WriteAChunkStepsTrace ==
    /\ CurrentEvent = "WriteAChunkSteps"
    /\ Len(CurrentArgs) = 1
    /\ ParallelStep("write", TRUE)

CloseAlgorithmStepsTrace ==
    /\ CurrentEvent = "CloseAlgorithmSteps"
    /\ Len(CurrentArgs) = 2
    /\ ParallelStep("close_writable", EventArg(2))

AbortAlgorithmStepsTrace ==
    /\ CurrentEvent = "AbortAlgorithmSteps"
    /\ Len(CurrentArgs) = 1
    /\ ParallelStep("abort_writable", TRUE)

CreateSyncAccessHandleStepsTrace ==
    /\ CurrentEvent = "CreateSyncAccessHandleSteps"
    /\ Len(CurrentArgs) = 2
    /\ ParallelStep("create_access", TRUE)

ReadStepsTrace ==
    /\ CurrentEvent = "ReadSteps"
    /\ Len(CurrentArgs) = 1
    /\ ParallelStep("access_read", TRUE)

WriteStepsTrace ==
    /\ CurrentEvent = "WriteSteps"
    /\ Len(CurrentArgs) = 1
    /\ ParallelStep("access_write", TRUE)

CloseStepsTrace ==
    /\ CurrentEvent = "CloseSteps"
    /\ Len(CurrentArgs) = 1
    /\ ParallelStep("access_close", TRUE)

GetFileStepsTrace ==
    /\ CurrentEvent = "GetFileSteps"
    /\ Len(CurrentArgs) = 1
    /\ ParallelStep("get_file", TRUE)

GetStreamStepsTrace ==
    /\ CurrentEvent = "GetStreamSteps"
    /\ Len(CurrentArgs) = 1
    /\ ParallelStep("get_stream", TRUE)

ReadChunkTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ReadChunk"
    /\ Len(CurrentArgs) = 2
    /\ Base!ReadChunk(EventArg(2))
    /\ Advance

CancelStreamTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CancelStream"
    /\ Len(CurrentArgs) = 2
    /\ Base!CancelStream(EventArg(1), EventArg(2))
    /\ Advance

RunTaskTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "RunTask"
    /\ Len(CurrentArgs) = 1
    /\ Base!RunTask(EventArg(1))
    /\ Advance

ResumeWorkerTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ResumeWorker"
    /\ Len(CurrentArgs) = 1
    /\ Base!ResumeWorker(EventArg(1))
    /\ Advance

UnloadTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "Unload"
    /\ Len(CurrentArgs) = 1
    /\ Base!Unload(EventArg(1))
    /\ Advance

ReleaseEnvironmentTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ReleaseEnvironment"
    /\ Len(CurrentArgs) = 1
    /\ Base!ReleaseEnvironment(EventArg(1))
    /\ Advance

Done ==
    /\ trace_index > TraceLength
    /\ UNCHANGED vars

Next ==
    \/ StorageManagerGetDirectoryTrace
    \/ FileSystemDirectoryHandleGetFileHandleTrace
    \/ FileSystemDirectoryHandleRemoveEntryTrace
    \/ FileSystemFileHandleCreateWritableTrace
    \/ WriteAChunkWithBufferSourceTrace
    \/ WriteAChunkWithFileTrace
    \/ WriteCopyChunkTrace
    \/ CloseAlgorithmTrace
    \/ WriteAChunkRejectedInScriptTrace
    \/ WritableStreamAbortTrace
    \/ FileSystemFileHandleCreateSyncAccessHandleTrace
    \/ FileSystemSyncAccessHandleReadTrace
    \/ FileSystemSyncAccessHandleWriteTrace
    \/ FileSystemSyncAccessHandleCloseTrace
    \/ FileSystemFileHandleGetFileTrace
    \/ BlobGetStreamTrace
    \/ GetDirectoryStepsTrace
    \/ GetFileHandleStepsTrace
    \/ RemoveEntryStepsTrace
    \/ CreateWritableStepsTrace
    \/ WriteAChunkStepsTrace
    \/ CloseAlgorithmStepsTrace
    \/ AbortAlgorithmStepsTrace
    \/ CreateSyncAccessHandleStepsTrace
    \/ ReadStepsTrace
    \/ WriteStepsTrace
    \/ CloseStepsTrace
    \/ GetFileStepsTrace
    \/ GetStreamStepsTrace
    \/ ReadChunkTrace
    \/ CancelStreamTrace
    \/ RunTaskTrace
    \/ ResumeWorkerTrace
    \/ UnloadTrace
    \/ ReleaseEnvironmentTrace
    \/ Done

Spec == Init /\ [][Next]_vars

TypeOK == Base!TypeOK
LocksMatchHolders == Base!LocksMatchHolders
LockedEntriesArePresent == Base!LockedEntriesArePresent
HistoryMatchesContents == Base!HistoryMatchesContents
ChunksComeFromTheReferencedVersion == Base!ChunksComeFromTheReferencedVersion
CopiesAreExact == Base!CopiesAreExact
NoHolderForReleasedEnvironment == Base!NoHolderForReleasedEnvironment
ErroredStreamHoldsNoLock == Base!ErroredStreamHoldsNoLock
PausedWorkerGetsAReply == Base!PausedWorkerGetsAReply
HandlesHaveLocators == Base!HandlesHaveLocators
ContentsChangeUnderALock == Base!ContentsChangeUnderALock
SidesStaySeparate == Base!SidesStaySeparate

=============================================================================
