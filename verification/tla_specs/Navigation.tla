---------------------------- MODULE Navigation ----------------------------
EXTENDS Naturals, FiniteSets, TLC, Sequences

CONSTANTS
    NavIDs,
    NkIDs,
    GroupIDs,
    ClusterIDs,
    SiteIDs,
    OriginIDs,
    DocIDs,
    HolderIDs,
    ScriptIDs,
    NONE

BeforeUnloadState  == {"Queued", "Approved", "Aborted"}
DocPhases          == {"none", "parsing", "interactive", "complete"}
SpinKinds          == {"ExecuteDeferredScripts", "AsyncScripts", "LoadEventDelays"}
DelayKinds         == {"Script", "StyleSheet", "Image"}
NavigationStatus   == {"started", "finalized", "aborted"}
NavigableCreation  == {"content", "user-agent", "created"}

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
    documents

vars == <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
          nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
          cluster_group, documents>>

DefaultDocument ==
    [ phase                   |-> "none"
    , navigable               |-> NONE
    , navigation              |-> NONE
    , scripts                 |-> <<>>
    , asyncScripts            |-> {}
    , listed                  |-> <<>>
    , executed                |-> <<>>
    , styleSheets             |-> {}
    , delays                  |-> {}
    , spins                   |-> {}
    , domContentLoaded        |-> FALSE
    , asyncScriptsStarted     |-> FALSE
    , loadEventDelaysStarted  |-> FALSE ]

ActiveNavigables  == DOMAIN navigables
ActiveNavigations == DOMAIN navigations

Children(nID) ==
    {n \in ActiveNavigables : navigables[n].parent = nID}

RECURSIVE Descendants(_)
Descendants(nID) ==
    LET kids == Children(nID)
    IN  kids \cup UNION {Descendants(k) : k \in kids}

\* A group is unused when it holds no top-level browsing context and no agent
\* cluster; a cluster is unused when no site key names it.
FreeGroup(g) ==
    group_contexts[g] = {} /\ \A s \in SiteIDs : group_cluster[g][s] = NONE
FreeCluster(c) ==
    cluster_site[c] = NONE

TypeOK ==
    /\ \A n \in ActiveNavigables :
        /\ navigables[n].parent \in (ActiveNavigables \cup {NONE})
        /\ navigables[n].creation \in NavigableCreation
        /\ navigables[n].doc_status \in {"loaded", "unloaded"}
        /\ navigables[n].before_unload_status \subseteq (BeforeUnloadState \X NkIDs)
        /\ navigables[n].ongoing_nav_id \in (NkIDs \cup {NONE})
        /\ navigables[n].origin \in OriginIDs
        /\ navigables[n].site \in SiteIDs
        /\ navigables[n].cluster \in (ClusterIDs \cup {NONE})
    /\ \A nk \in ActiveNavigations :
        /\ navigations[nk].navigable \in NavIDs
        /\ navigations[nk].status \in NavigationStatus
        /\ navigations[nk].affected \subseteq NavIDs
    /\ freeNavIDs \subseteq NavIDs
    /\ freeNkIDs  \subseteq NkIDs
    /\ \A i \in 1..Len(navigationStartQueue) :
           navigationStartQueue[i] \in ActiveNavigations
    /\ nav_group \in [NavIDs -> GroupIDs \cup {NONE}]
    /\ nav_opener \in [NavIDs -> (NavIDs \cup {NONE})]
    /\ group_contexts \in [GroupIDs -> SUBSET NavIDs]
    /\ group_cluster \in [GroupIDs -> [SiteIDs -> ClusterIDs \cup {NONE}]]
    /\ cluster_site \in [ClusterIDs -> SiteIDs \cup {NONE}]
    /\ cluster_group \in [ClusterIDs -> GroupIDs \cup {NONE}]
    /\ \A d \in DocIDs :
        /\ documents[d].phase \in DocPhases
        /\ documents[d].navigable \in (NavIDs \cup {NONE})
        /\ documents[d].navigation \in (NkIDs \cup {NONE})
        /\ documents[d].scripts \in Seq([id : ScriptIDs, ready : BOOLEAN])
        /\ documents[d].asyncScripts \subseteq ScriptIDs
        /\ documents[d].listed \in Seq(ScriptIDs)
        /\ documents[d].executed \in Seq([id : ScriptIDs, ready : BOOLEAN])
        /\ documents[d].styleSheets \subseteq HolderIDs
        /\ documents[d].delays \subseteq (DelayKinds \X HolderIDs)
        /\ documents[d].spins \subseteq SpinKinds
        /\ documents[d].domContentLoaded \in BOOLEAN
        /\ documents[d].asyncScriptsStarted \in BOOLEAN
        /\ documents[d].loadEventDelaysStarted \in BOOLEAN

