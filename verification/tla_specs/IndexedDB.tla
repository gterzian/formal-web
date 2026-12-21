------------------------------ MODULE IndexedDB ------------------------------
(***************************************************************************)
(* A model of the asynchronous steps of                                  *)
(* https://w3c.github.io/IndexedDB/.                                     *)
(*                                                                       *)
(* Links point at the ids that Bikeshed generates for the standard.      *)
(* Sentences in quotation marks are steps of the standard, copied under  *)
(* the W3C Software and Document License. They show where each part of   *)
(* an action sits in the algorithm that is modelled.                     *)
(*                                                                       *)
(* An environment is a window or worker. It has a storage key and one    *)
(* event loop with one task queue. Environments with the same storage    *)
(* key share databases.                                                  *)
(*                                                                       *)
(* Script objects (IDBOpenDBRequest, IDBDatabase, IDBTransaction and     *)
(* IDBRequest) are owned by event loops. Parallel state (databases,      *)
(* connections, open requests, connection queues, transactions and       *)
(* requests) is what the standard works on "in parallel".                *)
(*                                                                       *)
(* The two sides share no state. Script objects are changed by script    *)
(* calls and tasks; messages are added to the parallel queue, a single   *)
(* first-in first-out queue. Parallel state is changed by parallel        *)
(* steps; tasks are added to task queues. Messages and tasks are plain    *)
(* records with fields for their action and arguments.                    *)
(*                                                                       *)
(* A script call is enabled by conditions on script objects alone. It    *)
(* can come from an event handler, a timer or any other script, and no   *)
(* distinction is made between them.                                     *)
(*                                                                       *)
(* Native steps, which are the steps of the standard that browsers       *)
(* implement outside script, run when a task queued by the parallel      *)
(* steps is taken. When the native steps fire an event, control passes  *)
(* to script, and any enabled script call can happen. A separate         *)
(* "return from handler" action then continues the native steps.         *)
(*                                                                       *)
(* Actions are named after the method or algorithm of the standard that  *)
(* they model.                                                           *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets, TLC

CONSTANTS
    Environments, StorageKeys, DatabaseNames, StoreNames, IndexNames,
    MaxOpenRequests,   \* open requests, and therefore connections
    MaxTransactions,   \* transactions, including upgrade transactions
    MaxRequests,       \* IDBRequest objects
    MaxPromises,       \* promises returned by methods
    MaxVersion,        \* highest database version
    MaxQueueLength,    \* schema changes wait while the parallel queue is full
    MaxSchemaChanges   \* schema changes per upgrade transaction

VARIABLES
    storageKeyOf,      \* environment -> storage key, fixed by Init

    \* Parallel state
    openRequests,      \* requests to open or delete a database
    connectionQueues,  \* <<storage key, name>> -> sequence of open requests
    databases,         \* <<storage key, name>> -> database
    connections,       \* connection n is created by open request n
    transactions,
    requests,

    \* Script objects
    idbOpenRequests,   \* IDBOpenDBRequest
    idbDatabases,      \* IDBDatabase
    idbTransactions,   \* IDBTransaction
    idbRequests,       \* IDBRequest
    promises,          \* promises returned by methods, see Init

    \* Communication
    parallelQueue,     \* messages from event loops to parallel steps
    taskQueues,        \* environment -> sequence of queued tasks
    dispatchingTasks,  \* environment -> task waiting for the handler of the
                       \* event that its native steps fired

    transactionCount   \* source of transaction identifiers, in creation order

parallelState == << openRequests, connectionQueues, databases, connections,
                    transactions, requests >>
scriptObjects == << idbOpenRequests, idbDatabases, idbTransactions,
                    idbRequests, promises >>
communication == << parallelQueue, taskQueues, dispatchingTasks >>
vars == << storageKeyOf, openRequests, connectionQueues, databases,
           connections, transactions, requests, idbOpenRequests, idbDatabases,
           idbTransactions, idbRequests, promises, parallelQueue, taskQueues,
           dispatchingTasks, transactionCount >>

OpenRequestIds == 1..MaxOpenRequests
ConnectionIds == OpenRequestIds
TransactionIds == 1..MaxTransactions
RequestIds == 1..MaxRequests
PromiseIds == 1..MaxPromises
DatabaseIds == StorageKeys \X DatabaseNames
Versions == 0..MaxVersion

\* Permuting names gives an equivalent behaviour.

-----------------------------------------------------------------------------
(* Values.                                                                 *)

\* Fillers for the fields of unused slots.
AnyEnvironment == CHOOSE env \in Environments : TRUE
AnyName == CHOOSE name \in DatabaseNames : TRUE

\* A database that does not exist: "Let db be the database named name in
\* storageKey, or null otherwise." The fields are those of a database.
AbsentDatabase ==
    [exists |-> FALSE, version |-> 0, stores |-> {}, indexes |-> {},
     upgradeTransaction |-> 0]

\* Task fields: type is the action name, id is the target, succeeded is the outcome.
Task(type, id, succeeded) == [type |-> type, id |-> id, succeeded |-> succeeded]
Idle == Task("idle", 0, TRUE)
Message(type, id) == [type |-> type, id |-> id]

\* The error of a failed open request, as a task field.
OpenErrorTask(open, error) ==
    [type |-> "open_error", id |-> open, succeeded |-> FALSE, error |-> error]

\* The members of an IDBRequest that script observes, see
\* https://w3c.github.io/IndexedDB/#idbrequest
\*   transaction  request's transaction (#request-transaction), 0 for null
\*   done         request's done flag (#request-done-flag); the readyState
\*                getter returns "pending" while it is false
\*   result       request's result (#request-result)
\*   error        request's error (#request-error)
\* The source member (#request-source) is not modelled: object store handles,
\* index handles and cursors are outside the model, so every request is made
\* without a source.
Pending(tx) ==
    [transaction |-> tx, done |-> FALSE, result |-> "none", error |-> "none"]
Succeeded(tx) ==
    [transaction |-> tx, done |-> TRUE, result |-> "value", error |-> "none"]
Failed(tx, error) ==
    [transaction |-> tx, done |-> TRUE, result |-> "undefined",
     error |-> error]

Range(seq) == { seq[i] : i \in 1..Len(seq) }
Without(seq, item) == SelectSeq(seq, LAMBDA other : other # item)

RECURSIVE RemoveFirst(_, _)
RemoveFirst(seq, item) ==
    IF seq = <<>> THEN <<>>
    ELSE IF Head(seq) = item THEN Tail(seq)
    ELSE <<Head(seq)>> \o RemoveFirst(Tail(seq), item)

RECURSIVE Unique(_)
Unique(seq) ==
    IF seq = <<>> THEN <<>>
    ELSE IF Len(seq) = 1 THEN seq
    ELSE LET last == seq[Len(seq)]
             prefix == SubSeq(seq, 1, Len(seq) - 1)
         IN Unique(Without(prefix, last)) \o <<last>>

RECURSIVE Ascending(_)
Ascending(set) ==
    IF set = {} THEN <<>>
    ELSE LET least == CHOOSE x \in set : \A y \in set : x <= y
         IN <<least>> \o Ascending(set \ {least})

\* Identifiers are handed out in increasing order.
IsNext(id, ids, IsUsed(_)) ==
    /\ ~IsUsed(id)
    /\ \A other \in ids : other < id => IsUsed(other)

-----------------------------------------------------------------------------
(* Script calls. Each is enabled by conditions on script objects alone, *)
(* changes script objects and sends a message for the parallel half of    *)
(* the method.                                                            *)

\* A queued task is dispatching while its native steps wait for the handler of
\* an event that was fired.
IsDispatching(env) == dispatchingTasks[env] # Idle
Send(message) == parallelQueue' = Append(parallelQueue, message)
EnvOfConnection(conn) == idbDatabases[conn].env
EnvOfTransaction(tx) == EnvOfConnection(idbTransactions[tx].connection)
TransactionState(tx) == idbTransactions[tx].state

CanUseConnection(conn) == idbDatabases[conn].delivered

\* The transaction state "active" lasts from the creation of a transaction until
\* its cleanup, and during the dispatch of an event of one of its requests.
IsActive(tx) == TransactionState(tx) = "active"

\* "If a live upgrade transaction is associated with the connection ..."
HasUpgradeTransaction(conn) ==
    \E tx \in TransactionIds :
        /\ TransactionState(tx) \notin {"none", "finished"}
        /\ idbTransactions[tx].connection = conn
        /\ idbTransactions[tx].mode = "versionchange"

\* The members of an IDBTransaction, see
\* https://w3c.github.io/IndexedDB/#transaction-construct
\*   state           transaction's state (#transaction-state): "none" before
\*                   the object exists, then "active", "inactive",
\*                   "committing" or "finished"
\*   connection      #transaction-connection
\*   mode            #transaction-mode
\*   scope           #transaction-scope, a set of object store names
\*   cleanupPending  whether the transaction has a cleanup event loop
\*                   (#transaction-cleanup-event-loop). That loop is always
\*                   the event loop of the transaction's connection
\*   schemaChanges   the schema changes run by this transaction
\*   oldVersion, oldStores, oldIndexes
\*                   the database as it was before an upgrade transaction,
\*                   which "abort an upgrade transaction" restores
\* The durability hint (#transaction-durability-hint) and the error
\* (#transaction-error) are left out. The hint matters only when changes are
\* written, and the error cannot be observed through the modelled events.
NewIdbTransaction(conn, mode, scope, version, stores, indexes, cleanup) ==
    [state |-> "active", connection |-> conn, mode |-> mode, scope |-> scope,
     cleanupPending |-> cleanup, schemaChanges |-> 0,
     oldVersion |-> version, oldStores |-> stores, oldIndexes |-> indexes]

\* https://w3c.github.io/IndexedDB/#dom-idbfactory-open and
\* https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase
\* Steps 1 to 4 run on the event loop, step 5 "Run these steps in parallel"
\* begins when the message sent here is received. The new IDBOpenDBRequest
\* is "Let request be a new open request".
NewOpenRequest(open, env, name, type, version) ==
    LET IsUsed(other) == idbOpenRequests[other].created IN
    /\ IsNext(open, OpenRequestIds, IsUsed)
    /\ idbOpenRequests' = [idbOpenRequests EXCEPT
          ![open].created = TRUE, ![open].env = env]
    /\ Send([type |-> type, id |-> open, env |-> env, name |-> name,
             version |-> version])
    /\ UNCHANGED << parallelState, idbDatabases, idbTransactions, idbRequests,
                    promises, taskQueues, dispatchingTasks,
                    transactionCount >>

\* Version 0 stands for "undefined".
IDBFactoryOpen(open, env, name, version) ==
    NewOpenRequest(open, env, name, "open", version)
IDBFactoryDeleteDatabase(open, env, name) ==
    NewOpenRequest(open, env, name, "delete", 0)

\* https://w3c.github.io/IndexedDB/#dom-idbfactory-databases
\* Step 3: "Let p be a new promise." Step 4, "Run these steps in parallel", is
\* taken in SnapshotTheSetOfDatabases once the message is received. Step 5:
\* "Return p."
IDBFactoryDatabases(promise, env) ==
    LET IsUsed(other) == promises[other].created IN
    /\ IsNext(promise, PromiseIds, IsUsed)
    /\ promises' = [promises EXCEPT ![promise] =
          [created |-> TRUE, type |-> "databases", env |-> env,
           state |-> "pending",
           result |-> [outcome |-> "none", data |-> {}]]]
    /\ Send([type |-> "databases", id |-> promise, env |-> env])
    /\ UNCHANGED << parallelState, idbOpenRequests, idbDatabases,
                    idbTransactions, idbRequests, taskQueues, dispatchingTasks,
                    transactionCount >>

\* https://w3c.github.io/IndexedDB/#dom-idbdatabase-close
\* "Run close a database connection with this connection." Step 1 of
\* https://w3c.github.io/IndexedDB/#close-a-database-connection sets the
\* close pending flag. The flag is visible on the IDBDatabase at once and
\* reaches the parallel side through the message.
IDBDatabaseClose(conn) ==
    /\ CanUseConnection(conn) /\ ~idbDatabases[conn].closePending
    /\ idbDatabases' = [idbDatabases EXCEPT ![conn].closePending = TRUE]
    /\ Send(Message("close", conn))
    /\ UNCHANGED << parallelState, idbOpenRequests, idbTransactions,
                    idbRequests, promises, taskQueues, dispatchingTasks,
                    transactionCount >>

\* https://w3c.github.io/IndexedDB/#dom-idbdatabase-transaction
IDBDatabaseTransaction(conn, mode, scope) ==
    LET tx == transactionCount + 1 IN
    /\ tx \in TransactionIds
    /\ CanUseConnection(conn)
    \* Step 1: "If a live upgrade transaction is associated with the
    \* connection, throw an InvalidStateError."
    /\ ~HasUpgradeTransaction(conn)
    \* Step 2: "If this's close pending flag is true, then throw ..."
    /\ ~idbDatabases[conn].closePending
    \* Steps 4 and 5: a scope with a name that is not an object store throws
    \* NotFoundError, and an empty scope throws InvalidAccessError.
    /\ scope # {} /\ scope \subseteq idbDatabases[conn].stores
    \* Step 7: "Let transaction be a newly created transaction ..." The state
    \* of a created transaction is active.
    /\ transactionCount' = tx
    \* Step 8: "Set transaction's cleanup event loop to the current event
    \* loop."
    /\ idbTransactions' = [idbTransactions EXCEPT
          ![tx] = NewIdbTransaction(conn, mode, scope, 0, {}, {}, TRUE)]
    /\ Send([type |-> "create_transaction", id |-> tx, connection |-> conn,
             mode |-> mode, scope |-> scope])
    /\ UNCHANGED << parallelState, idbOpenRequests, idbDatabases, idbRequests,
                    promises, taskQueues, dispatchingTasks >>

\* Script may change the schema through the upgrade transaction tx. The
\* method steps of createObjectStore, deleteObjectStore, createIndex and
\* deleteIndex start with "Let transaction be database's upgrade transaction
\* if it is not null, or throw an InvalidStateError" and "If transaction's
\* state is not active, then throw a TransactionInactiveError."
IsActiveUpgradeTransaction(tx) ==
    /\ IsActive(tx)
    /\ idbTransactions[tx].mode = "versionchange"
    /\ Len(parallelQueue) < MaxQueueLength
    /\ idbTransactions[tx].schemaChanges < MaxSchemaChanges

UpdateStoreAndIndexSets(tx, stores, indexes, message) ==
    LET conn == idbTransactions[tx].connection IN
    /\ idbDatabases' = [idbDatabases EXCEPT ![conn].stores = stores,
                                            ![conn].indexes = indexes]
    /\ idbTransactions' = [idbTransactions EXCEPT
          ![tx].scope = stores,
          ![tx].schemaChanges = @ + 1]
    /\ Send(message)
    /\ UNCHANGED << parallelState, idbOpenRequests, idbRequests,
                    promises, taskQueues, dispatchingTasks,
                    transactionCount >>

\* https://w3c.github.io/IndexedDB/#dom-idbdatabase-createobjectstore
\* A name already in use throws ConstraintError.
IDBDatabaseCreateObjectStore(tx, store) ==
    /\ IsActiveUpgradeTransaction(tx)
    /\ LET handle == idbDatabases[idbTransactions[tx].connection] IN
       /\ store \notin handle.stores
       /\ UpdateStoreAndIndexSets(tx, handle.stores \cup {store}, handle.indexes,
              [type |-> "create_object_store", id |-> tx, store |-> store])

\* https://w3c.github.io/IndexedDB/#dom-idbdatabase-deleteobjectstore
\* "Remove store from this's object store set." An unknown name throws
\* NotFoundError. The indexes of the store go with it.
IDBDatabaseDeleteObjectStore(tx, store) ==
    /\ IsActiveUpgradeTransaction(tx)
    /\ LET handle == idbDatabases[idbTransactions[tx].connection] IN
       /\ store \in handle.stores
       /\ UpdateStoreAndIndexSets(tx, handle.stores \ {store},
              { index \in handle.indexes : index[1] # store },
              [type |-> "delete_object_store", id |-> tx, store |-> store])

\* https://w3c.github.io/IndexedDB/#dom-idbobjectstore-createindex
IDBObjectStoreCreateIndex(tx, store, index) ==
    /\ IsActiveUpgradeTransaction(tx)
    /\ LET handle == idbDatabases[idbTransactions[tx].connection] IN
       /\ store \in handle.stores /\ <<store, index>> \notin handle.indexes
       /\ UpdateStoreAndIndexSets(tx, handle.stores,
              handle.indexes \cup {<<store, index>>},
              [type |-> "create_index", id |-> tx, store |-> store,
               index |-> index])

\* https://w3c.github.io/IndexedDB/#dom-idbobjectstore-deleteindex
IDBObjectStoreDeleteIndex(tx, store, index) ==
    /\ IsActiveUpgradeTransaction(tx)
    /\ LET handle == idbDatabases[idbTransactions[tx].connection] IN
       /\ <<store, index>> \in handle.indexes
       /\ UpdateStoreAndIndexSets(tx, handle.stores,
              handle.indexes \ {<<store, index>>},
              [type |-> "delete_index", id |-> tx, store |-> store,
               index |-> index])

\* https://w3c.github.io/IndexedDB/#dom-idbobjectstore-name
IDBObjectStoreRename(tx, oldName, newName) ==
    /\ IsActiveUpgradeTransaction(tx)
    /\ oldName # newName
    /\ LET handle == idbDatabases[idbTransactions[tx].connection] IN
       /\ oldName \in handle.stores /\ newName \notin handle.stores
       /\ UpdateStoreAndIndexSets(tx,
              (handle.stores \ {oldName}) \cup {newName},
              { index \in handle.indexes : index[1] # oldName }
                  \cup { <<newName, index[2]>> :
                            index \in { candidate \in handle.indexes :
                                        candidate[1] = oldName } },
              [type |-> "rename_object_store", id |-> tx,
               store |-> oldName, newStore |-> newName])

\* https://w3c.github.io/IndexedDB/#dom-idbindex-name
IDBIndexRename(tx, store, oldName, newName) ==
    /\ IsActiveUpgradeTransaction(tx)
    /\ oldName # newName
    /\ LET handle == idbDatabases[idbTransactions[tx].connection] IN
       /\ store \in handle.stores
       /\ <<store, oldName>> \in handle.indexes
       /\ <<store, newName>> \notin handle.indexes
       /\ UpdateStoreAndIndexSets(tx, handle.stores,
              (handle.indexes \ {<<store, oldName>>})
                  \cup {<<store, newName>>},
              [type |-> "rename_index", id |-> tx, store |-> store,
               index |-> oldName, newIndex |-> newName])

\* https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request
\* The steps on the event loop.
\* Step 3: "If request was not given, let request be a new request ..."
\* Step 4: "Add request to the end of transaction's request list."
\* Step 5, "Run these steps in parallel", begins when the message is received.
AddToRequestList(req, tx) ==
    /\ idbRequests' = [idbRequests EXCEPT ![req] = Pending(tx)]
    /\ Send([type |-> "execute_request", id |-> req, transaction |-> tx])
    /\ UNCHANGED << parallelState, idbOpenRequests, idbDatabases,
                    idbTransactions, promises, taskQueues, dispatchingTasks,
                    transactionCount >>

\* Step 2: "Assert: transaction's state is active." The guard IsActive(tx)
\* requires it.
AsynchronouslyExecuteRequest(req, tx) ==
    LET IsUsed(other) == idbRequests[other].transaction # 0 IN
    /\ IsActive(tx)
    /\ IsNext(req, RequestIds, IsUsed)
    /\ AddToRequestList(req, tx)

\* The same steps given an existing request, as when a cursor iterates: "If
\* request was not given ..." skips step 3.
AsynchronouslyExecuteRequestAgain(req) ==
    LET tx == idbRequests[req].transaction IN
    /\ tx # 0
    /\ idbRequests[req] = Succeeded(tx)
    /\ IsActive(tx)
    /\ AddToRequestList(req, tx)

-----------------------------------------------------------------------------
(* Event loop steps shared by several actions. They transform a record of  *)
(* script objects and queues, so that one action can apply several.        *)

EventLoopState ==
    [idbTransactions |-> idbTransactions, idbDatabases |-> idbDatabases,
     taskQueues |-> taskQueues, parallelQueue |-> parallelQueue]

BecomeEventLoopState(state) ==
    /\ idbTransactions' = state.idbTransactions
    /\ idbDatabases' = state.idbDatabases
    /\ taskQueues' = state.taskQueues
    /\ parallelQueue' = state.parallelQueue

\* https://w3c.github.io/IndexedDB/#commit-a-transaction
\* Step 1: "Set transaction's state to committing." Step 2, "Run the following
\* steps in parallel", starts with the message. The steps in parallel are
\* BeginCommitATransaction, ExecuteRequest and WriteOutstandingChanges.
CommitATransaction(state, tx) ==
    [state EXCEPT
        !.idbTransactions[tx].state = "committing",
        !.parallelQueue = Append(@, Message("commit", tx))]

\* https://w3c.github.io/IndexedDB/#abort-a-transaction
\* The part that runs on the event loop.
\* Step 4: "Set transaction's state to finished."
\* Step 6: for each request of the request list, "abort the steps to
\* asynchronously execute a request" and queue a task that fires an error
\* event with an AbortError. Success tasks already queued for these requests
\* are dropped with them, so that script receives the error event.
\* Step 7: queue a task that fires the abort event.
\* The request list is emptied at step 6, and each AbortError is delivered from
\* the queued tasks.
AbortIdbTransaction(state, tx) ==
    IF state.idbTransactions[tx].state \in {"none", "finished"} THEN state
    ELSE
    LET aborted == state.idbTransactions[tx]
        conn == aborted.connection
        env == state.idbDatabases[conn].env
        keptTasks == SelectSeq(state.taskQueues[env],
            LAMBDA task : ~(task.type = "request"
                            /\ idbRequests[task.id].transaction = tx))
    IN [state EXCEPT
        !.idbTransactions[tx].state = "finished",
        !.taskQueues[env] = keptTasks,
        \* Step 3, https://w3c.github.io/IndexedDB/#abort-an-upgrade-transaction
        \* restores the connection's version and object store set.
        !.idbDatabases[conn] =
            IF aborted.mode = "versionchange"
            THEN [@ EXCEPT !.version = aborted.oldVersion,
                           !.stores = aborted.oldStores,
                           !.indexes = aborted.oldIndexes]
            ELSE @]

\* An abort that starts on the event loop is also reported to the parallel side.
AbortIdbTransactionAndSend(state, tx) ==
    IF state.idbTransactions[tx].state \in {"none", "finished"} THEN state
    ELSE [AbortIdbTransaction(state, tx) EXCEPT
            !.parallelQueue = Append(@, Message("abort", tx))]

HasPendingCleanup(env) ==
    \E tx \in TransactionIds :
        /\ idbTransactions[tx].cleanupPending
        /\ EnvOfTransaction(tx) = env

\* https://w3c.github.io/IndexedDB/#cleanup-indexed-database-transactions
\* "For each transaction with cleanup event loop matching the current event
\* loop: Set transaction's state to inactive. Clear transaction's cleanup
\* event loop." HTML runs these steps after the microtask checkpoint that
\* follows script: at the end of a task that called IDBDatabase.transaction(),
\* or when a callback returns. The action is enabled as soon as the transaction
\* has a cleanup event loop. A queued task starts, and a dispatch returns,
\* only once no transaction of the environment has a cleanup pending. Only an
\* active transaction is deactivated, because the literal step would also turn
\* a committing or finished transaction into an inactive one.
CleanupATransaction(tx) ==
    LET was_active == TransactionState(tx) = "active" IN
    /\ idbTransactions[tx].cleanupPending
    /\ idbTransactions' = [idbTransactions EXCEPT
          ![tx].cleanupPending = FALSE,
          ![tx].state = IF @ = "active" THEN "inactive" ELSE @]
    /\ IF was_active
       THEN parallelQueue' = Append(parallelQueue,
                                    Message("transaction_inactive", tx))
       ELSE UNCHANGED parallelQueue
    /\ UNCHANGED << parallelState, idbOpenRequests, idbDatabases, idbRequests,
                    promises, taskQueues, dispatchingTasks, transactionCount >>

\* https://w3c.github.io/IndexedDB/#dom-idbtransaction-commit
\* Step 1: "If this's state is not active, then throw an InvalidStateError."
\* Step 2: "Run commit a transaction with this."
\* The call is enabled whenever the transaction is active: right after the
\* transaction() call that created it, and in the handler of an upgradeneeded,
\* success or error event of its requests. Once the state is inactive the call
\* throws.
IDBTransactionCommit(tx) ==
    /\ IsActive(tx)
    /\ BecomeEventLoopState(CommitATransaction(EventLoopState, tx))
    /\ UNCHANGED << parallelState, idbOpenRequests, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

\* https://w3c.github.io/IndexedDB/#dom-idbtransaction-abort
\* Step 1: "If this's state is committing or finished, then throw an
\* InvalidStateError."
\* Step 2: "Run abort a transaction with this and null."
IDBTransactionAbort(tx) ==
    /\ TransactionState(tx) \in {"active", "inactive"}
    /\ ~transactions[tx].commitRequested
    /\ BecomeEventLoopState(AbortIdbTransactionAndSend(EventLoopState, tx))
    /\ UNCHANGED << parallelState, idbOpenRequests, idbRequests,
                    promises, dispatchingTasks, transactionCount >>

ScriptStep ==
    \/ \E promise \in PromiseIds, env \in Environments :
          IDBFactoryDatabases(promise, env)
    \/ \E open \in OpenRequestIds, env \in Environments,
          name \in DatabaseNames :
          \/ \E version \in Versions :
                IDBFactoryOpen(open, env, name, version)
          \/ IDBFactoryDeleteDatabase(open, env, name)
    \/ \E conn \in ConnectionIds :
          \/ IDBDatabaseClose(conn)
          \/ \E mode \in {"readonly", "readwrite"},
                scope \in SUBSET StoreNames :
                IDBDatabaseTransaction(conn, mode, scope)
    \/ \E tx \in TransactionIds :
          \/ IDBTransactionCommit(tx) \/ IDBTransactionAbort(tx)
          \/ \E store \in StoreNames :
                \/ IDBDatabaseCreateObjectStore(tx, store)
                \/ IDBDatabaseDeleteObjectStore(tx, store)
                \/ \E index \in IndexNames :
                      \/ IDBObjectStoreCreateIndex(tx, store, index)
                      \/ IDBObjectStoreDeleteIndex(tx, store, index)
                \/ \E newStore \in StoreNames :
                      IDBObjectStoreRename(tx, store, newStore)
                \/ \E index \in IndexNames, newIndex \in IndexNames :
                      IDBIndexRename(tx, store, index, newIndex)
    \/ \E req \in RequestIds, tx \in TransactionIds :
          AsynchronouslyExecuteRequest(req, tx)

-----------------------------------------------------------------------------
(* The parallel side of a transaction. A transaction is finished once it    *)
(* has committed or aborted: "Once a transaction has committed or aborted,  *)
(* it enters this state." is a step of the transaction lifecycle.           *)

\* The members of a transaction as the parallel steps see it, see
\* https://w3c.github.io/IndexedDB/#transaction-construct
\*   used             the slot holds a created transaction
\*   connection, mode, scope   as in the IDBTransaction
\*   pendingRequests  the items of the request list that are not yet
\*                    processed, in order (#transaction-request-list). The
\*                    value 0 stands for the build of a new index
\*   requestList      the requests whose event has not finished (#transaction-request-list)
\*   inactive         script reported the transaction inactive
\*   started          the transaction was started (#transaction-start)
\*   jobInFlight      a request or commit database worker job is in flight
\*   commitRequested  the state is committing, which step 2.2 of "commit a
\*                    transaction" tests
\*   changesWritten   step 2.3 wrote the changes
\*   committed        the queued task of step 2.5 has run, so the state is
\*                    finished because the transaction committed
\*   aborted          "abort a transaction" ran, so the state is finished
\*                    because the transaction aborted
\*   oldVersion, oldStores, oldIndexes   what an abort restores
NewTransaction(conn, mode, scope) ==
    [used |-> TRUE, connection |-> conn, mode |-> mode, scope |-> scope,
     pendingRequests |-> <<>>, requestList |-> <<>>, inactive |-> FALSE,
     started |-> FALSE, jobInFlight |-> FALSE,
     commitRequested |-> FALSE, changesWritten |-> FALSE,
     committed |-> FALSE, aborted |-> FALSE,
     oldVersion |-> 0, oldStores |-> {}, oldIndexes |-> {}]

\* https://w3c.github.io/IndexedDB/#transaction-finished
IsFinishedRecord(t) == t.committed \/ t.aborted
IsFinished(tx) == IsFinishedRecord(transactions[tx])

-----------------------------------------------------------------------------
Init ==
    /\ storageKeyOf \in [Environments -> StorageKeys]

    \* An open request, https://w3c.github.io/IndexedDB/#request-open-request
    \* and the steps of "open a database connection" or "delete a database"
    \* that run for it.
    \*   used          the request reached the connection queue
    \*   type          "open" for IDBFactory.open(), "delete" for
    \*                 IDBFactory.deleteDatabase()
    \*   env           the event loop of the request, whose storage key is
    \*                 the storageKey argument of the algorithms
    \*   name, version the name and version arguments, version 0 for
    \*                 "undefined"
    \*   step          where the steps have reached: "queued" is before the
    \*                 describe job is dispatched, "describing" is while that
    \*                 job runs, "described" is when its result has been
    \*                 applied (step 4, and step 6 for an open request),
    \*                 "awaitingEvents" is "Wait for all of the events
    \*                 to be fired", "awaitingClose" is "Wait until all
    \*                 connections in openConnections are closed",
    \*                 "upgrading" is "Wait for transaction to finish" in
    \*                 "upgrade a database", and "done" follows the open
    \*                 request's processed flag
    \*   awaitingEventsFrom  the connections whose versionchange task has not
    \*                 yet been dispatched
    \*   upgradeTransaction  the transaction that "upgrade a database" made
    \*   databaseWasNull  step 4 found no database, so step 5 treats db as null
    \*   processed     the open request's processed flag
    \*                 (#request-processed-flag)
    /\ openRequests = [open \in OpenRequestIds |->
          [used |-> FALSE, type |-> "open", env |-> AnyEnvironment,
           name |-> AnyName, version |-> 0, step |-> "done",
           awaitingEventsFrom |-> {}, upgradeTransaction |-> 0,
           databaseWasNull |-> FALSE, processed |-> FALSE]]

    \* A connection queue, https://w3c.github.io/IndexedDB/#connection-queues
    \* holds the open requests for one storage key and name.
    /\ connectionQueues = [dbId \in DatabaseIds |-> <<>>]

    \* A database, https://w3c.github.io/IndexedDB/#database-construct
    \*   exists        the database is not null in "Let db be the database
    \*                 named name in storageKey, or null otherwise."
    \*   version       #database-version
    \*   stores        the names of the database's object stores
    \*   indexes       pairs <<store, index>> of the indexes of those stores
    \*   upgradeTransaction  #database-upgrade-transaction, 0 for null
    \* The name is the key of the function and the storage key is the other
    \* half of that key.
    /\ databases = [dbId \in DatabaseIds |-> AbsentDatabase]

    \* A connection, https://w3c.github.io/IndexedDB/#database-connection
    \* Connection n belongs to open request n.
    \*   used          the connection was created
    \*   env           the event loop of the request that created it, which
    \*                 also gives the storage key
    \*   name          the database name; with the storage key of env it
    \*                 identifies the database
    \*   version       #connection-version
    \*   stores        #connection-object-store-set
    \*   closePending  #connection-close-pending-flag
    \*   closed        the connection is closed (#connection-closed)
    \*   forced        the forced flag of "close a database connection"
    /\ connections = [conn \in ConnectionIds |->
          [used |-> FALSE, env |-> AnyEnvironment, name |-> AnyName,
           version |-> 0, stores |-> {}, closePending |-> FALSE,
           closed |-> FALSE, forced |-> FALSE]]

    /\ transactions = [tx \in TransactionIds |->
          [NewTransaction(1, "readonly", {}) EXCEPT !.used = FALSE]]

    \* A request in parallel,
    \* https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request
    \*   used          the request was added to a request list
    \*   transaction   #request-transaction
    \*   processed     #request-processed-flag
    \*   result        the |result| of step 5.2: "success", "error" or
    \*                 "aborted" for step 5 of "abort a transaction"
    /\ requests = [req \in RequestIds |->
          [used |-> FALSE, transaction |-> 1, processed |-> FALSE,
           result |-> "none"]]

    \* An IDBOpenDBRequest, https://w3c.github.io/IndexedDB/#request-open-request
    \* and https://w3c.github.io/IndexedDB/#idbrequest
    \*   created       the request exists
    \*   env           the event loop that the request was made on
    \*   done          the done flag (#request-done-flag); the readyState
    \*                 getter returns "pending" while it is false
    \*   result        the request's result (#request-result): "none",
    \*                 "connection", or "undefined"
    \*   error         the request's error (#request-error): "none",
    \*                 "VersionError" or "AbortError"
    \*   transaction   the request's transaction (#request-transaction),
    \*                 which is null unless an upgradeneeded event has been
    \*                 fired
    \* The source of an open request is always null (#request-source).
    /\ idbOpenRequests = [open \in OpenRequestIds |->
          [created |-> FALSE, env |-> AnyEnvironment, done |-> FALSE,
           result |-> "none", error |-> "none", transaction |-> 0]]

    \* An IDBDatabase, https://w3c.github.io/IndexedDB/#idbdatabase
    \*   delivered     script holds the object
    \*   env           the event loop that holds it
    \*   version       the version getter, which "abort an upgrade
    \*                 transaction" reverts
    \*   stores        the objectStoreNames getter
    \*   indexes       the union of the index sets of the object store
    \*                 handles (#object-store-handle-index-set)
    \*   closePending  the close pending flag as the object shows it
    \* The name getter is constant and equals the name of the connection.
    /\ idbDatabases = [conn \in ConnectionIds |->
          [delivered |-> FALSE, env |-> AnyEnvironment, version |-> 0,
           stores |-> {}, indexes |-> {}, closePending |-> FALSE]]

    /\ idbTransactions = [tx \in TransactionIds |->
          [NewIdbTransaction(1, "readonly", {}, 0, {}, {}, FALSE)
              EXCEPT !.state = "none"]]
    /\ idbRequests = [req \in RequestIds |-> Pending(0)]

    \* A promise returned by a method, https://webidl.spec.whatwg.org/#a-new-promise
    \*   created   the promise exists
    \*   type      the algorithm that returned it. "databases" is the promise
    \*             of IDBFactory.databases(), the only method of the standard
    \*             that returns a promise; a method added later gets its own
    \*             type and its own steps for the parallel side
    \*   env       the event loop that the promise belongs to
    \*   state     "pending" until a task resolves or rejects it, then
    \*             "fulfilled" or "rejected"
    \*   result    the value of a fulfilled promise, a set of <<name, version>>
    \*             pairs for "databases", or the reason of a rejected one
    /\ promises = [p \in PromiseIds |->
          [created |-> FALSE, type |-> "databases", env |-> AnyEnvironment,
           state |-> "none", result |-> [outcome |-> "none", data |-> {}]]]

    \* The values that the parallel steps need are stored in the message:
    \* type is the action name, id the open request, connection, transaction
    \* or request, and the other fields are the arguments of the method.
    /\ parallelQueue = <<>>
    /\ taskQueues = [env \in Environments |-> <<>>]
    \* No task waits for a handler at the start.
    /\ dispatchingTasks = [env \in Environments |-> Idle]
    /\ transactionCount = 0

-----------------------------------------------------------------------------
(* Parallel steps. They read and change parallel state only.               *)

DatabaseOf(conn) ==
    << storageKeyOf[connections[conn].env], connections[conn].name >>
RequestedDatabase(open) ==
    << storageKeyOf[openRequests[open].env], openRequests[open].name >>
IsOpen(conn) == connections[conn].used /\ ~connections[conn].closed
OpenConnectionsTo(dbId) ==
    { conn \in ConnectionIds : IsOpen(conn) /\ DatabaseOf(conn) = dbId }
OtherConnections(open) ==
    OpenConnectionsTo(RequestedDatabase(open)) \ {open}
\* https://w3c.github.io/IndexedDB/#transaction-live
IsLive(tx) == transactions[tx].used /\ ~IsFinished(tx)
EnvironmentOf(tx) == connections[transactions[tx].connection].env

QueueTask(env, task) ==
    taskQueues' = [taskQueues EXCEPT ![env] = Append(@, task)]

\* The fields used to create or fill in an IDBDatabase.
Description(version, database) ==
    [version |-> version, stores |-> database.stores,
     indexes |-> database.indexes]

ParallelChanges ==
    [transactions |-> transactions, requests |-> requests,
     databases |-> databases, connections |-> connections]

BecomeParallelState(state) ==
    /\ transactions' = state.transactions
    /\ requests' = state.requests
    /\ databases' = state.databases
    /\ connections' = state.connections

\* https://w3c.github.io/IndexedDB/#abort-a-transaction
\* The part that runs in parallel.
\* Step 1: "If transaction's state is finished, abort these steps." A
\* transaction whose changes are already written stays committed.
\* Step 2: "All the changes made to the database by the transaction are
\* reverted." For an upgrade transaction that includes the version, the
\* object stores and the indexes.
\* Step 7.1: "If transaction is an upgrade transaction, then set transaction's
\* connection's associated database's upgrade transaction to null."
AbortParallelTransaction(state, tx) ==
    IF \/ ~state.transactions[tx].used
       \/ IsFinishedRecord(state.transactions[tx])
       \/ state.transactions[tx].changesWritten
    THEN state
    ELSE
    LET aborted == state.transactions[tx]
        conn == aborted.connection
        dbId == << storageKeyOf[state.connections[conn].env],
                   state.connections[conn].name >>
        pending == Range(aborted.pendingRequests)
        upgrade == aborted.mode = "versionchange"
    IN [state EXCEPT
        !.transactions[tx].aborted = TRUE,
        !.transactions[tx].jobInFlight = FALSE,
        !.transactions[tx].pendingRequests = <<>>,
        !.requests = [req \in RequestIds |->
            IF req \in pending
            THEN [state.requests[req] EXCEPT !.processed = TRUE,
                                             !.result = "aborted"]
            ELSE state.requests[req]],
        !.databases[dbId] =
            IF upgrade
            THEN [@ EXCEPT !.version = aborted.oldVersion,
                           !.stores = aborted.oldStores,
                           !.indexes = aborted.oldIndexes,
                           !.upgradeTransaction = 0]
            ELSE @,
        !.connections[conn] =
            IF upgrade
            THEN [@ EXCEPT !.version = aborted.oldVersion,
                           !.stores = aborted.oldStores]
            ELSE @]

RECURSIVE AbortParallelTransactions(_, _)
AbortParallelTransactions(state, txs) ==
    IF txs = {} THEN state
    ELSE LET first == CHOOSE x \in txs : \A y \in txs : x <= y
         IN AbortParallelTransactions(AbortParallelTransaction(state, first),
                                      txs \ {first})

\* The handlers of messages from the parallel queue.

\* https://w3c.github.io/IndexedDB/#open-a-database-connection steps 1 and 2
\* and https://w3c.github.io/IndexedDB/#delete-a-database steps 1 and 2:
\* "Let queue be the connection queue for storageKey and name." "Add request
\* to queue." Step 3, "Wait until all previous requests in queue have been
\* processed", is the guard IsAtHeadOfQueue of the actions that follow.
AddToConnectionQueue(message) ==
    LET open == message.id IN
    /\ openRequests' = [openRequests EXCEPT ![open] =
          [used |-> TRUE, type |-> message.type, env |-> message.env,
           name |-> message.name, version |-> message.version,
           step |-> "queued", awaitingEventsFrom |-> {},
           upgradeTransaction |-> 0, databaseWasNull |-> FALSE,
           processed |-> FALSE]]
    /\ connectionQueues' = [connectionQueues EXCEPT
          ![<<storageKeyOf[message.env], message.name>>] = Append(@, open)]
    /\ UNCHANGED << databases, connections, transactions, requests,
                    taskQueues >>

\* Creating a transaction, https://w3c.github.io/IndexedDB/#transaction-created
\* A connection closed by the user agent gets an aborted transaction, which
\* "close a database connection" step 2 would have aborted.
CreateTransaction(message) ==
    LET tx == message.id
        conn == message.connection
        created == NewTransaction(conn, message.mode, message.scope)
        refused == connections[conn].forced
    IN
    /\ transactions' = [transactions EXCEPT ![tx] =
          IF refused THEN [created EXCEPT !.aborted = TRUE] ELSE created]
    /\ IF refused
       THEN QueueTask(connections[conn].env,
                      Task("transaction_aborted", tx, FALSE))
       ELSE UNCHANGED taskQueues
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    requests >>

\* Apply a schema change made by a live upgrade transaction. Building a new
\* index runs through the request list.
UpdateParallelStoreAndIndexSets(message) ==
    LET tx == message.id
        conn == transactions[tx].connection
        dbId == DatabaseOf(conn)
        database == databases[dbId]
        stores ==
            CASE message.type = "create_object_store" ->
                    database.stores \cup {message.store}
              [] message.type = "delete_object_store" ->
                    database.stores \ {message.store}
              [] message.type = "rename_object_store" ->
                    (database.stores \ {message.store}) \cup {message.newStore}
              [] OTHER -> database.stores
        indexes ==
            CASE message.type = "create_index" ->
                    database.indexes \cup {<<message.store, message.index>>}
              [] message.type = "delete_index" ->
                    database.indexes \ {<<message.store, message.index>>}
              [] message.type = "rename_object_store" ->
                    { index \in database.indexes : index[1] # message.store }
                        \cup { <<message.newStore, index[2]>> :
                               index \in { candidate \in database.indexes :
                                           candidate[1] = message.store } }
              [] message.type = "rename_index" ->
                    (database.indexes \ {<<message.store, message.index>>})
                        \cup {<<message.store, message.newIndex>>}
              [] OTHER -> { index \in database.indexes : index[1] \in stores }
        \* 0 marks the build, and one pending 0 stands for every index still
        \* being built, which keeps the request list bounded.
        build ==
            IF /\ message.type = "create_index"
               /\ 0 \notin Range(transactions[tx].pendingRequests)
            THEN <<0>> ELSE <<>>
    IN
    /\ IF IsLive(tx)
       THEN /\ databases' = [databases EXCEPT ![dbId].stores = stores,
                                              ![dbId].indexes = indexes]
            /\ connections' = [connections EXCEPT ![conn].stores = stores]
            /\ transactions' = [transactions EXCEPT
                  ![tx].scope = stores,
                  ![tx].pendingRequests = @ \o build]
       ELSE UNCHANGED << databases, connections, transactions >>
    /\ UNCHANGED << openRequests, connectionQueues, requests, taskQueues >>

\* https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request step 5,
\* "Run these steps in parallel": the request joins the list that step 5.1
\* waits on.
AddToParallelRequestList(message) ==
    LET req == message.id
        tx == message.transaction
    IN
    /\ IF IsLive(tx)
       THEN /\ requests' = [requests EXCEPT ![req] =
                  [used |-> TRUE, transaction |-> tx, processed |-> FALSE,
                   result |-> "none"]]
            /\ transactions' = [transactions EXCEPT
                  ![tx].pendingRequests = Append(Without(@, req), req),
                  ![tx].requestList = Append(@, req)]
       ELSE UNCHANGED << requests, transactions >>
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    taskQueues >>

RequestEventFinished(message) ==
    LET tx == message.transaction
        req == message.id
        updated == [transactions[tx] EXCEPT
                       !.requestList = RemoveFirst(@, req), !.inactive = TRUE]
    IN
    /\ transactions' = [transactions EXCEPT ![tx] = updated]
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    requests, taskQueues >>

TransactionInactive(message) ==
    LET tx == message.id
        updated == [transactions[tx] EXCEPT !.inactive = TRUE]
    IN
    /\ transactions' = [transactions EXCEPT ![tx] = updated]
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    requests, taskQueues >>

\* https://w3c.github.io/IndexedDB/#commit-a-transaction
\* Step 1 ran on the event loop. The state committing is recorded on the
\* parallel side, where step 2.2 tests it: "If transaction's state is no longer
\* committing, then terminate these steps."
BeginCommitATransaction(message) ==
    /\ transactions' = [transactions EXCEPT
          ![message.id].commitRequested = TRUE]
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    requests, taskQueues >>

\* https://w3c.github.io/IndexedDB/#abort-a-transaction
AbortATransaction(message) ==
    LET tx == message.id
        env == EnvironmentOf(tx)
        abortRequests == Unique(transactions[tx].requestList)
        tasks == [i \in 1..Len(abortRequests) |->
                     Task("abort_request", abortRequests[i], FALSE)]
                    \o << Task("abort_event", tx, FALSE) >>
    IN /\ BecomeParallelState(AbortParallelTransaction(ParallelChanges, tx))
       /\ IF IsLive(tx)
          THEN taskQueues' = [taskQueues EXCEPT ![env] = @ \o tasks]
          ELSE UNCHANGED taskQueues
       /\ UNCHANGED << openRequests, connectionQueues >>

\* https://w3c.github.io/IndexedDB/#commit-a-transaction step 2.5, the
\* queued task, has set the state to finished and fired complete. The
\* transaction has committed, so it is finished for the parallel steps.
\* Step 2.5.1: "If transaction is an upgrade transaction, then set
\* transaction's connection's associated database's upgrade transaction to
\* null."
RecordTransactionCommitted(message) ==
    /\ transactions' = [transactions EXCEPT ![message.id].committed = TRUE]
    /\ databases' = [dbId \in DatabaseIds |->
          IF databases[dbId].upgradeTransaction = message.id
          THEN [databases[dbId] EXCEPT !.upgradeTransaction = 0]
          ELSE databases[dbId]]
    /\ UNCHANGED << openRequests, connectionQueues, connections, requests,
                    taskQueues >>

\* https://w3c.github.io/IndexedDB/#close-a-database-connection step 1.
SetClosePendingFlag(message) ==
    /\ connections' =
          [connections EXCEPT ![message.id].closePending = TRUE]
    /\ UNCHANGED << openRequests, connectionQueues, databases, transactions,
                    requests, taskQueues >>

\* The versionchange event of a connection was dispatched and its handler
\* returned, or the task was skipped. The wait of "Wait for all of the events
\* to be fired", step 10.3 of "open a database connection" and step 7 of
\* "delete a database", is over once this message has been received for every
\* connection.
RecordDispatchedVersionChangeEvent(message) ==
    /\ openRequests' = [open \in OpenRequestIds |->
          [openRequests[open] EXCEPT
              !.awaitingEventsFrom = @ \ {message.id}]]
    /\ UNCHANGED << connectionQueues, databases, connections, transactions,
                    requests, taskQueues >>

\* https://w3c.github.io/IndexedDB/#dom-idbfactory-databases step 4:
\* "Let databases be the set of databases in storageKey. If this cannot be
\* determined for any reason, then queue a database task to reject p with an
\* appropriate error ... and terminate these steps." "Let result be a new
\* list." "If db's version is 0, then continue." "Queue a database task to
\* resolve p with result." The task is queued on the event loop of the
\* promise.
SnapshotTheSetOfDatabases(message) ==
    LET key == storageKeyOf[message.env]
        present == { name \in DatabaseNames :
                        databases[<<key, name>>].version > 0 }
        listed == { << name, databases[<<key, name>>].version >> :
                        name \in present }
    IN
    /\ \/ QueueTask(message.env,
              [type |-> "settle_promise", id |-> message.id,
               succeeded |-> TRUE,
               result |-> [outcome |-> "databases", data |-> listed]])
       \/ QueueTask(message.env,
              [type |-> "settle_promise", id |-> message.id,
               succeeded |-> FALSE,
               result |-> [outcome |-> "error",
                           data |-> {}]])
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    transactions, requests >>

ProcessParallelQueue ==
    /\ parallelQueue # <<>>
    /\ parallelQueue' = Tail(parallelQueue)
    /\ LET message == Head(parallelQueue) IN
       CASE message.type \in {"open", "delete"} ->
                AddToConnectionQueue(message)
         [] message.type = "create_transaction" -> CreateTransaction(message)
         [] message.type \in {"create_object_store", "delete_object_store",
                              "create_index", "delete_index",
                              "rename_object_store", "rename_index"} ->
                UpdateParallelStoreAndIndexSets(message)
         [] message.type = "execute_request" -> AddToParallelRequestList(message)
         [] message.type = "commit" -> BeginCommitATransaction(message)
         [] message.type = "abort" -> AbortATransaction(message)
         [] message.type = "request_event_finished" -> RequestEventFinished(message)
         [] message.type = "transaction_inactive" -> TransactionInactive(message)
         [] message.type = "transaction_committed" ->
                RecordTransactionCommitted(message)
         [] message.type = "close" -> SetClosePendingFlag(message)
         [] message.type = "versionchange_dispatched" ->
                RecordDispatchedVersionChangeEvent(message)
         [] message.type = "databases" -> SnapshotTheSetOfDatabases(message)

IsAtHeadOfQueue(open) ==
    LET queue == connectionQueues[RequestedDatabase(open)] IN
    openRequests[open].used /\ queue # <<>> /\ Head(queue) = open

IsAtStep(open, type, step) ==
    openRequests[open].type = type /\ openRequests[open].step = step

\* The steps of the algorithm have returned, which is the end of "Run these
\* steps in parallel" in IDBFactory.open() or IDBFactory.deleteDatabase():
\* "Set request's processed flag to true." "Queue a database task to run
\* these steps". The request is removed from the connection queue.
\* https://w3c.github.io/IndexedDB/#dom-idbfactory-open steps 5.2 and 5.3
\* https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase steps 4.2
\* and 4.3
SetProcessedFlagAndQueueTask(open, task) ==
    /\ openRequests' = [openRequests EXCEPT ![open].step = "done",
                                            ![open].processed = TRUE]
    /\ connectionQueues' =
          [connectionQueues EXCEPT ![RequestedDatabase(open)] = Tail(@)]
    /\ QueueTask(openRequests[open].env, task)

SuccessTask(open, description) ==
    [type |-> "open_success", id |-> open, succeeded |-> TRUE,
     connection |-> description]

\* Step 10.2 of "open a database connection" and step 6 of "delete a
\* database": "For each entry of openConnections that does not have its close
\* pending flag set to true, queue a database task to fire a version change
\* event named versionchange at entry". The tasks are queued on the event
\* loop of each connection by the same action that handles the rest of the
\* synchronous continuation.
VersionChangeTaskQueues(targets) ==
    LET TargetsIn(env) ==
            Ascending({ conn \in targets : connections[conn].env = env })
    IN [env \in Environments |->
          taskQueues[env] \o
              [i \in 1..Len(TargetsIn(env)) |->
                  Task("versionchange", TargetsIn(env)[i], TRUE)]]

\* https://w3c.github.io/IndexedDB/#open-a-database-connection step 3 and
\* https://w3c.github.io/IndexedDB/#delete-a-database step 3.
\* "Wait until all previous requests in queue have been processed." The
\* standard then runs step 4, "Let db be the database named name in
\* storageKey, or null otherwise." (delete step 4: "Let db be the database
\* named name in storageKey, if one exists. Otherwise, return 0 (zero)."),
\* and for open step 6, "If db is null, let db be a new database with name
\* name, version 0 (zero), and with no object stores." synchronously. This
\* implementation runs that read, and the creation of a new database file,
\* in an asynchronous describe job: DescribeDatabase dispatches the job and
\* enters "describing" at the head of the queue, CompleteDescribeDatabase
\* applies its result and enters "described", and OpenADatabaseConnection or
\* DeleteADatabase starts only after that. Step 3 therefore lasts through
\* both describe steps: while the head is "describing" or "described", no
\* other request in the queue can be processed.
DescribeDatabase(open) ==
    /\ IsAtHeadOfQueue(open) /\ openRequests[open].step = "queued"
    /\ openRequests' = [openRequests EXCEPT ![open].step = "describing"]
    /\ UNCHANGED << connectionQueues, databases, connections, transactions,
                    requests, taskQueues, parallelQueue, transactionCount >>

CompleteDescribeDatabase(open) ==
    LET dbId == RequestedDatabase(open)
        isOpen == openRequests[open].type = "open"
        absent == ~databases[dbId].exists
    IN
    /\ IsAtHeadOfQueue(open) /\ openRequests[open].step = "describing"
    /\ openRequests' = [openRequests EXCEPT
          ![open].step = "described",
          ![open].databaseWasNull = isOpen /\ absent]
    /\ IF isOpen /\ absent
       THEN databases' = [databases EXCEPT
                  ![dbId] = [AbsentDatabase EXCEPT !.exists = TRUE]]
       ELSE UNCHANGED databases
    /\ UNCHANGED << connectionQueues, connections, transactions, requests,
                    taskQueues, parallelQueue, transactionCount >>

