---------------------- MODULE BrowsingContextCreation ----------------------
\* Creating a browsing context takes two steps, and a navigable is only navigated once its user-agent side exists.
EXTENDS Naturals, FiniteSets, TLC

CONSTANTS
    NavIDs,
    NkIDs

Symmetry == Permutations(NavIDs) \cup Permutations(NkIDs)

VARIABLES
    contentDocuments,
    userAgentContexts,
    navigations,
    freeNavIDs,
    freeNkIDs

vars == <<contentDocuments, userAgentContexts, navigations, freeNavIDs, freeNkIDs>>

ActiveContentDocuments == DOMAIN contentDocuments
ActiveUserAgentContexts == DOMAIN userAgentContexts

TypeOK ==
    /\ \A n \in ActiveContentDocuments : contentDocuments[n] = "created"
    /\ \A n \in ActiveUserAgentContexts : userAgentContexts[n] = "created"
    /\ \A nk \in DOMAIN navigations : navigations[nk] \in ActiveUserAgentContexts
    /\ freeNavIDs \subseteq NavIDs
    /\ freeNkIDs \subseteq NkIDs

Init ==
    /\ contentDocuments = [x \in {} |-> 0]
    /\ userAgentContexts = [x \in {} |-> 0]
    /\ navigations = [x \in {} |-> 0]
    /\ freeNavIDs = NavIDs
    /\ freeNkIDs = NkIDs

ContentCreateBrowsingContext ==
    /\ freeNavIDs # {}
    /\ LET nID == CHOOSE x \in freeNavIDs : TRUE
       IN
       /\ contentDocuments' = contentDocuments @@ (nID :> "created")
       /\ freeNavIDs' = freeNavIDs \ {nID}
    /\ UNCHANGED <<userAgentContexts, navigations, freeNkIDs>>

CreateBrowsingContext(nID) ==
    /\ nID \in ActiveContentDocuments
    /\ nID \notin ActiveUserAgentContexts
    /\ userAgentContexts' = userAgentContexts @@ (nID :> "created")
    /\ UNCHANGED <<contentDocuments, navigations, freeNavIDs, freeNkIDs>>

StartBrowsingContextCreation ==
    /\ freeNavIDs # {}
    /\ LET nID == CHOOSE x \in freeNavIDs : TRUE
       IN
       /\ userAgentContexts' = userAgentContexts @@ (nID :> "created")
       /\ freeNavIDs' = freeNavIDs \ {nID}
    /\ UNCHANGED <<contentDocuments, navigations, freeNkIDs>>

CreateBrowsingContextDocument(nID) ==
    /\ nID \in ActiveUserAgentContexts
    /\ nID \notin ActiveContentDocuments
    /\ contentDocuments' = contentDocuments @@ (nID :> "created")
    /\ UNCHANGED <<userAgentContexts, navigations, freeNavIDs, freeNkIDs>>

CreateNavigation(nID) ==
    /\ freeNkIDs # {}
    /\ nID \in ActiveUserAgentContexts
    /\ LET nk == CHOOSE x \in freeNkIDs : TRUE
       IN
       /\ navigations' = navigations @@ (nk :> nID)
       /\ freeNkIDs' = freeNkIDs \ {nk}
    /\ UNCHANGED <<contentDocuments, userAgentContexts, freeNavIDs>>

Done ==
    /\ \A n \in NavIDs : (n \in ActiveContentDocuments) = (n \in ActiveUserAgentContexts)
    /\ UNCHANGED vars

Next ==
    \/ ContentCreateBrowsingContext
    \/ \E nID \in NavIDs : CreateBrowsingContext(nID)
    \/ StartBrowsingContextCreation
    \/ \E nID \in ActiveUserAgentContexts : CreateBrowsingContextDocument(nID)
    \/ \E nID \in ActiveUserAgentContexts : CreateNavigation(nID)
    \/ Done

Spec == Init /\ [][Next]_vars

NavigationTargetsCreatedBrowsingContext ==
    \A nk \in DOMAIN navigations :
        navigations[nk] \in ActiveUserAgentContexts

=============================================================================