Init ==
    /\ navigables  = [x \in {} |-> 0]
    /\ navigations = [x \in {} |-> 0]
    /\ freeNavIDs  = NavIDs
    /\ freeNkIDs   = NkIDs
    /\ navigationStartQueue = <<>>
    /\ nav_group = [n \in NavIDs |-> NONE]
    /\ nav_opener = [n \in NavIDs |-> NONE]
    /\ group_contexts = [g \in GroupIDs |-> {}]
    /\ group_cluster = [g \in GroupIDs |-> [s \in SiteIDs |-> NONE]]
    /\ cluster_site = [c \in ClusterIDs |-> NONE]
    /\ cluster_group = [c \in ClusterIDs |-> NONE]
    /\ documents = [d \in DocIDs |-> DefaultDocument]

\* Content creates the initial about:blank document of a child navigable in
\* this process (the origin is the creator's, so the agent cluster is the
\* creator's).  The user agent resolves and records the agent next.
\* <https://html.spec.whatwg.org/#create-a-new-child-navigable>
\* Step 3 runs the content half of <https://html.spec.whatwg.org/#creating-a-new-browsing-context>.
ContentCreateChildNavigable(nID, parentID, origin, site) ==
    /\ nID \in freeNavIDs
    /\ parentID \in ActiveNavigables
    /\ nav_group[parentID] # NONE
    /\ navigables[parentID].cluster # NONE
    /\ origin = navigables[parentID].origin
    /\ site = navigables[parentID].site
    /\ LET record == [ parent               |-> parentID
                     , creation             |-> "content"
                     , doc_status           |-> "loaded"
                     , before_unload_status |-> {}
                     , ongoing_nav_id       |-> NONE
                     , origin               |-> origin
                     , site                 |-> site
                     , cluster              |-> NONE ]
       IN
       /\ navigables' = navigables @@ (nID :> record)
       /\ nav_group' = [nav_group EXCEPT ![nID] = nav_group[parentID]]
       /\ nav_opener' = [nav_opener EXCEPT ![nID] = NONE]
       /\ freeNavIDs' = freeNavIDs \ {nID}
    /\ UNCHANGED <<navigations, freeNkIDs, navigationStartQueue, group_contexts,
                   group_cluster, cluster_site, cluster_group, documents>>

\* Content creates a top-level browsing context's initial about:blank document
\* in this process: an auxiliary one (opener non-null, in the opener's group)
\* or one whose agent the user agent creates (no opener, a new group).
\* <https://html.spec.whatwg.org/#creating-a-new-auxiliary-browsing-context>
\* Step 4 runs the content half of <https://html.spec.whatwg.org/#creating-a-new-browsing-context>.
ContentCreateTopLevelNavigable(nID, openerID, origin, site) ==
    /\ nID \in freeNavIDs
    /\ openerID \in (ActiveNavigables \cup {NONE})
    /\ IF openerID = NONE THEN TRUE
       ELSE /\ nav_group[openerID] # NONE
            /\ navigables[openerID].cluster # NONE
            /\ origin = navigables[openerID].origin
            /\ site = navigables[openerID].site
    /\ LET record == [ parent               |-> NONE
                     , creation             |-> "content"
                     , doc_status           |-> "loaded"
                     , before_unload_status |-> {}
                     , ongoing_nav_id       |-> NONE
                     , origin               |-> origin
                     , site                 |-> site
                     , cluster              |-> NONE ]
       IN
       /\ navigables' = navigables @@ (nID :> record)
       /\ nav_group' = [nav_group EXCEPT ![nID] =
              IF openerID = NONE THEN NONE ELSE nav_group[openerID]]
       /\ nav_opener' = [nav_opener EXCEPT ![nID] = openerID]
       /\ freeNavIDs' = freeNavIDs \ {nID}
    /\ UNCHANGED <<navigations, freeNkIDs, navigationStartQueue, group_contexts,
                   group_cluster, cluster_site, cluster_group, documents>>

\* The user agent creates a top-level browsing context and document itself: a
\* new group, the agent cluster for the origin, the browsing context set and
\* the document, all in the one synchronous path
\* (`create_a_new_browsing_context_group_and_document` plus the creation call).
\* <https://html.spec.whatwg.org/#creating-a-new-browsing-context-group-and-document>
UserAgentCreateNavigable(nID, group, cluster, origin, site) ==
    /\ nID \in freeNavIDs
    /\ group \in GroupIDs
    /\ cluster \in ClusterIDs
    /\ FreeGroup(group)
    /\ FreeCluster(cluster)
    /\ LET record == [ parent               |-> NONE
                     , creation             |-> "user-agent"
                     , doc_status           |-> "loaded"
                     , before_unload_status |-> {}
                     , ongoing_nav_id       |-> NONE
                     , origin               |-> origin
                     , site                 |-> site
                     , cluster              |-> cluster ]
       IN
       /\ navigables' = navigables @@ (nID :> record)
       /\ nav_group' = [nav_group EXCEPT ![nID] = group]
       /\ nav_opener' = [nav_opener EXCEPT ![nID] = NONE]
       /\ freeNavIDs' = freeNavIDs \ {nID}
       /\ group_contexts' = [group_contexts EXCEPT ![group] = {nID}]
       /\ group_cluster' = [group_cluster EXCEPT ![group][site] = cluster]
       /\ cluster_site' = [cluster_site EXCEPT ![cluster] = site]
       /\ cluster_group' = [cluster_group EXCEPT ![cluster] = group]
    /\ UNCHANGED <<navigations, freeNkIDs, navigationStartQueue, documents>>

\* The user agent completes a content-initiated creation: it resolves the
\* agent cluster for the navigable's origin in its group (the group's cluster
\* map, keyed by site), appends a top-level browsing context to the group and
\* records the document's agent.
\* <https://html.spec.whatwg.org/#creating-a-new-browsing-context>
\* Steps 1, 9 and 23 run in the user agent.
UserAgentCompleteNavigableCreation(nID, group, cluster) ==
    /\ nID \in ActiveNavigables
    /\ navigables[nID].creation = "content"
    /\ group = nav_group[nID]
    /\ cluster \in ClusterIDs
    /\ \/ group_cluster[group][navigables[nID].site] = cluster
       \/ /\ group_cluster[group][navigables[nID].site] = NONE
          /\ FreeCluster(cluster)
    /\ navigables' = [navigables EXCEPT ![nID].creation = "created",
                                        ![nID].cluster = cluster]
    /\ group_cluster' = [group_cluster EXCEPT
                            ![group][navigables[nID].site] = cluster]
    /\ cluster_site' = [cluster_site EXCEPT
                            ![cluster] = navigables[nID].site]
    /\ cluster_group' = [cluster_group EXCEPT ![cluster] = group]
    /\ group_contexts' = [group_contexts EXCEPT
                            ![group] = IF navigables[nID].parent = NONE
                                       THEN @ \cup {nID} ELSE @]
    /\ UNCHANGED <<navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, documents>>