\* https://w3c.github.io/IndexedDB/#open-a-database-connection
\* The steps after the describe job for steps 4 and 6, from step 5 up to the
\* wait of step 10.3. The steps that follow are WaitForAllEventsToBeFired,
\* UpgradeADatabase and WaitForUpgradeTransactionToFinish.
OpenADatabaseConnection(open) ==
    LET dbId == RequestedDatabase(open)
        env == openRequests[open].env
        database == databases[dbId]
        \* Step 5: "If version is undefined, let version be 1 if db is null,
        \* or db's version otherwise."
        version ==
            IF openRequests[open].version # 0 THEN openRequests[open].version
            ELSE IF openRequests[open].databaseWasNull THEN 1
            ELSE database.version
        others == OpenConnectionsTo(dbId) \ {open}
        targets == { conn \in others : ~connections[conn].closePending }
    IN
    /\ IsAtHeadOfQueue(open) /\ IsAtStep(open, "open", "described")
    \* Step 7: "If db's version is greater than version, return a newly
    \* created VersionError DOMException and abort these steps." The result
    \* is delivered by the task that IDBFactory.open() queues.
    /\ IF database.version > version
       THEN /\ SetProcessedFlagAndQueueTask(open,
                   OpenErrorTask(open, "VersionError"))
            /\ UNCHANGED connections
       \* Steps 8 and 9: "Let connection be a new connection to db." "Set
       \* connection's version to version."
       ELSE /\ connections' = [connections EXCEPT ![open] =
                  [used |-> TRUE, env |-> env,
                   name |-> openRequests[open].name, version |-> version,
                   stores |-> database.stores, closePending |-> FALSE,
                   closed |-> FALSE, forced |-> FALSE]]
            \* Step 10: "If db's version is less than version, then:" the
            \* versionchange events are queued (10.1 and 10.2), then the wait begins.
            /\ IF database.version < version
               THEN /\ openRequests' = [openRequests EXCEPT
                          ![open].step = "awaitingEvents",
                          ![open].awaitingEventsFrom = targets]
                    /\ taskQueues' = VersionChangeTaskQueues(targets)
                    /\ UNCHANGED connectionQueues
               \* Step 11: "Return connection."
               ELSE SetProcessedFlagAndQueueTask(open,
                        SuccessTask(open, Description(version, database)))
    /\ UNCHANGED << databases, transactions, requests, parallelQueue >>

