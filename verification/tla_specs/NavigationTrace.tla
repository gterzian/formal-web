------------------------- MODULE NavigationTrace -------------------------
EXTENDS Naturals, Sequences, TLC, NavigationTraceData

NONE == "<<NONE>>"

VARIABLES
    navigables,
    navigations,
    freeNavIDs,
    freeNkIDs,
    navigationStartQueue,
    nav_group,
    nav_opener,
    group_contexts,
    group_cluster,
    cluster_site,
    cluster_group,
    documents,
    trace_index

vars == <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
          nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
          cluster_group, documents, trace_index>>

Base == INSTANCE Navigation WITH
    NavIDs <- TraceNavIDs,
    NkIDs <- TraceNkIDs,
    GroupIDs <- TraceGroupIDs,
    ClusterIDs <- TraceClusterIDs,
    SiteIDs <- TraceSiteIDs,
    OriginIDs <- TraceOriginIDs,
    DocIDs <- TraceDocIDs,
    HolderIDs <- TraceHolderIDs,
    ScriptIDs <- TraceScriptIDs,
    NONE <- NONE,
    navigables <- navigables,
    navigations <- navigations,
    freeNavIDs <- freeNavIDs,
    freeNkIDs <- freeNkIDs,
    navigationStartQueue <- navigationStartQueue,
    nav_group <- nav_group,
    nav_opener <- nav_opener,
    group_contexts <- group_contexts,
    group_cluster <- group_cluster,
    cluster_site <- cluster_site,
    cluster_group <- cluster_group,
    documents <- documents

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

ContentCreateChildNavigableTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ContentCreateChildNavigable"
    /\ Len(CurrentArgs) = 4
    /\ LET nID      == EventArg(1)
           parentID == EventArg(2)
           origin   == EventArg(3)
           site     == EventArg(4)
       IN
       /\ Base!ContentCreateChildNavigable(nID, parentID, origin, site)
       /\ nID \notin DOMAIN navigables
       /\ nID \in DOMAIN navigables'
       /\ Advance

ContentCreateTopLevelNavigableTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ContentCreateTopLevelNavigable"
    /\ Len(CurrentArgs) = 4
    /\ LET nID      == EventArg(1)
           openerID == IF EventArg(2) = "none" THEN NONE ELSE EventArg(2)
           origin   == EventArg(3)
           site     == EventArg(4)
       IN
       /\ Base!ContentCreateTopLevelNavigable(nID, openerID, origin, site)
       /\ nID \notin DOMAIN navigables
       /\ nID \in DOMAIN navigables'
       /\ Advance

UserAgentCompleteNavigableCreationTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "UserAgentCompleteNavigableCreation"
    /\ Len(CurrentArgs) = 3
    /\ LET nID     == EventArg(1)
           group   == EventArg(2)
           cluster == EventArg(3)
       IN
       /\ Base!UserAgentCompleteNavigableCreation(nID, group, cluster)
       /\ Advance

\* The user agent's handling of the navigation response is this one action; the
\* traced placement events mark which of its branches ran.
AttemptToPopulateTheHistoryEntrysDocumentTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent \in {"ObtainSimilarOriginWindowAgent", "ReuseActiveWindow"}
    /\ Len(CurrentArgs) = 7
    /\ LET nk      == EventArg(1)
           nID     == EventArg(2)
           doc     == EventArg(3)
           group   == EventArg(4)
           cluster == EventArg(5)
           origin  == EventArg(6)
           site    == EventArg(7)
       IN
       /\ Base!AttemptToPopulateTheHistoryEntrysDocument(nk, nID, doc, group, cluster, origin, site)
       /\ Advance

UserAgentCreateNavigableTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "UserAgentCreateNavigable"
    /\ Len(CurrentArgs) = 5
    /\ LET nID     == EventArg(1)
           group   == EventArg(2)
           cluster == EventArg(3)
           origin  == EventArg(4)
           site    == EventArg(5)
       IN
       /\ Base!UserAgentCreateNavigable(nID, group, cluster, origin, site)
       /\ nID \notin DOMAIN navigables
       /\ nID \in DOMAIN navigables'
       /\ Advance

\* Content finished creating the document the user agent asked for; the
\* navigable and its document are one step in the model.
ContentCompleteNavigableCreationTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ContentCompleteNavigableCreation"
    /\ Len(CurrentArgs) = 1
    /\ Advance
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs,
                    navigationStartQueue, nav_group, nav_opener, group_contexts,
                    group_cluster, cluster_site, cluster_group, documents>>

DeferredScriptListedTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "DeferredScriptListed"
    /\ Len(CurrentArgs) = 2
    /\ Base!DeferredScriptListed(EventArg(1), EventArg(2))
    /\ Advance

ScriptReadyTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ScriptReady"
    /\ Len(CurrentArgs) = 2
    /\ Base!ScriptReady(EventArg(1), EventArg(2))
    /\ Advance

StyleSheetBlockingTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "StyleSheetBlocking"
    /\ Len(CurrentArgs) = 2
    /\ Base!StyleSheetBlocking(EventArg(1), EventArg(2))
    /\ Advance

StyleSheetSettledTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "StyleSheetSettled"
    /\ Len(CurrentArgs) = 2
    /\ Base!StyleSheetSettled(EventArg(1), EventArg(2))
    /\ Advance

DelayTheLoadEventTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "DelayTheLoadEvent"
    /\ Len(CurrentArgs) = 3
    /\ Base!DelayTheLoadEvent(EventArg(1), EventArg(2), EventArg(3))
    /\ Advance

ReleaseLoadEventDelayTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ReleaseLoadEventDelay"
    /\ Len(CurrentArgs) = 2
    /\ Base!ReleaseLoadEventDelay(EventArg(1), EventArg(2))
    /\ Advance

StopParsingTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "StopParsing"
    /\ Len(CurrentArgs) = 1
    /\ Base!StopParsing(EventArg(1))
    /\ Advance

SpinStartedTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "SpinStarted"
    /\ Len(CurrentArgs) = 2
    /\ Base!SpinStarted(EventArg(1), EventArg(2))
    /\ Advance

SpinResumedTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "SpinResumed"
    /\ Len(CurrentArgs) = 2
    /\ Base!SpinResumed(EventArg(1), EventArg(2))
    /\ Advance

ExecuteDeferredScriptTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ExecuteDeferredScript"
    /\ Len(CurrentArgs) = 2
    /\ Base!ExecuteDeferredScript(EventArg(1), EventArg(2))
    /\ Advance

FireDomContentLoadedTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FireDomContentLoaded"
    /\ Len(CurrentArgs) = 1
    /\ Base!FireDomContentLoaded(EventArg(1))
    /\ Advance

FireLoadTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FireLoad"
    /\ Len(CurrentArgs) = 1
    /\ Base!FireLoad(EventArg(1))
    /\ Advance

FinalizeCrossDocumentNavigationTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "FinalizeCrossDocumentNavigation"
    /\ Len(CurrentArgs) = 2
    /\ Base!FinalizeCrossDocumentNavigation(EventArg(1), EventArg(2))
    /\ Advance

\* A navigable is destroyed. The user agent removes the traversable it was
\* told about, so the first event for a subtree runs the destruction, and the
\* events for the descendants it destroyed with it arrive afterwards, when their
\* own traversable state is removed: those only advance the trace.
DestroyChildNavigableTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "DestroyChildNavigable"
    /\ Len(CurrentArgs) = 1
    /\ LET navID == EventArg(1)
       IN
       \/ /\ navID \in DOMAIN navigables
          /\ Base!DestroyChildNavigable(navID)
          /\ navID \notin DOMAIN navigables'
          /\ Advance
       \/ /\ navID \notin DOMAIN navigables
          /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs,
                         navigationStartQueue, documents>>
          /\ Advance

NavigateTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "Navigate"
    /\ Len(CurrentArgs) = 2
    /\ LET nk == EventArg(1)
           navID == EventArg(2)
       IN
       /\ Base!Navigate(navID)
       /\ nk \notin DOMAIN navigations
       /\ nk \in DOMAIN navigations'
       /\ Advance

SetOngoingNavigationTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "SetOngoingNavigation"
    /\ Len(CurrentArgs) = 1
    /\ LET nk == EventArg(1)
       IN
       /\ Base!SetOngoingNavigation(nk)
       /\ Advance

StepsToFireBeforeUnloadTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "StepsToFireBeforeUnload"
    /\ Len(CurrentArgs) = 3
    /\ LET navID == EventArg(1)
           nk == EventArg(2)
           outcome == EventArg(3)
       IN
       /\ Base!StepsToFireBeforeUnload(navID, nk, outcome)
       /\ Advance

CheckIfUnloadingIsCanceledTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CheckIfUnloadingIsCanceled"
    /\ Len(CurrentArgs) = 2
    /\ LET nk == EventArg(1)
           status == EventArg(2)
       IN
       /\ Base!CheckIfUnloadingIsCanceled(nk)
       /\ navigations'[nk].status = status
       /\ Advance

AbandonNavigationTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "AbandonNavigation"
    /\ Len(CurrentArgs) = 1
    /\ Base!AbandonNavigation(EventArg(1))
    /\ Advance

Done ==
    /\ trace_index > TraceLength
    /\ UNCHANGED vars

Next ==
    \/ ContentCreateChildNavigableTrace
    \/ ContentCreateTopLevelNavigableTrace
    \/ UserAgentCompleteNavigableCreationTrace
    \/ UserAgentCreateNavigableTrace
    \/ AttemptToPopulateTheHistoryEntrysDocumentTrace
    \/ ContentCompleteNavigableCreationTrace
    \/ DestroyChildNavigableTrace
    \/ NavigateTrace
    \/ SetOngoingNavigationTrace
    \/ StepsToFireBeforeUnloadTrace
    \/ CheckIfUnloadingIsCanceledTrace
    \/ AbandonNavigationTrace
    \/ DeferredScriptListedTrace
    \/ ScriptReadyTrace
    \/ StyleSheetBlockingTrace
    \/ StyleSheetSettledTrace
    \/ DelayTheLoadEventTrace
    \/ ReleaseLoadEventDelayTrace
    \/ StopParsingTrace
    \/ SpinStartedTrace
    \/ SpinResumedTrace
    \/ ExecuteDeferredScriptTrace
    \/ FireDomContentLoadedTrace
    \/ FireLoadTrace
    \/ FinalizeCrossDocumentNavigationTrace
    \/ Done

TypeOK == Base!TypeOK

FinalizedImpliesAllApproved == Base!FinalizedImpliesAllApproved

ScriptsExecuteInListOrder == Base!ScriptsExecuteInListOrder

DomContentLoadedAfterScripts == Base!DomContentLoadedAfterScripts

LoadAfterDomContentLoaded == Base!LoadAfterDomContentLoaded

CompleteDocumentsHaveNoSpins == Base!CompleteDocumentsHaveNoSpins

TraceAccepted == trace_index = TraceLength + 1

=============================================================================