\* <https://html.spec.whatwg.org/#attempt-to-populate-the-history-entry's-document>
\* One step: obtain a browsing context to use for the navigation response
\* (<https://html.spec.whatwg.org/#obtain-browsing-context-navigation>), run the
\* document-owning steps of <https://html.spec.whatwg.org/#initialise-the-document-object>
\* (step 10 reuses the initial about:blank document's Window, step 11.4 obtains
\* a similar-origin window agent), and dispatch the load.
AttemptToPopulateTheHistoryEntrysDocument(nk, nID, doc, group, cluster, origin, site) ==
    /\ nk \in ActiveNavigations
    /\ navigations[nk].navigable = nID
    /\ navigations[nk].status = "started"
    /\ nID \in ActiveNavigables
    /\ navigables[nID].ongoing_nav_id = nk
    /\ doc \in DocIDs
    /\ documents[doc].phase = "none"
    /\ cluster \in ClusterIDs
    /\ \/ \* Step 9.2: the navigable keeps its browsing context and its group.
          /\ group = nav_group[nID]
          /\ UNCHANGED <<nav_group, group_contexts, nav_opener>>
          /\ \/ /\ cluster = navigables[nID].cluster
                /\ cluster_site[cluster] = site
                /\ UNCHANGED <<group_cluster, cluster_site, cluster_group>>
             \/ /\ \/ group_cluster[group][site] = cluster
                   \/ /\ group_cluster[group][site] = NONE
                      /\ FreeCluster(cluster)
                /\ group_cluster' = [group_cluster EXCEPT ![group][site] = cluster]
                /\ cluster_site' = [cluster_site EXCEPT ![cluster] = site]
                /\ cluster_group' = [cluster_group EXCEPT ![cluster] = group]
       \/ \* Step 10: the response needs a browsing context group switch, so a
          \* new top-level browsing context and document are created in a new
          \* group and agent cluster.
          /\ navigables[nID].parent = NONE
          /\ group # nav_group[nID]
          /\ FreeGroup(group)
          /\ FreeCluster(cluster)
          /\ nav_group' = [nav_group EXCEPT ![nID] = group]
          /\ \* The traversable that opened the navigable stays in the old group,
             \* so an auxiliary browsing context it opened loses its opener.
             nav_opener' = [n \in NavIDs |->
                 IF n = nID \/ nav_opener[n] = nID THEN NONE ELSE nav_opener[n]]
          /\ group_contexts' = [g \in GroupIDs |->
                 IF g = group THEN {nID} ELSE group_contexts[g] \ {nID}]
          /\ group_cluster' = [group_cluster EXCEPT ![group][site] = cluster]
          /\ cluster_site' = [cluster_site EXCEPT ![cluster] = site]
          /\ cluster_group' = [cluster_group EXCEPT ![cluster] = group]
    /\ navigables' = [navigables EXCEPT
                         ![nID].origin = origin,
                         ![nID].site = site,
                         ![nID].cluster = cluster]
    /\ documents' = [documents EXCEPT ![doc] =
           [ phase                   |-> "parsing"
           , navigable               |-> nID
           , navigation              |-> nk
           , scripts                 |-> <<>>
           , asyncScripts            |-> {}
           , listed                  |-> <<>>
           , executed                |-> <<>>
           , styleSheets             |-> {}
           , delays                  |-> {}
           , spins                   |-> {}
           , domContentLoaded        |-> FALSE
           , asyncScriptsStarted     |-> FALSE
           , loadEventDelaysStarted  |-> FALSE ]]
    /\ UNCHANGED <<navigations, freeNavIDs, freeNkIDs, navigationStartQueue>>