\* https://w3c.github.io/IndexedDB/#delete-a-database
\* Steps 4 to 6 and the wait of step 7.
DeleteADatabase(open) ==
    LET dbId == RequestedDatabase(open)
        others == OpenConnectionsTo(dbId) \ {open}
        targets == { conn \in others : ~connections[conn].closePending }
    IN
    /\ IsAtHeadOfQueue(open) /\ IsAtStep(open, "delete", "described")
    \* Step 4: "Let db be the database named name in storageKey, if one
    \* exists. Otherwise, return 0 (zero)."
    /\ IF databases[dbId].exists
       THEN /\ openRequests' = [openRequests EXCEPT
                  ![open].step = "awaitingEvents",
                  ![open].awaitingEventsFrom = targets]
            /\ taskQueues' = VersionChangeTaskQueues(targets)
            /\ UNCHANGED connectionQueues
       ELSE SetProcessedFlagAndQueueTask(open, Task("delete_success", open, TRUE))
    /\ UNCHANGED << databases, connections, transactions, requests,
                    parallelQueue >>

\* Step 10.3 of "open a database connection": "Wait for all of the events to
\* be fired." Step 7 of "delete a database" is the same wait. The wait is over when a
\* "versionchange_dispatched" message has been received for every versionchange
\* task.
\* Step 10.4: "If any of the connections in openConnections are still not
\* closed, queue a database task to fire a version change event named blocked
\* at request."
\* Step 10.5 follows, the wait of UpgradeADatabase.
WaitForAllEventsToBeFired(open) ==
    /\ openRequests[open].step = "awaitingEvents"
    /\ openRequests[open].awaitingEventsFrom = {}
    /\ openRequests' = [openRequests EXCEPT ![open].step = "awaitingClose"]
    /\ IF OtherConnections(open) # {}
       THEN QueueTask(openRequests[open].env, Task("blocked", open, TRUE))
       ELSE UNCHANGED taskQueues
    /\ UNCHANGED << connectionQueues, databases, connections, transactions,
                    requests, parallelQueue >>

