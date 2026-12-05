---------------------- MODULE BrowsingContextCreationTrace ----------------------
EXTENDS Naturals, Sequences, TLC, BrowsingContextCreationTraceData

VARIABLES
    contentDocuments,
    userAgentContexts,
    navigations,
    freeNavIDs,
    freeNkIDs,
    trace_index

vars == <<contentDocuments, userAgentContexts, navigations, freeNavIDs, freeNkIDs, trace_index>>

Base == INSTANCE BrowsingContextCreation WITH
    NavIDs <- TraceNavIDs,
    NkIDs <- TraceNkIDs,
    contentDocuments <- contentDocuments,
    userAgentContexts <- userAgentContexts,
    navigations <- navigations,
    freeNavIDs <- freeNavIDs,
    freeNkIDs <- freeNkIDs

TraceLength == Len(Trace)

CurrentEntry ==
    IF trace_index \in 1..TraceLength
    THEN Trace[trace_index]
    ELSE [event |-> "", event_args |-> <<>>]

CurrentEvent == CurrentEntry.event
CurrentArgs == CurrentEntry.event_args

EventArg(position) == CurrentArgs[position]

Advance == trace_index' = trace_index + 1

Init ==
    /\ Base!Init
    /\ trace_index = 1

ContentCreateBrowsingContextTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ContentCreateBrowsingContext"
    /\ Len(CurrentArgs) = 2
    /\ LET nID == EventArg(1)
       IN
       /\ Base!ContentCreateBrowsingContext
       /\ nID \notin DOMAIN contentDocuments
       /\ nID \in DOMAIN contentDocuments'
       /\ Advance

CreateBrowsingContextTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CreateBrowsingContext"
    /\ Len(CurrentArgs) = 1
    /\ LET nID == EventArg(1)
       IN
       /\ Base!CreateBrowsingContext(nID)
       /\ Advance

StartBrowsingContextCreationTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "StartBrowsingContextCreation"
    /\ Len(CurrentArgs) = 1
    /\ LET nID == EventArg(1)
       IN
       /\ Base!StartBrowsingContextCreation
       /\ nID \notin DOMAIN userAgentContexts
       /\ nID \in DOMAIN userAgentContexts'
       /\ Advance

CreateBrowsingContextDocumentTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CreateBrowsingContextDocument"
    /\ Len(CurrentArgs) = 1
    /\ LET nID == EventArg(1)
       IN
       /\ Base!CreateBrowsingContextDocument(nID)
       /\ Advance

CreateNavigationTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CreateNavigation"
    /\ Len(CurrentArgs) = 2
    /\ LET nk == EventArg(1)
           nID == EventArg(2)
       IN
       /\ Base!CreateNavigation(nID)
       /\ nk \notin DOMAIN navigations
       /\ nk \in DOMAIN navigations'
       /\ Advance

Done ==
    /\ trace_index > TraceLength
    /\ UNCHANGED vars

Next ==
    \/ ContentCreateBrowsingContextTrace
    \/ CreateBrowsingContextTrace
    \/ StartBrowsingContextCreationTrace
    \/ CreateBrowsingContextDocumentTrace
    \/ CreateNavigationTrace
    \/ Done

TypeOK == Base!TypeOK

NavigationTargetsCreatedBrowsingContext == Base!NavigationTargetsCreatedBrowsingContext

TraceAccepted == trace_index = TraceLength + 1

=============================================================================