\* A child navigable is destroyed (destroy a child navigable): it and its
\* descendants leave the user agent's navigable set.  A top-level browsing
\* context that leaves the browsing context set empties its group, which the
\* user agent removes with its clusters.
\* <https://html.spec.whatwg.org/#destroy-a-child-navigable>
DestroyChildNavigable(nID) ==
    /\ nID \in ActiveNavigables
    /\ LET removed == {nID} \cup Descendants(nID)
       IN
       /\ \A n \in removed, nk \in ActiveNavigations :
              <<"Queued", nk>> \notin navigables[n].before_unload_status
       /\ navigables' = [n \in ActiveNavigables \ removed |-> navigables[n]]
       /\ freeNavIDs' = freeNavIDs \cup removed
       /\ nav_group' = [n \in NavIDs |->
              IF n \in removed THEN NONE ELSE nav_group[n]]
       /\ nav_opener' = [n \in NavIDs |->
              IF n \in removed \/ nav_opener[n] \in removed THEN NONE
              ELSE nav_opener[n]]
       /\ group_contexts' = [g \in GroupIDs |->
              group_contexts[g] \ removed]
    /\ UNCHANGED <<navigations, freeNkIDs, navigationStartQueue, group_cluster,
                   cluster_site, cluster_group, documents>>

\* <https://html.spec.whatwg.org/#navigate>
\* Step 7 creates the navigation id; the navigable must already have its
\* document (the user agent's or the content process's creation step ran).
Navigate(navableID) ==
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
    /\ UNCHANGED <<navigables, freeNavIDs, nav_group, nav_opener, group_contexts,
                   group_cluster, cluster_site, cluster_group, documents>>

\* <https://html.spec.whatwg.org/#navigate>
\* Step 21 sets the ongoing navigation; the navigable's inclusive descendants
\* then wait for their "steps to fire beforeunload".
SetOngoingNavigation(nk) ==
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
                         !.ongoing_nav_id =
                             IF n = navableID THEN nk
                             ELSE navigables[n].ongoing_nav_id ]
                  ELSE navigables[n]]
    /\ navigationStartQueue' = Tail(navigationStartQueue)
    /\ UNCHANGED <<freeNavIDs, freeNkIDs, nav_group, nav_opener, group_contexts,
                   group_cluster, cluster_site, cluster_group, documents>>

\* <https://html.spec.whatwg.org/#steps-to-fire-beforeunload>
StepsToFireBeforeUnload(navableID, nk, outcome) ==
    /\ <<"Queued", nk>> \in navigables[navableID].before_unload_status
    /\ navigables' =
           [navigables EXCEPT
               ![navableID].before_unload_status =
                   (@ \ {<<"Queued", nk>>}) \cup {<<outcome, nk>>}]
    /\ UNCHANGED <<navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster,
                   cluster_site, cluster_group, documents>>

AllResolved(navableSet, nk) ==
    \A n \in navableSet \cap ActiveNavigables :
        \/ <<"Approved", nk>> \in navigables[n].before_unload_status
        \/ <<"Aborted",  nk>> \in navigables[n].before_unload_status

AnyAborted(navableSet, nk) ==
    \E n \in navableSet \cap ActiveNavigables :
        <<"Aborted", nk>> \in navigables[n].before_unload_status

