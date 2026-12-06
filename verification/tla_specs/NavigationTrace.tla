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
    trace_index

vars == <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
          nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
          cluster_group, trace_index>>

Base == INSTANCE Navigation WITH
    NavIDs <- TraceNavIDs,
    NkIDs <- TraceNkIDs,
    GroupIDs <- TraceGroupIDs,
    ClusterIDs <- TraceClusterIDs,
    SiteIDs <- TraceSiteIDs,
    OriginIDs <- TraceOriginIDs,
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
    cluster_group <- cluster_group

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

ObtainSimilarOriginWindowAgentTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ObtainSimilarOriginWindowAgent"
    /\ Len(CurrentArgs) = 6
    /\ LET nk      == EventArg(1)
           nID     == EventArg(2)
           group   == EventArg(3)
           cluster == EventArg(4)
           origin  == EventArg(5)
           site    == EventArg(6)
       IN
       /\ Base!ObtainSimilarOriginWindowAgent(nk, nID, group, cluster, origin, site)
       /\ Advance

ReuseActiveWindowTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ReuseActiveWindow"
    /\ Len(CurrentArgs) = 6
    /\ LET nk      == EventArg(1)
           nID     == EventArg(2)
           group   == EventArg(3)
           cluster == EventArg(4)
           origin  == EventArg(5)
           site    == EventArg(6)
       IN
       /\ Base!ReuseActiveWindow(nk, nID, group, cluster, origin, site)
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
                    group_cluster, cluster_site, cluster_group>>

\* A navigable is destroyed. The user agent removes the traversable it was
\* told about, so the first event for a subtree runs the destruction, and the
\* events for the descendants it destroyed with it arrive afterwards, when their
\* own traversable state is removed: those only advance the trace.
RemoveNavigableTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "RemoveNavigable"
    /\ Len(CurrentArgs) = 1
    /\ LET navID == EventArg(1)
       IN
       \/ /\ navID \in DOMAIN navigables
          /\ Base!RemoveNavigable(navID)
          /\ navID \notin DOMAIN navigables'
          /\ Advance
       \/ /\ navID \notin DOMAIN navigables
          /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs,
                         navigationStartQueue>>
          /\ Advance

CreateNavigationTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "CreateNavigation"
    /\ Len(CurrentArgs) = 2
    /\ LET nk == EventArg(1)
           navID == EventArg(2)
       IN
       /\ Base!CreateNavigation(navID)
       /\ nk \notin DOMAIN navigations
       /\ nk \in DOMAIN navigations'
       /\ Advance

StartNavigatingTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "StartNavigating"
    /\ Len(CurrentArgs) = 1
    /\ LET nk == EventArg(1)
       IN
       /\ Base!StartNavigating(nk)
       /\ Advance

RunBeforeUnloadTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "RunBeforeUnload"
    /\ Len(CurrentArgs) = 3
    /\ LET navID == EventArg(1)
           nk == EventArg(2)
           outcome == EventArg(3)
       IN
       /\ Base!RunBeforeUnload(navID, nk, outcome)
       /\ Advance

ContinueNavigationTrace ==
    /\ trace_index \in 1..TraceLength
    /\ CurrentEvent = "ContinueNavigation"
    /\ Len(CurrentArgs) = 2
    /\ LET nk == EventArg(1)
           status == EventArg(2)
       IN
       /\ Base!ContinueNavigation(nk)
       /\ navigations'[nk].status = status
       /\ Advance

Done ==
    /\ trace_index > TraceLength
    /\ UNCHANGED vars

Next ==
    \/ ContentCreateChildNavigableTrace
    \/ ContentCreateTopLevelNavigableTrace
    \/ UserAgentCompleteNavigableCreationTrace
    \/ UserAgentCreateNavigableTrace
    \/ ObtainSimilarOriginWindowAgentTrace
    \/ ReuseActiveWindowTrace
    \/ ContentCompleteNavigableCreationTrace
    \/ RemoveNavigableTrace
    \/ CreateNavigationTrace
    \/ StartNavigatingTrace
    \/ RunBeforeUnloadTrace
    \/ ContinueNavigationTrace
    \/ Done

TypeOK == Base!TypeOK

FinalizedImpliesAllApproved == Base!FinalizedImpliesAllApproved

TraceAccepted == trace_index = TraceLength + 1

=============================================================================