\* https://w3c.github.io/IndexedDB/#open-a-database-connection step 10.5:
\* "Wait until all connections in openConnections are closed." followed by
\* step 10.6, "Run upgrade a database using connection, version and request",
\* https://w3c.github.io/IndexedDB/#upgrade-a-database
\* The upgrade transaction starts even when the connection is already closed;
\* step 10.7 is checked by WaitForUpgradeTransactionToFinish after the wait of
\* step 11 of upgrade a database.
UpgradeADatabase(open) ==
    LET dbId == RequestedDatabase(open)
        env == openRequests[open].env
        old == databases[dbId]
        version == connections[open].version
        tx == transactionCount + 1
    IN
    /\ IsAtStep(open, "open", "awaitingClose")
    /\ OtherConnections(open) = {}
    /\ tx \in TransactionIds
    /\ transactionCount' = tx
    \* Steps 2, 3 and 6: "Let transaction be a new upgrade
    \* transaction with connection used as connection." "Set
    \* transaction's scope to connection's object store set."
    \* "Start transaction." Step 5 sets the state to inactive. The script
    \* object is created later, by the task of step 10, in the state of step
    \* 10.4.
    /\ transactions' = [transactions EXCEPT ![tx] =
          [NewTransaction(open, "versionchange", old.stores)
              EXCEPT !.started = TRUE, !.oldVersion = old.version,
                     !.oldStores = old.stores,
                     !.oldIndexes = old.indexes]]
    \* Step 4: "Set db's upgrade transaction to transaction." Step 8:
    \* "Set db's version to version. This change is considered part
    \* of the transaction, and so if the transaction is aborted,
    \* this change is reverted."
    /\ databases' = [databases EXCEPT
          ![dbId].version = version, ![dbId].upgradeTransaction = tx]
    \* Step 9: "Set request's processed flag to true."
    /\ openRequests' = [openRequests EXCEPT
          ![open].step = "upgrading",
          ![open].upgradeTransaction = tx,
          ![open].processed = TRUE]
    \* Step 10: "Queue a database task to run these steps:" see
    \* FireUpgradeNeededEvent.
    /\ QueueTask(env,
          [type |-> "upgradeneeded", id |-> open, succeeded |-> TRUE,
           transaction |-> tx, oldVersion |-> old.version,
           connection |-> Description(version, old)])
    /\ UNCHANGED << connectionQueues, connections, requests, parallelQueue >>

