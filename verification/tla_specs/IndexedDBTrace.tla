------------------------- MODULE IndexedDBTrace -------------------------
EXTENDS Naturals, Sequences, TLC, IndexedDBTraceData

VARIABLES
    storageKeyOf,
    openRequests,
    connectionQueues,
    databases,
    connections,
    transactions,
    requests,
    idbOpenRequests,
    idbDatabases,
    idbTransactions,
    idbRequests,
    promises,
    parallelQueue,
    taskQueues,
    dispatchingTasks,
    transactionCount,
    tx_alias,
    trace_index

vars == <<storageKeyOf, openRequests, connectionQueues, databases,
          connections, transactions, requests, idbOpenRequests, idbDatabases,
          idbTransactions, idbRequests, promises, parallelQueue, taskQueues,
          dispatchingTasks, transactionCount, tx_alias, trace_index>>

Base == INSTANCE IndexedDB WITH
    Environments <- TraceEnvironments,
    StorageKeys <- TraceStorageKeys,
    DatabaseNames <- TraceDatabaseNames,
    StoreNames <- TraceStoreNames,
    IndexNames <- TraceIndexNames,
    MaxOpenRequests <- TraceMaxOpenRequests,
    MaxTransactions <- TraceMaxTransactions,
    MaxRequests <- TraceMaxRequests,
    MaxPromises <- TraceMaxPromises,
    MaxVersion <- TraceMaxVersion,
    MaxQueueLength <- TraceMaxQueueLength,
    MaxSchemaChanges <- TraceMaxSchemaChanges,
    storageKeyOf <- storageKeyOf,
    openRequests <- openRequests,
    connectionQueues <- connectionQueues,
    databases <- databases,
    connections <- connections,
    transactions <- transactions,
    requests <- requests,
    idbOpenRequests <- idbOpenRequests,
    idbDatabases <- idbDatabases,
    idbTransactions <- idbTransactions,
    idbRequests <- idbRequests,
    promises <- promises,
    parallelQueue <- parallelQueue,
    taskQueues <- taskQueues,
    dispatchingTasks <- dispatchingTasks,
    transactionCount <- transactionCount

TraceLength == Len(Trace)

CurrentEntry ==
    IF trace_index \in 1..TraceLength
    THEN Trace[trace_index]
    ELSE [event |-> "", event_args |-> <<>>]

CurrentEvent == CurrentEntry.event
CurrentArgs == CurrentEntry.event_args

EventArg(position) == CurrentArgs[position]

Advance == trace_index' = trace_index + 1

TxOf(code) == CHOOSE model \in 1..TraceMaxTransactions :
    <<code, model>> \in tx_alias

Init ==
    /\ Base!Init
    /\ tx_alias = {}
    /\ trace_index = 1

IDBFactoryOpenTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBFactoryOpen"
    /\ Len(CurrentArgs) = 4
    /\ LET open == EventArg(1)
           env == EventArg(2)
           name == EventArg(3)
           version == EventArg(4)
       IN
       /\ Base!IDBFactoryOpen(open, env, name, version)
       /\ Advance
       /\ UNCHANGED tx_alias
       /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf

IDBFactoryDeleteDatabaseTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBFactoryDeleteDatabase"
    /\ Len(CurrentArgs) = 3
    /\ LET open == EventArg(1)
           env == EventArg(2)
           name == EventArg(3)
       IN
       /\ Base!IDBFactoryDeleteDatabase(open, env, name)
       /\ Advance
       /\ UNCHANGED tx_alias
       /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf

IDBDatabaseTransactionTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBDatabaseTransaction"
    /\ Len(CurrentArgs) = 4
    /\ LET code == EventArg(1)
           conn == EventArg(2)
           mode == EventArg(3)
           scope == EventArg(4)
       IN
       /\ Base!IDBDatabaseTransaction(conn, mode, scope)
       /\ tx_alias' = tx_alias \cup {<<code, transactionCount'>>}
       /\ Advance
       /\ UNCHANGED storageKeyOf

IDBDatabaseCreateObjectStoreTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBDatabaseCreateObjectStore"
    /\ Len(CurrentArgs) = 2
    /\ Base!IDBDatabaseCreateObjectStore(TxOf(EventArg(1)), EventArg(2))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf

IDBDatabaseDeleteObjectStoreTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBDatabaseDeleteObjectStore"
    /\ Len(CurrentArgs) = 2
    /\ Base!IDBDatabaseDeleteObjectStore(TxOf(EventArg(1)), EventArg(2))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf

IDBObjectStoreCreateIndexTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBObjectStoreCreateIndex"
    /\ Len(CurrentArgs) = 3
    /\ Base!IDBObjectStoreCreateIndex(TxOf(EventArg(1)), EventArg(2), EventArg(3))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf

IDBTransactionCommitTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBTransactionCommit"
    /\ Len(CurrentArgs) = 1
    /\ Base!IDBTransactionCommit(TxOf(EventArg(1)))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf

AsynchronouslyExecuteRequestTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "AsynchronouslyExecuteRequest"
    /\ Len(CurrentArgs) = 2
    /\ Base!AsynchronouslyExecuteRequest(EventArg(1), TxOf(EventArg(2)))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf

DispatchExecuteRequestTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "DispatchExecuteRequest"
    /\ Len(CurrentArgs) = 2
    /\ Base!DispatchExecuteRequest(TxOf(EventArg(1)), EventArg(2))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

ExecuteRequestTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ExecuteRequest"
    /\ Len(CurrentArgs) = 1
    /\ Base!ExecuteRequest(TxOf(EventArg(1)))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

HeadMessage ==
    IF parallelQueue = <<>> THEN [type |-> ""] ELSE Head(parallelQueue)

HeadTask(env) ==
    IF taskQueues[env] = <<>>
    THEN [type |-> "", succeeded |-> FALSE]
    ELSE Head(taskQueues[env])

ParallelHandlerTrace(types) ==
    /\ trace_index \in 1..TraceLength
    /\ HeadMessage.type \in types
    /\ Base!ProcessParallelQueue
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

AddToConnectionQueueTrace ==
    /\ CurrentEvent = "AddToConnectionQueue"
    /\ ParallelHandlerTrace({"open", "delete"})

CreateTransactionTrace ==
    /\ CurrentEvent = "CreateTransaction"
    /\ ParallelHandlerTrace({"create_transaction"})

UpdateParallelStoreAndIndexSetsTrace ==
    /\ CurrentEvent = "UpdateParallelStoreAndIndexSets"
    /\ ParallelHandlerTrace({"create_object_store", "delete_object_store",
                             "create_index", "delete_index",
                             "rename_object_store", "rename_index"})

AddToParallelRequestListTrace ==
    /\ CurrentEvent = "AddToParallelRequestList"
    /\ ParallelHandlerTrace({"execute_request"})

BeginCommitATransactionTrace ==
    /\ CurrentEvent = "BeginCommitATransaction"
    /\ ParallelHandlerTrace({"commit"})

AbortATransactionTrace ==
    /\ CurrentEvent = "AbortATransaction"
    /\ ParallelHandlerTrace({"abort"})

RequestEventFinishedTrace ==
    /\ CurrentEvent = "RequestEventFinished"
    /\ ParallelHandlerTrace({"request_event_finished"})

TransactionInactiveTrace ==
    /\ CurrentEvent = "TransactionInactive"
    /\ ParallelHandlerTrace({"transaction_inactive"})

RecordTransactionCommittedTrace ==
    /\ CurrentEvent = "RecordTransactionCommitted"
    /\ ParallelHandlerTrace({"transaction_committed"})

SetClosePendingFlagTrace ==
    /\ CurrentEvent = "SetClosePendingFlag"
    /\ ParallelHandlerTrace({"close"})

RecordDispatchedVersionChangeEventTrace ==
    /\ CurrentEvent = "RecordDispatchedVersionChangeEvent"
    /\ ParallelHandlerTrace({"versionchange_dispatched"})

SnapshotTheSetOfDatabasesTrace ==
    /\ CurrentEvent = "SnapshotTheSetOfDatabases"
    /\ ParallelHandlerTrace({"databases"})

TaskActionTrace(event, taskTypes) ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = event
    /\ Len(CurrentArgs) = 1
    /\ LET env == EventArg(1) IN
       /\ taskQueues[env] # <<>>
       /\ HeadTask(env).type \in taskTypes
       /\ Base!RunNextTask(env)
       /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    transactions, requests, transactionCount >>