\* <https://html.spec.whatwg.org/#checking-if-unloading-is-canceled>
\* The check resolves all queued beforeunload outcomes: step 25.2 of
\* <https://html.spec.whatwg.org/#navigate> continues unless it aborts or the
\* ongoing navigation changed.
CheckIfUnloadingIsCanceled(nk) ==
    /\ LET nav       == navigations[nk]
           navableID == nav.navigable
           affected  == nav.affected
       IN
       /\ nav.status = "started"
       /\ navableID \in ActiveNavigables
       /\ affected # {}
       /\ AllResolved(affected, nk)
       /\ LET newStatus ==
                  IF AnyAborted(affected, nk)
                     \/ navigables[navableID].ongoing_nav_id # nk
                  THEN "aborted"
                  ELSE "finalized"
          IN
          /\ navigations' =
                 [navigations EXCEPT ![nk].status = newStatus]
          /\ navigables'  =
                 [n \in ActiveNavigables |->
                     IF n \in affected
                     THEN [ navigables[n] EXCEPT
                            !.ongoing_nav_id =
                                IF n = navableID
                                   /\ navigables[n].ongoing_nav_id = nk
                                THEN NONE
                                ELSE navigables[n].ongoing_nav_id ]
                     ELSE navigables[n]]
    /\ UNCHANGED <<freeNavIDs, freeNkIDs, navigationStartQueue, nav_group,
                   nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group, documents>>

\* <https://html.spec.whatwg.org/#navigate>
\* Step 25.2 and step 5.1 of
\* <https://html.spec.whatwg.org/#populating-a-session-history-entry> abort a
\* navigation whose navigable's ongoing navigation changed.
AbandonNavigation(nk) ==
    /\ LET nav == navigations[nk]
       IN
       /\ nav.status = "started"
       /\ nav.navigable \in ActiveNavigables
       /\ nav.affected # {}
       /\ AllResolved(nav.affected, nk)
       /\ navigables[nav.navigable].ongoing_nav_id # nk
    /\ navigations' = [navigations EXCEPT ![nk].status = "aborted"]
    /\ UNCHANGED <<navigables, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster,
                   cluster_site, cluster_group, documents>>

Done ==
    /\ \A nk \in ActiveNavigations :
           navigations[nk].status \in {"finalized", "aborted"}
    /\ UNCHANGED vars

\* <https://html.spec.whatwg.org/#prepare-the-script-element>
DeferredScriptListed(doc, script) ==
    /\ doc \in DocIDs
    /\ documents[doc].phase = "parsing"
    /\ \A index \in 1..Len(documents[doc].listed) :
           documents[doc].listed[index] # script
    /\ documents' = [documents EXCEPT
           ![doc].scripts = Append(documents[doc].scripts, [id |-> script, ready |-> FALSE]),
           ![doc].listed  = Append(documents[doc].listed, script)]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* The script's ready to be parser-executed flag is set.
\* <https://html.spec.whatwg.org/#ready-to-be-parser-executed>
ScriptReady(doc, script) ==
    /\ doc \in DocIDs
    /\ \E index \in 1..Len(documents[doc].scripts) :
           /\ documents[doc].scripts[index].id = script
           /\ ~documents[doc].scripts[index].ready
           /\ documents' = [documents EXCEPT ![doc].scripts =
                  [position \in 1..Len(documents[doc].scripts) |->
                       IF position = index
                       THEN [documents[doc].scripts[position] EXCEPT !.ready = TRUE]
                       ELSE documents[doc].scripts[position]]]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* The script's src script joined the document's set of scripts that will
\* execute as soon as possible (it was parsed with the async attribute).
\* <https://html.spec.whatwg.org/#set-of-scripts-that-will-execute-as-soon-as-possible>
AsyncScriptListed(doc, script) ==
    /\ doc \in DocIDs
    /\ documents[doc].phase = "parsing"
    /\ script \notin documents[doc].asyncScripts
    /\ documents' = [documents EXCEPT
           ![doc].asyncScripts = documents[doc].asyncScripts \cup {script}]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* The script's fetch settled and, once no earlier parser-blocking script was
\* left, it executed and left the set.
\* <https://html.spec.whatwg.org/#set-of-scripts-that-will-execute-as-soon-as-possible>
AsyncScriptExecuted(doc, script) ==
    /\ doc \in DocIDs
    /\ script \in documents[doc].asyncScripts
    /\ documents' = [documents EXCEPT
           ![doc].asyncScripts = documents[doc].asyncScripts \ {script}]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