\* https://w3c.github.io/IndexedDB/#upgrade-a-database step 11: "Wait for
\* transaction to finish." The wait ends when the transaction is finished,
\* that is committed or aborted. Then step 10.7 of "open a database
\* connection" applies: "If connection was closed, return a newly created
\* AbortError DOMException and abort these steps." Then step 10.8 applies:
\* "If request's error is set, run the steps to close a database connection
\* with connection, return a newly created AbortError DOMException and abort
\* these steps." Whether the transaction aborted is tested instead of the
\* request error, because that error is never set by the abort algorithms.
\* Step 11 of "open a database connection": "Return connection."
WaitForUpgradeTransactionToFinish(open) ==
    LET tx == openRequests[open].upgradeTransaction
        dbId == RequestedDatabase(open)
    IN
    /\ openRequests[open].step = "upgrading" /\ IsFinished(tx)
    /\ IF connections[open].closePending
       THEN /\ SetProcessedFlagAndQueueTask(open,
                   OpenErrorTask(open, "AbortError"))
            /\ UNCHANGED connections
       ELSE /\ IF transactions[tx].aborted
               THEN /\ connections' =
                          [connections EXCEPT ![open].closePending = TRUE]
                    /\ SetProcessedFlagAndQueueTask(open,
                           OpenErrorTask(open, "AbortError"))
               ELSE /\ SetProcessedFlagAndQueueTask(open, SuccessTask(open,
                          Description(connections[open].version, databases[dbId])))
                    /\ UNCHANGED connections
    /\ UNCHANGED << databases, transactions, requests, parallelQueue >>

\* https://w3c.github.io/IndexedDB/#delete-a-database
\* Step 8: queue blocked, step 9: "Wait until all connections in
\* openConnections are closed." Step 10: "Let version be db's version."
\* Step 11: "Delete db." Step 12: "Return version."
FinishDeletingADatabase(open) ==
    LET dbId == RequestedDatabase(open) IN
    /\ IsAtStep(open, "delete", "awaitingClose")
    /\ OpenConnectionsTo(dbId) = {}
    /\ databases' = [databases EXCEPT ![dbId] = AbsentDatabase]
    /\ SetProcessedFlagAndQueueTask(open, Task("delete_success", open, TRUE))
    /\ UNCHANGED << connections, transactions, requests, parallelQueue >>

\* https://w3c.github.io/IndexedDB/#close-a-database-connection
\* The user agent closes a connection with the forced flag.
\* Step 1: "Set connection's close pending flag to true."
\* Step 2: "If the forced flag is true, then for each transaction created
\* using connection run abort a transaction with transaction and a newly
\* created AbortError DOMException."
ForceCloseADatabaseConnection(conn) ==
    /\ IsOpen(conn) /\ ~connections[conn].forced
    /\ LET txs == { tx \in TransactionIds :
                      /\ IsLive(tx) /\ ~transactions[tx].changesWritten
                      /\ transactions[tx].connection = conn }
           closing == [ParallelChanges EXCEPT
                          !.connections[conn].closePending = TRUE,
                          !.connections[conn].forced = TRUE]
           aborts == Ascending(txs)
       IN /\ BecomeParallelState(AbortParallelTransactions(closing, txs))
          /\ taskQueues' = [taskQueues EXCEPT ![connections[conn].env] =
                @ \o [i \in 1..Len(aborts) |->
                        Task("transaction_aborted", aborts[i], FALSE)]]
    /\ UNCHANGED << openRequests, connectionQueues, parallelQueue >>

\* https://w3c.github.io/IndexedDB/#close-a-database-connection
\* Step 3: "Wait for all transactions created using connection to complete.
\* Once they are complete, connection is closed."
\* Step 4: "If the forced flag is true, then fire an event named close at
\* connection."
CloseADatabaseConnection(conn) ==
    /\ IsOpen(conn) /\ connections[conn].closePending
    /\ \A tx \in TransactionIds :
          (transactions[tx].used /\ transactions[tx].connection = conn)
              => IsFinished(tx)
    /\ connections' = [connections EXCEPT ![conn].closed = TRUE]
    /\ IF connections[conn].forced
       THEN QueueTask(connections[conn].env, Task("close_event", conn, TRUE))
       ELSE UNCHANGED taskQueues
    /\ UNCHANGED << openRequests, connectionQueues, databases, transactions,
                    requests, parallelQueue >>