RequestTaskActionTrace(event, succeeded) ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = event
    /\ Len(CurrentArgs) = 1
    /\ LET env == EventArg(1) IN
       /\ taskQueues[env] # <<>>
       /\ HeadTask(env).type = "request"
       /\ HeadTask(env).succeeded = succeeded
       /\ Base!RunNextTask(env)
       /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    transactions, requests, transactionCount >>

ReturnActionTrace(event, taskTypes) ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = event
    /\ Len(CurrentArgs) = 1
    /\ LET env == EventArg(1) IN
       /\ dispatchingTasks[env].type \in taskTypes
       /\ Base!ReturnFromHandler(env)
       /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    transactions, requests, transactionCount >>

RequestReturnActionTrace(event, succeeded) ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = event
    /\ Len(CurrentArgs) = 1
    /\ LET env == EventArg(1) IN
       /\ dispatchingTasks[env].type = "request"
       /\ dispatchingTasks[env].succeeded = succeeded
       /\ Base!ReturnFromHandler(env)
       /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    transactions, requests, transactionCount >>

FireUpgradeNeededEventTrace ==
    TaskActionTrace("FireUpgradeNeededEvent", {"upgradeneeded"})

FireEventAtOpenRequestTrace ==
    TaskActionTrace("FireEventAtOpenRequest",
                    {"open_success", "open_error", "delete_success", "blocked"})

FireVersionChangeEventTrace ==
    TaskActionTrace("FireVersionChangeEvent", {"versionchange"})

FireASuccessEventTrace ==
    RequestTaskActionTrace("FireASuccessEvent", TRUE)

FireAnErrorEventTrace ==
    RequestTaskActionTrace("FireAnErrorEvent", FALSE)

FireAbortErrorAtRequestTrace ==
    TaskActionTrace("FireAbortErrorAtRequest", {"abort_request"})

AbortTransactionStepsTrace ==
    TaskActionTrace("AbortTransactionSteps", {"transaction_aborted"})

FireCompleteEventTrace ==
    TaskActionTrace("FireCompleteEvent", {"complete_event"})

FireAbortEventTrace ==
    TaskActionTrace("FireAbortEvent", {"abort_event"})

FireCloseEventTrace ==
    TaskActionTrace("FireCloseEvent", {"close_event"})

SettlePromiseTrace ==
    TaskActionTrace("SettlePromise", {"settle_promise"})

ReturnFromUpgradeNeededHandlerTrace ==
    ReturnActionTrace("ReturnFromUpgradeNeededHandler", {"upgradeneeded"})

ReturnFromVersionChangeHandlerTrace ==
    ReturnActionTrace("ReturnFromVersionChangeHandler", {"versionchange"})

ReturnFromSuccessHandlerTrace ==
    RequestReturnActionTrace("ReturnFromSuccessHandler", TRUE)

ReturnFromErrorHandlerTrace ==
    RequestReturnActionTrace("ReturnFromErrorHandler", FALSE)

ReturnFromCompleteHandlerTrace ==
    ReturnActionTrace("ReturnFromCompleteHandler", {"complete_event"})

ReturnFromAbortHandlerTrace ==
    ReturnActionTrace("ReturnFromAbortHandler", {"abort_event"})

ReturnFromOtherHandlerTrace ==
    ReturnActionTrace("ReturnFromOtherHandler",
                      {"open_success", "open_error", "delete_success", "blocked",
                       "abort_request", "close_event", "settle_promise"})

DescribeDatabaseTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "DescribeDatabase"
    /\ Len(CurrentArgs) = 1
    /\ Base!DescribeDatabase(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

CompleteDescribeDatabaseTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CompleteDescribeDatabase"
    /\ Len(CurrentArgs) = 1
    /\ Base!CompleteDescribeDatabase(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

OpenADatabaseConnectionTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "OpenADatabaseConnection"
    /\ Len(CurrentArgs) = 1
    /\ Base!OpenADatabaseConnection(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

DeleteADatabaseTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "DeleteADatabase"
    /\ Len(CurrentArgs) = 1
    /\ Base!DeleteADatabase(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

WaitForAllEventsToBeFiredTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "WaitForAllEventsToBeFired"
    /\ Len(CurrentArgs) = 1
    /\ Base!WaitForAllEventsToBeFired(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

UpgradeADatabaseTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "UpgradeADatabase"
    /\ Len(CurrentArgs) = 2
    /\ LET open == EventArg(1)
       IN
       /\ Base!UpgradeADatabase(open)
       /\ tx_alias' = tx_alias \cup {<<EventArg(2), transactionCount'>>}
       /\ Advance
       /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks >>

WaitForUpgradeTransactionToFinishTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "WaitForUpgradeTransactionToFinish"
    /\ Len(CurrentArgs) = 1
    /\ Base!WaitForUpgradeTransactionToFinish(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

StartATransactionTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "StartATransaction"
    /\ Len(CurrentArgs) = 1
    /\ Base!StartATransaction(TxOf(EventArg(1)))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

WriteOutstandingChangesTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "WriteOutstandingChanges"
    /\ Len(CurrentArgs) = 1
    /\ Base!WriteOutstandingChanges(TxOf(EventArg(1)))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

AutomaticallyCommitATransactionTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "AutomaticallyCommitATransaction"
    /\ Len(CurrentArgs) = 1
    /\ Base!AutomaticallyCommitATransaction(TxOf(EventArg(1)))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

CleanupATransactionTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CleanupATransaction"
    /\ Len(CurrentArgs) = 1
    /\ Base!CleanupATransaction(TxOf(EventArg(1)))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    transactions, requests, transactionCount >>

IDBFactoryDatabasesTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBFactoryDatabases"
    /\ Len(CurrentArgs) = 2
    /\ Base!IDBFactoryDatabases(EventArg(1), EventArg(2))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf

IDBObjectStoreDeleteIndexTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBObjectStoreDeleteIndex"
    /\ Len(CurrentArgs) = 3
    /\ Base!IDBObjectStoreDeleteIndex(TxOf(EventArg(1)), EventArg(2), EventArg(3))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf

IDBObjectStoreRenameTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBObjectStoreRename"
    /\ Len(CurrentArgs) = 3
    /\ Base!IDBObjectStoreRename(TxOf(EventArg(1)), EventArg(2), EventArg(3))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf

IDBIndexRenameTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBIndexRename"
    /\ Len(CurrentArgs) = 4
    /\ Base!IDBIndexRename(TxOf(EventArg(1)), EventArg(2), EventArg(3), EventArg(4))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf

IDBTransactionAbortTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBTransactionAbort"
    /\ Len(CurrentArgs) = 1
    /\ Base!IDBTransactionAbort(TxOf(EventArg(1)))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf

AsynchronouslyExecuteRequestAgainTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "AsynchronouslyExecuteRequestAgain"
    /\ Len(CurrentArgs) = 1
    /\ Base!AsynchronouslyExecuteRequestAgain(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf

IDBDatabaseCloseTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "IDBDatabaseClose"
    /\ Len(CurrentArgs) = 1
    /\ Base!IDBDatabaseClose(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf

FinishDeletingADatabaseTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FinishDeletingADatabase"
    /\ Len(CurrentArgs) = 1
    /\ Base!FinishDeletingADatabase(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

ForceCloseADatabaseConnectionTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ForceCloseADatabaseConnection"
    /\ Len(CurrentArgs) = 1
    /\ Base!ForceCloseADatabaseConnection(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

CloseADatabaseConnectionTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CloseADatabaseConnection"
    /\ Len(CurrentArgs) = 1
    /\ Base!CloseADatabaseConnection(EventArg(1))
    /\ Advance
    /\ UNCHANGED tx_alias
    /\ UNCHANGED storageKeyOf
    /\ UNCHANGED << idbOpenRequests, idbDatabases, idbTransactions, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

TypeOK == Base!TypeOK
DatabasesWellFormed == Base!DatabasesWellFormed
QueuesWellFormed == Base!QueuesWellFormed
UpgradeIsExclusive == Base!UpgradeIsExclusive
UpgradeTransactionIsLive == Base!UpgradeTransactionIsLive
LiveTransactionHasCurrentVersion == Base!LiveTransactionHasCurrentVersion
ClosedConnectionHasNoLiveTransaction == Base!ClosedConnectionHasNoLiveTransaction
OverlappingStartedTransactionsAreReadOnly == Base!OverlappingStartedTransactionsAreReadOnly
ActiveTransactionsHaveAReason == Base!ActiveTransactionsHaveAReason
TransactionCreationIsSent == Base!TransactionCreationIsSent
TransactionsHaveTheSameIdentity == Base!TransactionsHaveTheSameIdentity
CommitIsSent == Base!CommitIsSent
FinishIsSent == Base!FinishIsSent
ParallelAbortReachesScript == Base!ParallelAbortReachesScript
CloseIsSent == Base!CloseIsSent
HandlerCanAlwaysReturn == Base!HandlerCanAlwaysReturn
SidesAgreeWhenSettled == Base!SidesAgreeWhenSettled
RequestObjectsAgree == Base!RequestObjectsAgree
NoPendingRequestAfterChangesWritten == Base!NoPendingRequestAfterChangesWritten
NoStuckWork == Base!NoStuckWork

Done ==
    /\ trace_index > TraceLength
    /\ UNCHANGED vars

Next ==
    \/ IDBFactoryOpenTrace
    \/ IDBFactoryDeleteDatabaseTrace
    \/ IDBFactoryDatabasesTrace
    \/ IDBDatabaseTransactionTrace
    \/ IDBDatabaseCloseTrace
    \/ IDBDatabaseCreateObjectStoreTrace
    \/ IDBDatabaseDeleteObjectStoreTrace
    \/ IDBObjectStoreCreateIndexTrace
    \/ IDBObjectStoreDeleteIndexTrace
    \/ IDBObjectStoreRenameTrace
    \/ IDBIndexRenameTrace
    \/ IDBTransactionCommitTrace
    \/ IDBTransactionAbortTrace
    \/ AsynchronouslyExecuteRequestTrace
    \/ AsynchronouslyExecuteRequestAgainTrace
    \/ DispatchExecuteRequestTrace
    \/ ExecuteRequestTrace
    \/ AddToConnectionQueueTrace
    \/ CreateTransactionTrace
    \/ UpdateParallelStoreAndIndexSetsTrace
    \/ AddToParallelRequestListTrace
    \/ BeginCommitATransactionTrace
    \/ AbortATransactionTrace
    \/ RequestEventFinishedTrace
    \/ TransactionInactiveTrace
    \/ RecordTransactionCommittedTrace
    \/ SetClosePendingFlagTrace
    \/ RecordDispatchedVersionChangeEventTrace
    \/ SnapshotTheSetOfDatabasesTrace
    \/ DescribeDatabaseTrace
    \/ CompleteDescribeDatabaseTrace
    \/ OpenADatabaseConnectionTrace
    \/ DeleteADatabaseTrace
    \/ WaitForAllEventsToBeFiredTrace
    \/ UpgradeADatabaseTrace
    \/ WaitForUpgradeTransactionToFinishTrace
    \/ FinishDeletingADatabaseTrace
    \/ ForceCloseADatabaseConnectionTrace
    \/ CloseADatabaseConnectionTrace
    \/ StartATransactionTrace
    \/ WriteOutstandingChangesTrace
    \/ AutomaticallyCommitATransactionTrace
    \/ CleanupATransactionTrace
    \/ FireUpgradeNeededEventTrace
    \/ FireEventAtOpenRequestTrace
    \/ FireVersionChangeEventTrace
    \/ FireASuccessEventTrace
    \/ FireAnErrorEventTrace
    \/ FireAbortErrorAtRequestTrace
    \/ AbortTransactionStepsTrace
    \/ FireCompleteEventTrace
    \/ FireAbortEventTrace
    \/ FireCloseEventTrace
    \/ SettlePromiseTrace
    \/ ReturnFromUpgradeNeededHandlerTrace
    \/ ReturnFromVersionChangeHandlerTrace
    \/ ReturnFromSuccessHandlerTrace
    \/ ReturnFromErrorHandlerTrace
    \/ ReturnFromCompleteHandlerTrace
    \/ ReturnFromAbortHandlerTrace
    \/ ReturnFromOtherHandlerTrace
    \/ Done

Spec == Init /\ [][Next]_vars

=============================================================================