StyleSheetBlocking(doc, sheet) ==
    /\ doc \in DocIDs
    /\ documents[doc].phase = "parsing"
    /\ sheet \in HolderIDs
    /\ sheet \notin documents[doc].styleSheets
    /\ documents' = [documents EXCEPT
           ![doc].styleSheets = documents[doc].styleSheets \cup {sheet},
           ![doc].delays = documents[doc].delays \cup {<<"StyleSheet", sheet>>}]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#has-a-style-sheet-that-is-blocking-scripts>
StyleSheetSettled(doc, sheet) ==
    /\ doc \in DocIDs
    /\ sheet \in documents[doc].styleSheets
    /\ documents' = [documents EXCEPT
           ![doc].styleSheets = documents[doc].styleSheets \ {sheet}]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#delay-the-load-event>
DelayTheLoadEvent(doc, kind, holder) ==
    /\ doc \in DocIDs
    /\ documents[doc].phase = "parsing"
    /\ kind \in DelayKinds
    /\ holder \in HolderIDs
    /\ <<kind, holder>> \notin documents[doc].delays
    /\ documents' = [documents EXCEPT
           ![doc].delays = documents[doc].delays \cup {<<kind, holder>>}]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#delay-the-load-event>
ReleaseLoadEventDelay(doc, holder) ==
    /\ doc \in DocIDs
    /\ \E entry \in documents[doc].delays : entry[2] = holder
    /\ documents' = [documents EXCEPT
           ![doc].delays = {entry \in documents[doc].delays : entry[2] # holder}]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#the-end>
StopParsing(doc) ==
    /\ doc \in DocIDs
    /\ documents[doc].phase = "parsing"
    /\ documents' = [documents EXCEPT ![doc].phase = "interactive"]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* The condition a spin waits for.
\* <https://html.spec.whatwg.org/#spin-the-event-loop>
SpinGoalHolds(doc, kind) ==
    CASE kind = "ExecuteDeferredScripts" ->
             /\ Len(documents[doc].scripts) > 0
             /\ documents[doc].scripts[1].ready
             /\ documents[doc].styleSheets = {}
      [] kind = "AsyncScripts" -> documents[doc].asyncScripts = {}
      [] OTHER -> documents[doc].delays = {}

\* <https://html.spec.whatwg.org/#spin-the-event-loop>
SpinStarted(doc, kind) ==
    /\ doc \in DocIDs
    /\ documents[doc].phase = "interactive"
    /\ kind \in SpinKinds
    /\ kind \notin documents[doc].spins
    /\ CASE kind = "ExecuteDeferredScripts" ->
             Len(documents[doc].scripts) > 0
      [] kind = "AsyncScripts" ->
             /\ documents[doc].scripts = <<>>
             /\ ~documents[doc].asyncScriptsStarted
      [] OTHER ->
             /\ documents[doc].domContentLoaded
             /\ ~documents[doc].loadEventDelaysStarted
             /\ "AsyncScripts" \notin documents[doc].spins
    /\ documents' = [documents EXCEPT
           ![doc].spins = documents[doc].spins \cup {kind},
           ![doc].asyncScriptsStarted = documents[doc].asyncScriptsStarted \/ kind = "AsyncScripts",
           ![doc].loadEventDelaysStarted = documents[doc].loadEventDelaysStarted \/ kind = "LoadEventDelays"]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#spin-the-event-loop>
SpinResumed(doc, kind) ==
    /\ doc \in DocIDs
    /\ kind \in documents[doc].spins
    /\ SpinGoalHolds(doc, kind)
    /\ documents' = [documents EXCEPT
           ![doc].spins = documents[doc].spins \ {kind}]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#execute-the-deferred-scripts>
ExecuteDeferredScript(doc, script) ==
    /\ doc \in DocIDs
    /\ documents[doc].phase = "interactive"
    /\ "ExecuteDeferredScripts" \notin documents[doc].spins
    /\ Len(documents[doc].scripts) > 0
    /\ documents[doc].scripts[1].id = script
    /\ documents[doc].scripts[1].ready
    /\ documents[doc].styleSheets = {}
    /\ documents' = [documents EXCEPT
           ![doc].scripts = Tail(documents[doc].scripts),
           ![doc].executed = Append(documents[doc].executed, documents[doc].scripts[1])]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#the-end>
FireDomContentLoaded(doc) ==
    /\ doc \in DocIDs
    /\ documents[doc].phase = "interactive"
    /\ documents[doc].scripts = <<>>
    /\ ~documents[doc].domContentLoaded
    /\ documents' = [documents EXCEPT ![doc].domContentLoaded = TRUE]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#the-end>