\* https://w3c.github.io/IndexedDB/#transaction-scheduling
CanStart(tx) ==
    /\ \A earlier \in TransactionIds :
        ( /\ earlier < tx /\ IsLive(earlier)
          /\ DatabaseOf(transactions[earlier].connection)
                = DatabaseOf(transactions[tx].connection)
          /\ transactions[earlier].scope \cap transactions[tx].scope # {} )
        => /\ transactions[tx].mode = "readonly"
           /\ transactions[earlier].mode = "readonly"
    \* SQLite admits one writer per database: a read/write transaction also
    \* waits for another read/write transaction on the same database that has
    \* already started.
    /\ (transactions[tx].mode = "readonly"
        \/ ~\E other \in TransactionIds :
              /\ other # tx
              /\ IsLive(other)
              /\ transactions[other].started
              /\ transactions[other].mode # "readonly"
              /\ DatabaseOf(transactions[other].connection)
                    = DatabaseOf(transactions[tx].connection))

\* https://w3c.github.io/IndexedDB/#transaction-start
\* "The implementation must queue a database task to start the transaction
\* asynchronously." Script cannot observe the start, so the
\* transaction is marked as started directly on the parallel side.
StartATransaction(tx) ==
    /\ IsLive(tx) /\ ~transactions[tx].started /\ CanStart(tx)
    /\ transactions' = [transactions EXCEPT ![tx].started = TRUE]
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    requests, parallelQueue, taskQueues >>

\* https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request step 5.1:
\* "Wait until request is the first item in transaction's request list that
\* is not processed." The manager thread dispatches the operation of step 5.2
\* to the database worker and records the request execution as in flight.
\* Requests of overlapping transactions dispatch in creation order while
\* read-only transactions still run concurrently: no later transaction
\* dispatches a request while an earlier live overlapping transaction has an
\* unprocessed request.
CanDispatchRequest(tx) ==
    /\ \A earlier \in TransactionIds :
        ( /\ earlier < tx /\ IsLive(earlier)
          /\ DatabaseOf(transactions[earlier].connection)
                = DatabaseOf(transactions[tx].connection)
          /\ \/ \E store \in StoreNames :
                    store \in transactions[earlier].scope
                    /\ store \in transactions[tx].scope
             \/ transactions[earlier].mode = "versionchange"
             \/ transactions[tx].mode = "versionchange"
          /\ transactions[earlier].pendingRequests # <<>> )
        => FALSE

DispatchExecuteRequest(tx, req) ==
    /\ IsLive(tx) /\ transactions[tx].started
    /\ ~transactions[tx].aborted /\ ~transactions[tx].jobInFlight
    /\ transactions[tx].pendingRequests # <<>>
    /\ Head(transactions[tx].pendingRequests) = req
    /\ req # 0
    /\ CanDispatchRequest(tx)
    /\ transactions' = [transactions EXCEPT ![tx].jobInFlight = TRUE]
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    requests, taskQueues, parallelQueue >>

DispatchExecuteRequestStep(tx) ==
    \E req \in RequestIds : DispatchExecuteRequest(tx, req)

\* https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request step 5.2
\* to step 5.6 after the database worker returns the result: "Let result be
\* the result of performing operation." Step 5.3: "If result is an error and
\* transaction's state is committing, then run abort a transaction with
\* transaction and result, and terminate these steps." Step 5.5: "Set
\* request's processed flag to true." Step 5.6: queue the task that
\* FireASuccessEvent or FireAnErrorEvent runs.
\* A failed index build aborts as well. The operation's result was produced
\* by the database worker job dispatched by DispatchExecuteRequest.
ExecuteRequest(tx) ==
    LET list == transactions[tx].pendingRequests
        req == Head(list)
        env == EnvironmentOf(tx)
        rest == [ParallelChanges EXCEPT
                    !.transactions[tx].pendingRequests = Tail(list),
                    !.transactions[tx].jobInFlight = FALSE]
    IN
    /\ IsLive(tx) /\ transactions[tx].started /\ list # <<>>
    /\ (transactions[tx].jobInFlight \/ req = 0)
    /\ \E result \in {"success", "error"} :
         IF result = "error"
              /\ (req = 0 \/ transactions[tx].commitRequested)
         THEN /\ BecomeParallelState(AbortParallelTransaction(ParallelChanges, tx))
              /\ QueueTask(env, Task("transaction_aborted", tx, FALSE))
         ELSE IF req = 0
         THEN /\ BecomeParallelState(rest)
              /\ UNCHANGED taskQueues
         ELSE /\ BecomeParallelState([rest EXCEPT
                    !.requests[req].processed = TRUE,
                    !.requests[req].result = result])
              /\ QueueTask(env, Task("request", req, result = "success"))
    /\ UNCHANGED << openRequests, connectionQueues, parallelQueue >>

\* https://w3c.github.io/IndexedDB/#commit-a-transaction step 2.
\* Step 2.1: "Wait until every item in transaction's request list is
\* processed." Step 2.2: "If transaction's state is no longer committing,
\* then terminate these steps." Step 2.3: "Attempt to write any outstanding
\* changes made by transaction to the database". Step 2.4: "If an error
\* occurs while writing the changes to the database, then run abort a
\* transaction ... and terminate these steps." Step 2.5: "Queue a database
\* task to run these steps", which FireCompleteEvent runs.
\* Overlapping commits on one database finish in creation order: no later
\* transaction writes its changes while an earlier transaction with an
\* overlapping scope is live. Disjoint-scope transactions complete
\* independently.
CanCommit(tx) ==
    /\ \A earlier \in TransactionIds :
        ( /\ earlier < tx /\ IsLive(earlier)
          /\ DatabaseOf(transactions[earlier].connection)
                = DatabaseOf(transactions[tx].connection)
          /\ \/ \E store \in StoreNames :
                    store \in transactions[earlier].scope
                    /\ store \in transactions[tx].scope
             \/ transactions[earlier].mode = "versionchange"
             \/ transactions[tx].mode = "versionchange" )
        => FALSE

\* The transaction lifecycle, https://w3c.github.io/IndexedDB/#transaction-lifecycle
\* "The implementation must attempt to commit an inactive transaction when
\* all requests placed against the transaction have completed and their
\* returned results handled, no new requests have been placed against the
\* transaction, and the transaction has not been aborted." The action is
\* enabled whenever that holds. It applies to the upgrade transaction and to
\* transactions created by IDBDatabase.transaction().
AutomaticallyCommitATransaction(tx) ==
    /\ transactions[tx].used
    /\ ~transactions[tx].committed /\ ~transactions[tx].aborted
    /\ TransactionState(tx) = "inactive"
    /\ transactions[tx].started
    /\ transactions[tx].inactive
    /\ ~transactions[tx].jobInFlight
    /\ ~transactions[tx].commitRequested
    /\ ~transactions[tx].changesWritten
    /\ transactions[tx].pendingRequests = <<>>
    /\ transactions[tx].requestList = <<>>
    /\ CanCommit(tx)
    /\ transactions' = [transactions EXCEPT
          ![tx].commitRequested = TRUE, ![tx].jobInFlight = TRUE]
    /\ UNCHANGED << openRequests, connectionQueues, databases, connections,
                    requests, taskQueues, parallelQueue >>

WriteOutstandingChanges(tx) ==
    /\ IsLive(tx) /\ transactions[tx].started
    /\ transactions[tx].commitRequested
    /\ ~transactions[tx].changesWritten
    /\ transactions[tx].pendingRequests = <<>>
    /\ CanCommit(tx)
    /\ \/ /\ transactions' = [transactions EXCEPT
                  ![tx].changesWritten = TRUE, ![tx].jobInFlight = FALSE]
          /\ QueueTask(EnvironmentOf(tx), Task("complete_event", tx, TRUE))
          /\ UNCHANGED << databases, connections, requests >>
       \/ /\ BecomeParallelState(AbortParallelTransaction(ParallelChanges, tx))
          /\ QueueTask(EnvironmentOf(tx),
                       Task("transaction_aborted", tx, FALSE))
    /\ UNCHANGED << openRequests, connectionQueues, parallelQueue >>

ParallelStep ==
    /\ \/ /\ ProcessParallelQueue
          /\ UNCHANGED transactionCount
       \/ \E open \in OpenRequestIds : DescribeDatabase(open)
       \/ \E open \in OpenRequestIds : CompleteDescribeDatabase(open)
       \/ \E open \in OpenRequestIds : UpgradeADatabase(open)
       \/ /\ \/ \E open \in OpenRequestIds :
                  \/ OpenADatabaseConnection(open)
                  \/ WaitForAllEventsToBeFired(open)
                  \/ WaitForUpgradeTransactionToFinish(open)
                  \/ DeleteADatabase(open) \/ FinishDeletingADatabase(open)
             \/ \E conn \in ConnectionIds :
                  ForceCloseADatabaseConnection(conn) \/ CloseADatabaseConnection(conn)
             \/ \E tx \in TransactionIds :
                  \/ StartATransaction(tx)
                  \/ DispatchExecuteRequestStep(tx)
                  \/ ExecuteRequest(tx)
                  \/ AutomaticallyCommitATransaction(tx)
                  \/ WriteOutstandingChanges(tx)
          /\ UNCHANGED transactionCount
    /\ UNCHANGED << scriptObjects, dispatchingTasks >>

-----------------------------------------------------------------------------
(* Tasks. RunNextTask takes the oldest task of an idle environment and runs *)
(* its native steps up to the point where an event is fired. Control then   *)
(* passes to script, and dispatchingTasks holds the task while script has  *)
(* control. The native steps continue in ReturnFromHandler once the        *)
(* handler has returned. A task starts, and a dispatch returns, only when  *)
(* no transaction of the environment has a cleanup pending.                *)

WithoutHead(env) ==
    [EventLoopState EXCEPT !.taskQueues[env] = Tail(@)]
DispatchEvent(env, task) ==
    dispatchingTasks' = [dispatchingTasks EXCEPT ![env] = task]
NoDispatch == UNCHANGED dispatchingTasks

NewIdbDatabase(env, description) ==
    [delivered |-> TRUE, env |-> env, version |-> description.version,
     stores |-> description.stores, indexes |-> description.indexes,
     closePending |-> FALSE]

\* https://w3c.github.io/IndexedDB/#upgrade-a-database step 10, the task:
\*   10.1 "Set request's result to connection."
\*   10.2 "Set request's transaction to transaction."
\*   10.3 "Set request's done flag to true."
\*   10.4 "Set transaction's state to active."
\*   10.5 "Let didThrow be the result of firing a version change event named
\*        upgradeneeded at request with old version and version."
\* The event is dispatched here. Step 10.6 is taken in
\* ReturnFromUpgradeNeededHandler.
FireUpgradeNeededEvent(env, task) ==
    LET conn == task.id
        tx == task.transaction
        description == task.connection
    IN
    /\ BecomeEventLoopState([WithoutHead(env) EXCEPT
          !.idbDatabases[conn] = NewIdbDatabase(env, description),
          !.idbTransactions[tx] =
              NewIdbTransaction(conn, "versionchange", description.stores,
                  task.oldVersion, description.stores, description.indexes,
                  FALSE)])
    /\ idbOpenRequests' = [idbOpenRequests EXCEPT
          ![conn].done = TRUE, ![conn].result = "connection",
          ![conn].transaction = tx]
    /\ DispatchEvent(env, task)
    /\ UNCHANGED << idbRequests, promises >>

\* The tasks that report the outcome of an open request. The open request
\* has no transaction at this point, so the steps to fire a success event and
\* to fire an error event do not apply. The event is dispatched as is.
\* https://w3c.github.io/IndexedDB/#dom-idbfactory-open step 5.3 and
\* https://w3c.github.io/IndexedDB/#dom-idbfactory-deletedatabase step 4.3:
\* "If result is an error, then: Set request's result to undefined. Set
\* request's error to result. Set request's done flag to true. Fire an event
\* named error at request ..." "Otherwise: Set request's result to result.
\* Set request's done flag to true. Fire an event named success at request."
\* The blocked event is the version change event of step 10.4 of "open a
\* database connection". The request stays pending.
FireEventAtOpenRequest(env, task) ==
    LET open == task.id
        outcome == CASE task.type = "open_success" -> "connection"
                     [] task.type = "open_error" -> "error"
                     [] OTHER -> "undefined"
        error == IF task.type = "open_error" THEN task.error ELSE "none"
    IN
    /\ BecomeEventLoopState(
          IF task.type = "open_success" /\ ~idbDatabases[open].delivered
          THEN [WithoutHead(env) EXCEPT
                   !.idbDatabases[open] =
                       NewIdbDatabase(env, task.connection)]
          ELSE WithoutHead(env))
    /\ idbOpenRequests' =
          IF task.type = "blocked" THEN idbOpenRequests
          ELSE [idbOpenRequests EXCEPT ![open].done = TRUE,
                    ![open].result = outcome, ![open].error = error,
                    ![open].transaction = 0]
    /\ DispatchEvent(env, task)
    /\ UNCHANGED << idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#fire-a-version-change-event
\* The task queued by step 10.2 of "open a database connection" and step 6 of
\* "delete a database". "Firing this event might cause one or more of the
\* other objects in openConnections to be closed, in which case the
\* versionchange event is not fired at those objects, even if that hasn't yet
\* been done." A connection that has started closing receives no event.
\* Otherwise the event is dispatched and script runs its handler. The
\* "versionchange_dispatched" message that ends the wait of "Wait for all of
\* the events to be fired" is sent when the handler returns, or at once when
\* the event is skipped.
FireVersionChangeEvent(env, task) ==
    LET conn == task.id IN
    /\ IF idbDatabases[conn].closePending
       THEN /\ BecomeEventLoopState([WithoutHead(env) EXCEPT
                  !.parallelQueue =
                      Append(@, Message("versionchange_dispatched", conn))])
            /\ NoDispatch
       ELSE /\ BecomeEventLoopState(WithoutHead(env))
            /\ DispatchEvent(env, task)
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#asynchronously-execute-a-request step 5.6,
\* the queued task:
\*   5.6.1 "Remove request from transaction's request list."
\*   5.6.2 "Set request's done flag to true."
\* the result, the error and the event follow in the steps of
\* FireASuccessEvent and FireAnErrorEvent. A request of an aborted
\* transaction has left the request list, and its task does nothing.
RequestTaskSteps(env, task) ==
    LET req == task.id
        tx == idbRequests[req].transaction
    IN
    /\ IF TransactionState(tx) # "finished"
       THEN /\ BecomeEventLoopState([WithoutHead(env) EXCEPT
                  \* Step 6 of "fire a success event" and of "fire an error
                  \* event": "If transaction's state is inactive, then set
                  \* transaction's state to active." No transaction is
                  \* active between tasks, so a committing transaction keeps its
                  \* state and an inactive one becomes active.
                  !.idbTransactions[tx].state =
                      IF @ = "inactive" THEN "active" ELSE @])
            /\ idbRequests' = [idbRequests EXCEPT ![req] =
                  IF task.succeeded THEN Succeeded(tx)
                  ELSE Failed(tx, "OperationError")]
            \* Step 7: "Dispatch event at request ..."
            /\ DispatchEvent(env, task)
       ELSE /\ BecomeEventLoopState(WithoutHead(env))
            /\ NoDispatch
            /\ UNCHANGED idbRequests
    /\ UNCHANGED << idbOpenRequests, promises >>

\* https://w3c.github.io/IndexedDB/#fire-a-success-event
\* Steps 1 to 5 create the event. Step 5.6.3 of the request steps set
\* "request's result to result" and "error to undefined".
FireASuccessEvent(env, task) == RequestTaskSteps(env, task)

