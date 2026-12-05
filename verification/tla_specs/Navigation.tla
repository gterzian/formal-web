---------------------------- MODULE Navigation ----------------------------
EXTENDS Naturals, FiniteSets, TLC, Sequences

CONSTANTS
    NavIDs,
    NkIDs,
    NONE

Symmetry == Permutations(NavIDs) \cup Permutations(NkIDs)

BeforeUnloadState  == {"Queued", "Approved", "Aborted"}
NavigationStatus   == {"started", "finalized", "aborted"}
NavigableNavStatus == {"WaitingForUnload", "Finalized", "InitiallyFinalized"}
NavigableCreation  == {"content", "user-agent", "created"}

VARIABLES
    navigables,
    navigations,
    freeNavIDs,
    freeNkIDs,
    navigationStartQueue

vars == <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue>>

ActiveNavigables  == DOMAIN navigables
ActiveNavigations == DOMAIN navigations

Children(nID) ==
    {n \in ActiveNavigables : navigables[n].parent = nID}

RECURSIVE Descendants(_)
Descendants(nID) ==
    LET kids == Children(nID)
    IN  kids \cup UNION {Descendants(k) : k \in kids}

TypeOK ==
    /\ \A n \in ActiveNavigables :
        /\ navigables[n].parent \in (ActiveNavigables \cup {NONE})
        /\ navigables[n].creation \in NavigableCreation
        /\ navigables[n].doc_status \in {"loaded", "unloaded"}
        /\ navigables[n].before_unload_status \subseteq (BeforeUnloadState \X NkIDs)
        /\ navigables[n].nav_status \in NavigableNavStatus
        /\ navigables[n].ongoing_nav_id \in (NkIDs \cup {NONE})
    /\ \A nk \in ActiveNavigations :
        /\ navigations[nk].navigable \in NavIDs
        /\ navigations[nk].status \in NavigationStatus
        /\ navigations[nk].affected \subseteq NavIDs
    /\ freeNavIDs \subseteq NavIDs
    /\ freeNkIDs  \subseteq NkIDs
    /\ \A i \in 1..Len(navigationStartQueue) :
           navigationStartQueue[i] \in ActiveNavigations

Init ==
    /\ navigables  = [x \in {} |-> 0]
    /\ navigations = [x \in {} |-> 0]
    /\ freeNavIDs  = NavIDs
    /\ freeNkIDs   = NkIDs
    /\ navigationStartQueue = <<>>

ContentCreateChildBrowsingContext(parentID) ==
    /\ freeNavIDs # {}
    /\ LET nID == CHOOSE x \in freeNavIDs : TRUE
       IN
       /\ navigables' = navigables @@
              (nID :> [ parent               |-> parentID
                      , creation             |-> "content"
                      , doc_status           |-> "loaded"
                      , before_unload_status |-> {}
                      , nav_status           |-> "InitiallyFinalized"
                      , ongoing_nav_id       |-> NONE ])
       /\ freeNavIDs' = freeNavIDs \ {nID}
    /\ UNCHANGED <<navigations, freeNkIDs, navigationStartQueue>>

ContentCreateTopLevelBrowsingContext ==
    /\ freeNavIDs # {}
    /\ LET nID == CHOOSE x \in freeNavIDs : TRUE
       IN
       /\ navigables' = navigables @@
              (nID :> [ parent               |-> NONE
                      , creation             |-> "content"
                      , doc_status           |-> "loaded"
                      , before_unload_status |-> {}
                      , nav_status           |-> "InitiallyFinalized"
                      , ongoing_nav_id       |-> NONE ])
       /\ freeNavIDs' = freeNavIDs \ {nID}
    /\ UNCHANGED <<navigations, freeNkIDs, navigationStartQueue>>

CreateBrowsingContext(nID) ==
    /\ nID \in ActiveNavigables
    /\ navigables[nID].creation = "content"
    /\ navigables' = [navigables EXCEPT ![nID].creation = "created"]
    /\ UNCHANGED <<navigations, freeNavIDs, freeNkIDs, navigationStartQueue>>

StartBrowsingContextCreation ==
    /\ freeNavIDs # {}
    /\ LET nID == CHOOSE x \in freeNavIDs : TRUE
       IN
       /\ navigables' = navigables @@
              (nID :> [ parent               |-> NONE
                      , creation             |-> "user-agent"
                      , doc_status           |-> "loaded"
                      , before_unload_status |-> {}
                      , nav_status           |-> "InitiallyFinalized"
                      , ongoing_nav_id       |-> NONE ])
       /\ freeNavIDs' = freeNavIDs \ {nID}
    /\ UNCHANGED <<navigations, freeNkIDs, navigationStartQueue>>

CreateBrowsingContextDocument(nID) ==
    /\ nID \in ActiveNavigables
    /\ navigables[nID].creation = "user-agent"
    /\ navigables' = [navigables EXCEPT ![nID].creation = "created"]
    /\ UNCHANGED <<navigations, freeNavIDs, freeNkIDs, navigationStartQueue>>

\* A child navigable is destroyed (destroy a child navigable): it and its
\* descendants leave the user agent's navigable set, so they are no longer part
\* of any later navigation's affected set. Their documents were destroyed with
\* them, so no beforeunload check can target any of them.
RemoveNavigable(nID) ==
    /\ nID \in ActiveNavigables
    /\ LET removed == {nID} \cup Descendants(nID)
       IN
       /\ \A n \in removed, nk \in ActiveNavigations :
              <<"Queued", nk>> \notin navigables[n].before_unload_status
       /\ navigables' = [n \in ActiveNavigables \ removed |-> navigables[n]]
       /\ freeNavIDs' = freeNavIDs \cup removed
    /\ UNCHANGED <<navigations, freeNkIDs, navigationStartQueue>>