FireLoad(doc) ==
    /\ doc \in DocIDs
    /\ documents[doc].phase = "interactive"
    /\ documents[doc].domContentLoaded
    /\ documents[doc].spins = {}
    /\ documents[doc].delays = {}
    /\ documents' = [documents EXCEPT ![doc].phase = "complete"]
    /\ UNCHANGED <<navigables, navigations, freeNavIDs, freeNkIDs, navigationStartQueue,
                   nav_group, nav_opener, group_contexts, group_cluster, cluster_site,
                   cluster_group>>

\* <https://html.spec.whatwg.org/#finalize-a-cross-document-navigation>
\* The user agent finalizes after the content process reported the load
\* ("the end" step 11).
FinalizeCrossDocumentNavigation(nk, doc) ==
    /\ documents[doc].phase = "complete"
    /\ UNCHANGED vars

Next ==
    \/ \E nID \in NavIDs, parentID \in ActiveNavigables,
          origin \in OriginIDs, site \in SiteIDs :
             ContentCreateChildNavigable(nID, parentID, origin, site)
    \/ \E nID \in NavIDs, openerID \in ActiveNavigables \cup {NONE},
          origin \in OriginIDs, site \in SiteIDs :
             ContentCreateTopLevelNavigable(nID, openerID, origin, site)
    \/ \E nID \in NavIDs, group \in GroupIDs, cluster \in ClusterIDs,
          origin \in OriginIDs, site \in SiteIDs :
             UserAgentCreateNavigable(nID, group, cluster, origin, site)
    \/ \E nID \in ActiveNavigables, group \in GroupIDs, cluster \in ClusterIDs :
             UserAgentCompleteNavigableCreation(nID, group, cluster)
    \/ \E navableID \in ActiveNavigables : Navigate(navableID)
    \/ \E nID       \in ActiveNavigables             : DestroyChildNavigable(nID)
    \/ \E nk        \in ActiveNavigations            : SetOngoingNavigation(nk)
    \/ \E nk        \in ActiveNavigations, nID \in ActiveNavigables,
          doc      \in DocIDs,
          group    \in GroupIDs, cluster \in ClusterIDs,
          origin   \in OriginIDs, site \in SiteIDs :
             AttemptToPopulateTheHistoryEntrysDocument(nk, nID, doc, group, cluster, origin, site)
    \/ \E navableID \in ActiveNavigables,
          nk        \in NkIDs,
          outcome   \in {"Approved", "Aborted"}      : StepsToFireBeforeUnload(navableID, nk, outcome)
    \/ \E nk        \in ActiveNavigations            : CheckIfUnloadingIsCanceled(nk)
    \/ \E nk        \in ActiveNavigations            : AbandonNavigation(nk)
    \/ \E doc       \in DocIDs, script \in ScriptIDs :
             DeferredScriptListed(doc, script)
    \/ \E doc       \in DocIDs, script \in ScriptIDs :
             ScriptReady(doc, script)
    \/ \E doc       \in DocIDs, script \in ScriptIDs :
             AsyncScriptListed(doc, script)
    \/ \E doc       \in DocIDs, script \in ScriptIDs :
             AsyncScriptExecuted(doc, script)
    \/ \E doc       \in DocIDs, sheet \in HolderIDs :
             StyleSheetBlocking(doc, sheet)
    \/ \E doc       \in DocIDs, sheet \in HolderIDs :
             StyleSheetSettled(doc, sheet)
    \/ \E doc       \in DocIDs, kind \in DelayKinds, holder \in HolderIDs :
             DelayTheLoadEvent(doc, kind, holder)
    \/ \E doc       \in DocIDs, holder \in HolderIDs :
             ReleaseLoadEventDelay(doc, holder)
    \/ \E doc       \in DocIDs : StopParsing(doc)
    \/ \E doc       \in DocIDs, kind \in SpinKinds : SpinStarted(doc, kind)
    \/ \E doc       \in DocIDs, kind \in SpinKinds : SpinResumed(doc, kind)
    \/ \E doc       \in DocIDs, script \in ScriptIDs : ExecuteDeferredScript(doc, script)
    \/ \E doc       \in DocIDs : FireDomContentLoaded(doc)
    \/ \E doc       \in DocIDs : FireLoad(doc)
    \/ \E nk        \in NkIDs, doc \in DocIDs : FinalizeCrossDocumentNavigation(nk, doc)
    \/ Done

Fairness ==
    /\ \A doc \in DocIDs, kind \in SpinKinds : WF_vars(SpinResumed(doc, kind))
    /\ \A doc \in DocIDs : WF_vars(FireDomContentLoaded(doc))
    /\ \A doc \in DocIDs : WF_vars(FireLoad(doc))

Spec == Init /\ [][Next]_vars /\ Fairness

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

\* ---- Agent cluster and browsing context group invariants ----