\* https://w3c.github.io/IndexedDB/#fire-an-error-event
\* Step 5.6.3 of the request steps set "request's result to undefined" and
\* "request's error to result". The event bubbles and is cancelable.
FireAnErrorEvent(env, task) == RequestTaskSteps(env, task)

\* https://w3c.github.io/IndexedDB/#abort-a-transaction step 6, the task of
\* each request: "Set request's done flag to true. Set request's result to
\* undefined. Set request's error to a newly created AbortError DOMException.
\* Fire an event named error at request with its bubbles and cancelable
\* attributes initialized to true." The transaction is finished, so its
\* state stays as it is.
FireAbortErrorAtRequest(env, task) ==
    LET req == task.id IN
    /\ IF idbRequests[req].done
       THEN /\ BecomeEventLoopState(WithoutHead(env))
            /\ NoDispatch
            /\ UNCHANGED idbRequests
       ELSE /\ BecomeEventLoopState(WithoutHead(env))
            /\ idbRequests' = [idbRequests EXCEPT ![req] =
                  Failed(idbRequests[req].transaction, "AbortError")]
            /\ DispatchEvent(env, task)
    /\ UNCHANGED << idbOpenRequests, promises >>

\* The parallel side aborted a transaction: the steps of "abort a
\* transaction" that run on the event loop, as in AbortIdbTransaction.
AbortTransactionSteps(env, task) ==
    /\ BecomeEventLoopState(AbortIdbTransaction(WithoutHead(env), task.id))
    /\ NoDispatch
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#commit-a-transaction step 2.5, the task:
\*   2.5.1 "If transaction is an upgrade transaction, then set transaction's
\*         connection's associated database's upgrade transaction to null."
\*   2.5.2 "Set transaction's state to finished."
\*   2.5.3 "Fire an event named complete at transaction."
\* Step 2.5.2 sets the state to finished and tells the parallel side the
\* transaction committed before the complete event fires, so a complete
\* handler may create a transaction while the old one is no longer live.
\* Step 2.5.4 is taken in ReturnFromCompleteHandler.
FireCompleteEvent(env, task) ==
    LET tx == task.id IN
    /\ BecomeEventLoopState([WithoutHead(env) EXCEPT
          !.idbTransactions[tx].state = "finished",
          !.parallelQueue =
              Append(@, Message("transaction_committed", tx))])
    /\ DispatchEvent(env, task)
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#abort-a-transaction step 7.2: "Fire an
\* event named abort at transaction with its bubbles attribute initialized to
\* true." Step 7.3 is taken in ReturnFromAbortHandler.
FireAbortEvent(env, task) ==
    /\ BecomeEventLoopState(WithoutHead(env))
    /\ DispatchEvent(env, task)
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#close-a-database-connection step 4.
FireCloseEvent(env, task) ==
    LET conn == task.id IN
    /\ IF idbDatabases[conn].delivered
       THEN /\ BecomeEventLoopState([WithoutHead(env) EXCEPT
                  !.idbDatabases[conn].closePending = TRUE])
            /\ DispatchEvent(env, task)
       ELSE /\ BecomeEventLoopState(WithoutHead(env))
            /\ NoDispatch
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#dom-idbfactory-databases step 4.4:
\* "Queue a database task to resolve p with result." The task settles the
\* promise, and the reactions of script run as the handler.
SettlePromise(env, task) ==
    /\ BecomeEventLoopState(WithoutHead(env))
    /\ promises' = [promises EXCEPT ![task.id].state =
          IF task.succeeded THEN "fulfilled" ELSE "rejected",
          ![task.id].result = task.result]
    /\ DispatchEvent(env, task)
    /\ UNCHANGED << idbOpenRequests, idbRequests >>

RunNextTask(env) ==
    /\ ~IsDispatching(env) /\ ~HasPendingCleanup(env)
    /\ taskQueues[env] # <<>>
    /\ LET task == Head(taskQueues[env]) IN
       CASE task.type = "upgradeneeded" -> FireUpgradeNeededEvent(env, task)
         [] task.type \in {"open_success", "open_error", "delete_success",
                           "blocked"} -> FireEventAtOpenRequest(env, task)
         [] task.type = "versionchange" -> FireVersionChangeEvent(env, task)
         [] task.type = "request" /\ task.succeeded ->
                FireASuccessEvent(env, task)
         [] task.type = "request" /\ ~task.succeeded ->
                FireAnErrorEvent(env, task)
         [] task.type = "abort_request" -> FireAbortErrorAtRequest(env, task)
         [] task.type = "transaction_aborted" ->
                AbortTransactionSteps(env, task)
         [] task.type = "complete_event" -> FireCompleteEvent(env, task)
         [] task.type = "abort_event" -> FireAbortEvent(env, task)
         [] task.type = "close_event" -> FireCloseEvent(env, task)
         [] task.type = "settle_promise" -> SettlePromise(env, task)

-----------------------------------------------------------------------------
(* Returning from a handler. The handler may have thrown, and for an error *)
(* event it may have called preventDefault(). The steps that follow the    *)
(* dispatch depend on the algorithm that fired the event. Each of these    *)
(* actions is enabled once the cleanup of the transactions that the        *)
(* handler created has run, so every dispatched event can finish.          *)

\* The steps after the dispatch of upgradeneeded, step 10.6 of
\* https://w3c.github.io/IndexedDB/#upgrade-a-database
\* "If transaction's state is active, then: Set transaction's state to
\* inactive. If didThrow is true, run abort a transaction with transaction
\* and a newly created AbortError DOMException."
\* An upgrade transaction without requests is committed by
\* AutomaticallyCommitATransaction.
ReturnFromUpgradeNeededHandler(env, task) ==
    LET tx == task.transaction
        active == TransactionState(tx) = "active"
                 /\ ~transactions[tx].commitRequested
    IN
    /\ \E threw \in (IF active THEN BOOLEAN ELSE {FALSE}) :
         LET inactive == [EventLoopState EXCEPT
                 !.idbTransactions[tx].state =
                     IF active THEN "inactive" ELSE @,
                 !.parallelQueue =
                     IF active /\ threw THEN parallelQueue
                     ELSE IF active
                          THEN Append(parallelQueue,
                                      Message("transaction_inactive", tx))
                          ELSE parallelQueue]
             aborted ==
                 IF active /\ threw
                 THEN [AbortIdbTransaction(inactive, tx) EXCEPT
                          !.parallelQueue =
                              Append(@, Message("abort", tx))]
                 ELSE inactive
         IN BecomeEventLoopState(aborted)
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

\* The handler of versionchange returned, so this event counts as fired for
\* step 10.3 of "open a database connection".
\* This operator is used only inside ReturnFromHandler, whose IsDispatching
\* guard and dispatchingTasks' = [dispatchingTasks EXCEPT ![env] = Idle]
\* clear the dispatch in the same action, so the same event cannot return
\* twice; a later RunNextTask dispatch is required for another return.
ReturnFromVersionChangeHandler(env, task) ==
    /\ BecomeEventLoopState(
          [EventLoopState EXCEPT !.parallelQueue =
              Append(@, Message("versionchange_dispatched", task.id))])
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#fire-a-success-event step 8:
\* "If transaction's state is active, then:
\*   8.1 Set transaction's state to inactive.
\*   8.2 If legacyOutputDidListenersThrowFlag is true, then run abort a
\*       transaction with transaction and a newly created AbortError
\*       DOMException.
\*   8.3 If transaction's request list is empty, then run commit a
\*       transaction with transaction."
\* In the text of the standard, step 8.3 follows an abort. Here the steps end
\* after the abort.
ReturnFromSuccessHandler(env, task) ==
    LET tx == idbRequests[task.id].transaction
        active == TransactionState(tx) = "active"
                 /\ ~transactions[tx].commitRequested
    IN
    /\ \E threw \in (IF active THEN BOOLEAN ELSE {FALSE}) :
         LET inactive == [EventLoopState EXCEPT
                 !.idbTransactions[tx].state =
                     IF active THEN "inactive" ELSE @,
                 !.parallelQueue =
                     IF active /\ ~threw
                     THEN Append(parallelQueue,
                          [type |-> "request_event_finished", id |-> task.id,
                           transaction |-> tx])
                     ELSE parallelQueue]
             after ==
                 IF ~active THEN inactive
                 ELSE IF threw THEN AbortIdbTransactionAndSend(inactive, tx)
                 ELSE inactive
         IN BecomeEventLoopState(after)
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#fire-an-error-event step 8:
\* "If transaction's state is active, then:
\*   8.1 Set transaction's state to inactive.
\*   8.2 If legacyOutputDidListenersThrowFlag is true, then run abort a
\*       transaction with transaction and a newly created AbortError
\*       DOMException and terminate these steps.
\*   8.3 If event's canceled flag is false, then run abort a transaction
\*       using transaction and request's error, and terminate these steps.
\*   8.4 If transaction's request list is empty, then run commit a
\*       transaction with transaction."
ReturnFromErrorHandler(env, task) ==
    LET tx == idbRequests[task.id].transaction
        active == TransactionState(tx) = "active"
                 /\ ~transactions[tx].commitRequested
    IN
    /\ \E threw \in (IF active THEN BOOLEAN ELSE {FALSE}),
          prevented \in BOOLEAN :
         LET inactive == [EventLoopState EXCEPT
                 !.idbTransactions[tx].state =
                     IF active THEN "inactive" ELSE @,
                 !.parallelQueue =
                     IF active /\ ~threw /\ prevented
                     THEN Append(parallelQueue,
                          [type |-> "request_event_finished", id |-> task.id,
                           transaction |-> tx])
                     ELSE parallelQueue]
             after ==
                 IF ~active THEN inactive
                 ELSE IF threw \/ ~prevented
                      THEN AbortIdbTransactionAndSend(inactive, tx)
                 ELSE inactive
         IN BecomeEventLoopState(after)
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#commit-a-transaction step 2.5.4: "If
\* transaction is an upgrade transaction, then let request be the request
\* associated with transaction and set request's transaction to null."
ReturnFromCompleteHandler(env, task) ==
    LET tx == task.id IN
    /\ BecomeEventLoopState(EventLoopState)
    /\ idbOpenRequests' = [open \in OpenRequestIds |->
          IF idbOpenRequests[open].transaction = tx
          THEN [idbOpenRequests[open] EXCEPT !.transaction = 0]
          ELSE idbOpenRequests[open]]
    /\ UNCHANGED << idbRequests, promises >>

\* https://w3c.github.io/IndexedDB/#abort-a-transaction step 7.3: "If
\* transaction is an upgrade transaction, then: Let request be the open
\* request associated with transaction. Set request's transaction to null.
\* Set request's result to undefined. Set request's processed flag to false.
\* Set request's done flag to false." The processed flag belongs to the
\* parallel side, where it is not read again for this request.
ReturnFromAbortHandler(env, task) ==
    LET tx == task.id IN
    /\ BecomeEventLoopState(EventLoopState)
    /\ idbOpenRequests' = [open \in OpenRequestIds |->
          IF idbOpenRequests[open].transaction = tx
          THEN [idbOpenRequests[open] EXCEPT !.transaction = 0,
                    !.done = FALSE, !.result = "none"]
          ELSE idbOpenRequests[open]]
    /\ UNCHANGED << idbRequests, promises >>

\* The events of open requests, the AbortError events of requests, close and
\* the settling of promises have no steps after the dispatch. 
ReturnFromOtherHandler(env, task) ==
    /\ BecomeEventLoopState(EventLoopState)
    /\ UNCHANGED << idbOpenRequests, idbRequests, promises >>

ReturnFromHandler(env) ==
    LET task == dispatchingTasks[env] IN
    /\ IsDispatching(env) /\ ~HasPendingCleanup(env)
    /\ \/ /\ task.type = "upgradeneeded"
          /\ ReturnFromUpgradeNeededHandler(env, task)
       \/ /\ task.type = "versionchange"
          /\ ReturnFromVersionChangeHandler(env, task)
       \/ /\ task.type = "request" /\ task.succeeded
          /\ ReturnFromSuccessHandler(env, task)
       \/ /\ task.type = "request" /\ ~task.succeeded
          /\ ReturnFromErrorHandler(env, task)
       \/ /\ task.type = "complete_event"
          /\ ReturnFromCompleteHandler(env, task)
       \/ /\ task.type = "abort_event"
          /\ ReturnFromAbortHandler(env, task)
       \/ /\ task.type \notin {"upgradeneeded", "versionchange", "request",
                               "complete_event", "abort_event"}
          /\ ReturnFromOtherHandler(env, task)
    \* Clearing the dispatched task disables every ReturnFrom*Handler branch
    \* until RunNextTask dispatches another task on this event loop.
    /\ dispatchingTasks' = [dispatchingTasks EXCEPT ![env] = Idle]

EventLoopStep ==
    /\ \/ \E env \in Environments :
             RunNextTask(env) \/ ReturnFromHandler(env)
       \/ \E tx \in TransactionIds : CleanupATransaction(tx)
    /\ UNCHANGED << parallelState, transactionCount >>

Next ==
    /\ ScriptStep \/ ParallelStep \/ EventLoopStep
    /\ UNCHANGED storageKeyOf

FairParallelStep(action) ==
    /\ action
    /\ UNCHANGED << storageKeyOf, idbOpenRequests, idbDatabases,
                    idbTransactions, idbRequests, promises, dispatchingTasks,
                    transactionCount >>

FairEventLoopTask(action) ==
    /\ action
    /\ UNCHANGED << storageKeyOf, parallelState, transactionCount >>