CreateNavigation(navableID) ==
    /\ freeNkIDs # {}
    /\ navableID \in ActiveNavigables
    /\ navigables[navableID].creation \in {"user-agent", "created"}
    /\ LET nk == CHOOSE x \in freeNkIDs : TRUE
       IN
       /\ navigations' = navigations @@
              (nk :> [ navigable |-> navableID
                      , status    |-> "started"
                      , affected  |-> {} ])
       /\ freeNkIDs' = freeNkIDs \ {nk}
       /\ navigationStartQueue' = Append(navigationStartQueue, nk)
    /\ UNCHANGED <<navigables, freeNavIDs>>

StartNavigating(nk) ==
    /\ LET nav       == navigations[nk]
           navableID == nav.navigable
           affected  == {navableID} \cup Descendants(navableID)
       IN
       /\ nav.status = "started"
       /\ navableID \in ActiveNavigables
       /\ Len(navigationStartQueue) > 0
       /\ Head(navigationStartQueue) = nk
       /\ navigations' = [navigations EXCEPT ![nk].affected = affected]
       /\ navigables' =
              [n \in ActiveNavigables |->
                  IF n \in affected
                  THEN [ navigables[n] EXCEPT
                         !.before_unload_status =
                             @ \cup {<<"Queued", nk>>},
                         !.nav_status     = "WaitingForUnload",
                         !.ongoing_nav_id =
                             IF n = navableID THEN nk
                             ELSE navigables[n].ongoing_nav_id ]
                  ELSE navigables[n]]
    /\ navigationStartQueue' = Tail(navigationStartQueue)
    /\ UNCHANGED <<freeNavIDs, freeNkIDs>>

RunBeforeUnload(navableID, nk, outcome) ==
    /\ <<"Queued", nk>> \in navigables[navableID].before_unload_status
    /\ navigables' =
           [navigables EXCEPT
               ![navableID].before_unload_status =
                   (@ \ {<<"Queued", nk>>}) \cup {<<outcome, nk>>}]
    /\ UNCHANGED <<navigations, freeNavIDs, freeNkIDs, navigationStartQueue>>

AllResolved(navableSet, nk) ==
    \A n \in navableSet \cap ActiveNavigables :
        \/ <<"Approved", nk>> \in navigables[n].before_unload_status
        \/ <<"Aborted",  nk>> \in navigables[n].before_unload_status

AnyAborted(navableSet, nk) ==
    \E n \in navableSet \cap ActiveNavigables :
        <<"Aborted", nk>> \in navigables[n].before_unload_status

ContinueNavigation(nk) ==
    /\ LET nav       == navigations[nk]
           navableID == nav.navigable
           affected  == nav.affected
       IN
       /\ nav.status = "started"
       /\ navableID \in ActiveNavigables
       /\ affected # {}
       /\ AllResolved(affected, nk)
       /\ LET newStatus ==
                  IF AnyAborted(affected, nk) THEN "aborted"
                  ELSE "finalized"
          IN
          /\ navigations' =
                 [navigations EXCEPT ![nk].status = newStatus]
          /\ navigables'  =
                 [n \in ActiveNavigables |->
                     IF n \in affected
                     THEN [ navigables[n] EXCEPT
                            !.nav_status     = "Finalized",
                            !.ongoing_nav_id =
                                IF n = navableID THEN NONE
                                ELSE navigables[n].ongoing_nav_id ]
                     ELSE navigables[n]]
    /\ UNCHANGED <<freeNavIDs, freeNkIDs, navigationStartQueue>>

Done ==
    /\ \A nk \in ActiveNavigations :
           navigations[nk].status \in {"finalized", "aborted"}
    /\ UNCHANGED vars

Next ==
    \/ \E parentID  \in ActiveNavigables : ContentCreateChildBrowsingContext(parentID)
    \/ ContentCreateTopLevelBrowsingContext
    \/ \E nID       \in ActiveNavigables             : CreateBrowsingContext(nID)
    \/ StartBrowsingContextCreation
    \/ \E nID       \in ActiveNavigables             : CreateBrowsingContextDocument(nID)
    \/ \E navableID \in ActiveNavigables             : CreateNavigation(navableID)
    \/ \E nID       \in ActiveNavigables             : RemoveNavigable(nID)
    \/ \E nk        \in ActiveNavigations            : StartNavigating(nk)
    \/ \E navableID \in ActiveNavigables,
          nk        \in NkIDs,
          outcome   \in {"Approved", "Aborted"}      : RunBeforeUnload(navableID, nk, outcome)
    \/ \E nk        \in ActiveNavigations            : ContinueNavigation(nk)
    \/ Done

Spec == Init /\ [][Next]_vars

FinalizedImpliesAllApproved ==
    \A nk \in ActiveNavigations :
        navigations[nk].status = "finalized" =>
            LET affected      == navigations[nk].affected
                participating == {n \in affected \cap ActiveNavigables :
                                    \E s \in BeforeUnloadState :
                                        <<s, nk>> \in navigables[n].before_unload_status}
            IN
            \A n \in participating :
                <<"Approved", nk>> \in navigables[n].before_unload_status

=============================================================================