\* Every document runs in the agent cluster its site key names: the cluster's
\* site is the document's site, and the group's cluster map records it.
DocumentClusterMatchesSite ==
    \A n \in ActiveNavigables :
        IF navigables[n].cluster = NONE THEN TRUE
        ELSE cluster_site[navigables[n].cluster] = navigables[n].site

\* All documents in one similar-origin window agent (one agent cluster) are
\* similar origin: their sites are equal.  Same origin holds only for an
\* origin-keyed cluster (<https://html.spec.whatwg.org/#similar-origin-window-agent>),
\* which this browser never requests.
DocumentsInAClusterShareSite ==
    \A n, m \in ActiveNavigables :
        /\ navigables[n].cluster # NONE
        /\ navigables[n].cluster = navigables[m].cluster
        => navigables[n].site = navigables[m].site

\* A cluster belongs to one group and sits in that group's map under its site.
ClusterKeyedByClusterSite ==
    \A c \in ClusterIDs :
        IF cluster_site[c] = NONE THEN TRUE
        ELSE /\ cluster_group[c] # NONE
             /\ group_cluster[cluster_group[c]][cluster_site[c]] = c

\* A document's cluster is in its browsing context's group.
DocumentClusterInItsGroup ==
    \A n \in ActiveNavigables :
        IF navigables[n].cluster = NONE THEN TRUE
        ELSE cluster_group[navigables[n].cluster] = nav_group[n]

\* A group's browsing context set holds top-level browsing contexts, and each
\* such context is in the set of its group.
GroupContextsAreTopLevel ==
    /\ \A g \in GroupIDs :
           \A n \in group_contexts[g] :
               /\ navigables[n].parent = NONE
               /\ nav_group[n] = g
    /\ \A n \in ActiveNavigables :
           IF navigables[n].parent = NONE /\ nav_group[n] # NONE
              /\ navigables[n].creation = "created"
           THEN n \in group_contexts[nav_group[n]]
           ELSE TRUE

\* An auxiliary browsing context runs in the opener's group, and on the
\* opener's agent when it inherits the opener's origin.
AuxiliaryInOpenerGroup ==
    \A n \in ActiveNavigables :
        IF nav_opener[n] = NONE \/ nav_opener[n] \notin ActiveNavigables
        THEN TRUE
        ELSE /\ nav_group[n] = nav_group[nav_opener[n]]
             /\ IF navigables[n].site = navigables[nav_opener[n]].site
                   /\ navigables[n].cluster # NONE
                   /\ navigables[nav_opener[n]].cluster # NONE
                THEN navigables[n].cluster = navigables[nav_opener[n]].cluster
                ELSE TRUE

\* ---- Document load lifecycle invariants ----

\* Every executed script was ready to be parser-executed, and the executed
\* scripts are the listed ones in list order.
ScriptsExecuteInListOrder ==
    \A doc \in DocIDs :
        /\ \A index \in 1..Len(documents[doc].executed) :
               documents[doc].executed[index].ready
        /\ Len(documents[doc].executed) <= Len(documents[doc].listed)
        /\ \A index \in 1..Len(documents[doc].executed) :
               documents[doc].listed[index] = documents[doc].executed[index].id

\* DOMContentLoaded fires after the list of scripts that will execute when the
\* document has finished parsing is empty.
DomContentLoadedAfterScripts ==
    \A doc \in DocIDs :
        documents[doc].domContentLoaded => documents[doc].scripts = <<>>

\* load fires after DOMContentLoaded, with no pending spin and nothing that
\* delays the load event.
LoadAfterDomContentLoaded ==
    \A doc \in DocIDs :
        documents[doc].phase = "complete" =>
            /\ documents[doc].domContentLoaded
            /\ documents[doc].spins = {}
            /\ documents[doc].delays = {}
            /\ documents[doc].asyncScripts = {}

\* A complete document has no pending spins.
CompleteDocumentsHaveNoSpins ==
    \A doc \in DocIDs :
        documents[doc].phase = "complete" => documents[doc].spins = {}

\* ---- Document load lifecycle liveness ----

SpinGoalMetLeadsToResumption ==
    \A doc \in DocIDs, kind \in SpinKinds :
        (documents[doc].phase = "interactive"
         /\ kind \in documents[doc].spins
         /\ SpinGoalHolds(doc, kind))
        ~> (kind \notin documents[doc].spins)

InteractiveDocumentCompletes ==
    \A doc \in DocIDs :
        (documents[doc].phase = "interactive"
         /\ documents[doc].scripts = <<>>
         /\ documents[doc].asyncScripts = {}
         /\ documents[doc].spins = {}
         /\ documents[doc].delays = {})
        ~> (documents[doc].phase = "complete")

=============================================================================