FairUpgrade(action) ==
    /\ action
    /\ UNCHANGED << storageKeyOf, idbOpenRequests, idbDatabases,
                    idbTransactions, idbRequests, promises, dispatchingTasks >>

Fairness ==
    /\ WF_vars(FairParallelStep(ProcessParallelQueue))
    /\ \A open \in OpenRequestIds :
          /\ WF_vars(FairParallelStep(DescribeDatabase(open)))
          /\ WF_vars(FairParallelStep(CompleteDescribeDatabase(open)))
          /\ WF_vars(FairParallelStep(OpenADatabaseConnection(open)))
          /\ WF_vars(FairParallelStep(WaitForAllEventsToBeFired(open)))
          /\ WF_vars(FairUpgrade(UpgradeADatabase(open)))
          /\ WF_vars(FairParallelStep(WaitForUpgradeTransactionToFinish(open)))
    /\ \A env \in Environments :
          /\ WF_vars(FairEventLoopTask(RunNextTask(env)))
          /\ WF_vars(FairEventLoopTask(ReturnFromHandler(env)))
    /\ \A tx \in TransactionIds :
          /\ WF_vars(FairParallelStep(StartATransaction(tx)))
          /\ WF_vars(FairParallelStep(DispatchExecuteRequestStep(tx)))
          /\ WF_vars(FairParallelStep(ExecuteRequest(tx)))
          /\ WF_vars(FairParallelStep(AutomaticallyCommitATransaction(tx)))
          /\ WF_vars(FairParallelStep(WriteOutstandingChanges(tx)))
          /\ WF_vars(CleanupATransaction(tx) /\ UNCHANGED storageKeyOf)

Spec == Init /\ [][Next]_vars /\ Fairness

\* Transaction scheduling reaches its liveness property over a reduced action
\* set, keeping the reachable state graph small enough for temporal checking.
LivenessNext ==
    /\ \/ \E open \in OpenRequestIds, env \in Environments,
             name \in DatabaseNames :
              IDBFactoryOpen(open, env, name, 1)
       \/ \E conn \in ConnectionIds, mode \in {"readonly", "readwrite"},
             scope \in SUBSET StoreNames :
              IDBDatabaseTransaction(conn, mode, scope)
       \/ \E tx \in TransactionIds, store \in StoreNames :
              IDBDatabaseCreateObjectStore(tx, store)
       \/ \E tx \in TransactionIds :
              IDBTransactionCommit(tx) \/ IDBTransactionAbort(tx)
       \/ FairParallelStep(ProcessParallelQueue)
       \/ \E open \in OpenRequestIds :
              \/ FairParallelStep(DescribeDatabase(open))
              \/ FairParallelStep(CompleteDescribeDatabase(open))
              \/ FairParallelStep(OpenADatabaseConnection(open))
              \/ FairParallelStep(WaitForAllEventsToBeFired(open))
              \/ FairUpgrade(UpgradeADatabase(open))
              \/ FairParallelStep(WaitForUpgradeTransactionToFinish(open))
       \/ \E tx \in TransactionIds :
              \/ FairParallelStep(StartATransaction(tx))
              \/ FairParallelStep(DispatchExecuteRequestStep(tx))
              \/ FairParallelStep(AutomaticallyCommitATransaction(tx))
              \/ FairParallelStep(WriteOutstandingChanges(tx))
       \/ \E env \in Environments :
              \/ FairEventLoopTask(RunNextTask(env))
              \/ FairEventLoopTask(ReturnFromHandler(env))
       \/ \E tx \in TransactionIds :
              CleanupATransaction(tx) /\ UNCHANGED storageKeyOf
    /\ UNCHANGED storageKeyOf

LivenessSpec == Init /\ [][LivenessNext]_vars /\ Fairness

-----------------------------------------------------------------------------
(* Properties.                                                             *)

TypeOK ==
    /\ \A dbId \in DatabaseIds :
          /\ databases[dbId].version \in Versions
          /\ databases[dbId].stores \subseteq StoreNames
    /\ \A open \in OpenRequestIds :
          /\ openRequests[open].step \in
                {"queued", "describing", "described", "awaitingEvents",
                 "awaitingClose", "upgrading", "done"}
          /\ idbOpenRequests[open].error \in
                {"none", "VersionError", "AbortError"}
    /\ \A tx \in TransactionIds : TransactionState(tx) \in
          {"none", "active", "inactive", "committing", "finished"}
    /\ \A p \in PromiseIds :
          promises[p].state \in {"none", "pending", "fulfilled", "rejected"}

\* Indexes belong to existing stores, and an absent database is empty.
DatabasesWellFormed ==
    \A dbId \in DatabaseIds :
        /\ \A index \in databases[dbId].indexes :
              index[1] \in databases[dbId].stores
        /\ ~databases[dbId].exists => databases[dbId] = AbsentDatabase

\* A queue holds requests for its own database, and only its head advances.
\* The head may be in any state, including "describing" or "described",
\* while every later request stays "queued", so no request in the queue is
\* processed while the head waits on an asynchronous step.
QueuesWellFormed ==
    \A dbId \in DatabaseIds :
        \A i \in 1..Len(connectionQueues[dbId]) :
            LET open == connectionQueues[dbId][i] IN
            /\ RequestedDatabase(open) = dbId
            /\ i > 1 => openRequests[open].step = "queued"

\* A live upgrade transaction has the database to itself.
UpgradeIsExclusive ==
    \A tx \in TransactionIds :
        (IsLive(tx) /\ transactions[tx].mode = "versionchange") =>
            LET conn == transactions[tx].connection IN
            /\ \A other \in TransactionIds :
                  ( /\ IsLive(other)
                    /\ DatabaseOf(transactions[other].connection)
                          = DatabaseOf(conn) )
                  => other = tx
            /\ OpenConnectionsTo(DatabaseOf(conn)) \subseteq {conn}

\* The upgrade transaction of a database is live, because the commit and abort
\* steps set it to null.
UpgradeTransactionIsLive ==
    \A dbId \in DatabaseIds :
        databases[dbId].upgradeTransaction # 0 =>
            IsLive(databases[dbId].upgradeTransaction)

LiveTransactionHasCurrentVersion ==
    \A tx \in TransactionIds :
        IsLive(tx) =>
            LET conn == transactions[tx].connection IN
            connections[conn].version = databases[DatabaseOf(conn)].version

ClosedConnectionHasNoLiveTransaction ==
    \A tx \in TransactionIds :
        (IsLive(tx) /\ transactions[tx].mode # "versionchange") =>
            IsOpen(transactions[tx].connection)

\* Two started transactions with overlapping scopes are both read-only.
OverlappingStartedTransactionsAreReadOnly ==
    \A first, second \in TransactionIds :
        ( /\ first # second
          /\ IsLive(first) /\ IsLive(second)
          /\ transactions[first].started /\ transactions[second].started
          /\ DatabaseOf(transactions[first].connection)
                = DatabaseOf(transactions[second].connection)
          /\ transactions[first].scope \cap transactions[second].scope # {} )
        => /\ transactions[first].mode = "readonly"
           /\ transactions[second].mode = "readonly"

\* "A transaction is in this state [active] when it is first created, and
\* during dispatch of an event from a request associated with the
\* transaction." In the model a transaction is active only before the cleanup of
\* a transaction created by IDBDatabase.transaction(), or while the event of
\* one of its requests, or its upgradeneeded event, is dispatched. When a task
\* starts, no transaction is active, so the step that "sets transaction's state
\* to active" before a dispatch applies to an inactive transaction.
IsDispatchedTo(tx) ==
    LET task == dispatchingTasks[EnvOfTransaction(tx)] IN
    \/ /\ task.type = "upgradeneeded" /\ task.transaction = tx
    \/ /\ task.type = "request" /\ idbRequests[task.id].transaction = tx

ActiveTransactionsHaveAReason ==
    \A tx \in TransactionIds :
        TransactionState(tx) = "active" =>
            \/ idbTransactions[tx].cleanupPending
            \/ IsDispatchedTo(tx)

-----------------------------------------------------------------------------
(* Script objects and parallel state agree, except while a message or a    *)
(* task is in flight.                                                      *)

InParallelQueue(type, id) ==
    \E message \in Range(parallelQueue) :
        message.type = type /\ message.id = id
IsTaskQueued(type, id) ==
    \E env \in Environments : \E task \in Range(taskQueues[env]) :
        task.type = type /\ task.id = id

TransactionCreationIsSent ==
    \A tx \in TransactionIds :
        (TransactionState(tx) # "none" /\ ~transactions[tx].used)
            => InParallelQueue("create_transaction", tx)

TransactionsHaveTheSameIdentity ==
    \A tx \in TransactionIds :
        (TransactionState(tx) # "none" /\ transactions[tx].used) =>
            /\ idbTransactions[tx].connection = transactions[tx].connection
            /\ idbTransactions[tx].mode = transactions[tx].mode

CommitIsSent ==
    \A tx \in TransactionIds :
        ( /\ TransactionState(tx) = "committing" /\ IsLive(tx)
          /\ ~transactions[tx].commitRequested )
        => InParallelQueue("commit", tx)

IsDispatchingCompleteEvent(tx) ==
    \E env \in Environments :
        dispatchingTasks[env].type = "complete_event" /\
        dispatchingTasks[env].id = tx

FinishIsSent ==
    \A tx \in TransactionIds :
        (TransactionState(tx) = "finished" /\ IsLive(tx)) =>
            \/ InParallelQueue("abort", tx)
            \/ InParallelQueue("transaction_committed", tx)
            \/ IsDispatchingCompleteEvent(tx)

ParallelAbortReachesScript ==
    \A tx \in TransactionIds :
        ( /\ transactions[tx].aborted
          /\ TransactionState(tx) \notin {"none", "finished"} )
        => IsTaskQueued("transaction_aborted", tx)

CloseIsSent ==
    \A conn \in ConnectionIds :
        (idbDatabases[conn].closePending /\ ~connections[conn].closePending)
            => InParallelQueue("close", conn)

\* The actions below are completed with UNCHANGED for the variables that
\* ENABLED must see assigned.
ParallelStepTaken == ParallelStep /\ UNCHANGED storageKeyOf
HandlerReturns(env) ==
    ReturnFromHandler(env)
        /\ UNCHANGED << storageKeyOf, parallelState, transactionCount >>
CleanupTaken(tx) == CleanupATransaction(tx) /\ UNCHANGED storageKeyOf
\* Every dispatched event can finish: once the cleanup of the transactions that
\* the handler created has run, the action that returns from the handler is
\* enabled. The parallel wait of "Wait for all of the events to be fired"
\* depends on that.
HandlerCanAlwaysReturn ==
    \A env \in Environments :
        IsDispatching(env) =>
            \/ HasPendingCleanup(env)
            \/ ENABLED HandlerReturns(env)

IsSettled ==
    /\ parallelQueue = <<>>
    /\ \A env \in Environments :
          taskQueues[env] = <<>> /\ ~IsDispatching(env)
    /\ \A tx \in TransactionIds :
          ~ENABLED CleanupTaken(tx)

\* With nothing in flight, the two sides agree on everything script can see.
SidesAgreeWhenSettled ==
    IsSettled =>
        /\ \A tx \in TransactionIds : TransactionState(tx) # "none" =>
              /\ (TransactionState(tx) = "finished") => IsFinished(tx)
              /\ IsFinished(tx) => TransactionState(tx) = "finished"
              /\ IsLive(tx) =>
                    idbTransactions[tx].scope = transactions[tx].scope
        /\ \A conn \in ConnectionIds :
              (idbDatabases[conn].delivered /\ ~connections[conn].closePending)
              => /\ ~idbDatabases[conn].closePending
                 /\ idbDatabases[conn].version = connections[conn].version
                 /\ idbDatabases[conn].stores = connections[conn].stores

\* Once the commit wrote the changes, no request of the transaction is pending.
NoPendingRequestAfterChangesWritten ==
    \A tx \in TransactionIds :
        (transactions[tx].changesWritten /\ TransactionState(tx) = "inactive") =>
            \A req \in RequestIds :
                idbRequests[req].transaction = tx => idbRequests[req].done

\* A done IDBRequest shows the result of its parallel request, or AbortError.
RequestObjectsAgree ==
    \A req \in RequestIds :
        LET shown == idbRequests[req] IN
        (shown.done /\ shown.error # "AbortError") =>
            /\ requests[req].processed
            /\ shown = IF requests[req].result = "success"
                       THEN Succeeded(shown.transaction)
                       ELSE Failed(shown.transaction, "OperationError")

\* When nothing is left to do, every transaction has finished, and a pending
\* open request is waiting for script to close a connection.
NoStuckWork ==
    (IsSettled /\ ~ENABLED ParallelStepTaken) =>
        /\ \A tx \in TransactionIds :
              transactions[tx].used => IsFinished(tx)
        /\ \A dbId \in DatabaseIds :
              connectionQueues[dbId] # <<>> =>
                  openRequests[Head(connectionQueues[dbId])].step
                      = "awaitingClose"

\* Every live transaction eventually starts, unless it is aborted first.
LiveTransactionsStart ==
    \A tx \in TransactionIds :
        (IsLive(tx) /\ ~transactions[tx].started)
            ~> (transactions[tx].started \/ transactions[tx].aborted)

\* No step changes both sides.
SidesStaySeparate ==
    [][UNCHANGED parallelState \/ UNCHANGED scriptObjects]_vars

=============================================================================
