------------------------------- MODULE Frames -------------------------------
(***************************************************************************)
(* Cross-process subframe swap, speculative promotion, recursive detach,   *)
(* and retired-parent child creation interleavings between the browser's   *)
(* `FrameTree` / `FrameLifecycle` and a parent renderer over FIFO control  *)
(* channels.                                                               *)
(*                                                                         *)
(* Models all three frame-interleaving races:                              *)
(*   - Race A (`SwapRemoteToLocal` + in-flight parent `Remote` op):        *)
(*     the replaced `RemoteFrameToken` stays in `RetiredSet` until acked.  *)
(*   - Race B (`Speculative` window between `SwapRemoteToLocal` and        *)
(*     `DidCommitNavigation`): parent operations naming `new_local`        *)
(*     resolve the same-parent speculative child directly.                 *)
(*   - Race C (recursive detach & child created under a retired or         *)
(*     speculative parent): detaching or swapping out a parent retires     *)
(*     its descendant tokens, and `DidCreateChildFrame` under a retired or *)
(*     speculative parent retires the newly created child token.           *)
(*                                                                         *)
(* What must hold:                                                         *)
(*   - `NoFalseBadMessage`: a well-behaved renderer never receives a bad   *)
(*     message across any swap, speculative, detach, or child-creation     *)
(*     interleaving.                                                       *)
(*   - `ConvergesWhenQuiescent`: once both FIFO channels drain and every   *)
(*     issued retirement epoch has been acknowledged, all retired token    *)
(*     sets are empty.                                                     *)
(*                                                                         *)
(* The Rust it describes, and its SHA-256 when the model was last read     *)
(* against it (`python3 scripts/sanity.py tla` checks them):               *)
(***************************************************************************)
\* describes crates/browser/src/frame_lifecycle.rs sha256:fbac5832f57b8c90d58438066ba3a1cfcd7a73fade2410c7338743930a69b245
EXTENDS Naturals, Sequences

CONSTANTS
    MaxOps,     \* bound on renderer owner/grandchild ops to keep state space finite
    Mutation

Mutations == {
    "none",
    "race_a_remote_unretired",
    "race_b_speculative_unknown",
    "race_c_descendant_unretired",
    "race_c_child_under_retired_unretired",
    "early_ack",
    "no_reclaim"
}

ASSUME Mutation \in Mutations /\ MaxOps \in Nat \ {0}

MaxEpoch == 5
LocalTokens == {"L1", "L2", "LG"}
RemoteTokens == {"R1"}
ChildStates == {"local1", "remote1", "speculative2", "local2", "detached"}
RendererChildViews == {"L1", "R1", "L2", "none"}

VARIABLES
    bChild,         \* browser state of the child frame node
    bGrandchild,    \* whether grandchild LG is live in browser FrameTree
    retiredLocal,   \* [LocalTokens -> 0..MaxEpoch]
    retiredRemote,  \* [RemoteTokens -> 0..MaxEpoch]
    currentEpoch,   \* highest monotonic retirement epoch issued by browser
    ackedEpoch,     \* highest retirement epoch acknowledged by renderer
    rChild,         \* renderer's current view of the child token (or "none")
    rGrandchild,    \* whether renderer currently has grandchild LG
    rCreatedGc,     \* whether renderer already created LG once (keeps LG unique)
    rCommittedL2,   \* whether renderer already sent DidCommit(L2)
    opsSent,        \* count of renderer owner/grandchild ops sent
    toRenderer,     \* FIFO browser -> renderer messages
    toBrowser,      \* FIFO renderer -> browser messages
    falseBad        \* TRUE if a well-behaved renderer message was falsely rejected

vars == <<bChild, bGrandchild, retiredLocal, retiredRemote, currentEpoch,
          ackedEpoch, rChild, rGrandchild, rCreatedGc, rCommittedL2, opsSent,
          toRenderer, toBrowser, falseBad>>

ToRendererMsgs ==
    [kind: {"swap_to_remote"}, epoch: 1..MaxEpoch]
    \cup [kind: {"swap_to_local"}, epoch: 1..MaxEpoch]
    \cup [kind: {"commit_nav_l2"}]
    \cup [kind: {"retire_epoch"}, epoch: 1..MaxEpoch]

ToBrowserMsgs ==
    [kind: {"owner_op"}, tok: {"L1", "R1", "L2"}]
    \cup [kind: {"detach_op"}, tok: {"L1", "R1", "L2"}]
    \cup [kind: {"create_gc"}, parent: {"L1", "L2"}]
    \cup [kind: {"gc_op"}]
    \cup [kind: {"commit_l2"}]
    \cup [kind: {"ack"}, epoch: 1..MaxEpoch]

TypeOK ==
    /\ bChild \in ChildStates
    /\ bGrandchild \in BOOLEAN
    /\ retiredLocal \in [LocalTokens -> 0..MaxEpoch]
    /\ retiredRemote \in [RemoteTokens -> 0..MaxEpoch]
    /\ currentEpoch \in 0..MaxEpoch
    /\ ackedEpoch \in 0..MaxEpoch
    /\ rChild \in RendererChildViews
    /\ rGrandchild \in BOOLEAN
    /\ rCreatedGc \in BOOLEAN
    /\ rCommittedL2 \in BOOLEAN
    /\ opsSent \in 0..MaxOps
    /\ toRenderer \in Seq(ToRendererMsgs)
    /\ toBrowser \in Seq(ToBrowserMsgs)
    /\ falseBad \in BOOLEAN

Init ==
    /\ bChild = "local1"
    /\ bGrandchild = FALSE
    /\ retiredLocal = [t \in LocalTokens |-> 0]
    /\ retiredRemote = [t \in RemoteTokens |-> 0]
    /\ currentEpoch = 0
    /\ ackedEpoch = 0
    /\ rChild = "L1"
    /\ rGrandchild = FALSE
    /\ rCreatedGc = FALSE
    /\ rCommittedL2 = FALSE
    /\ opsSent = 0
    /\ toRenderer = <<>>
    /\ toBrowser = <<>>
    /\ falseBad = FALSE

\* Browser swaps child from local L1 to remote R1 (`SwapLocalToRemote`),
\* detaching any live grandchild LG (Race C) and retiring L1 (+ LG).
BrowserSwapLocalToRemote ==
    /\ bChild = "local1"
    /\ currentEpoch < MaxEpoch
    /\ LET e == currentEpoch + 1 IN
       /\ bChild' = "remote1"
       /\ bGrandchild' = FALSE
       /\ currentEpoch' = e
       /\ retiredLocal' =
            [retiredLocal EXCEPT
                !["L1"] = e,
                !["LG"] = IF bGrandchild /\ Mutation # "race_c_descendant_unretired"
                          THEN e ELSE @]
       /\ toRenderer' = Append(toRenderer, [kind |-> "swap_to_remote", epoch |-> e])
    /\ UNCHANGED <<retiredRemote, ackedEpoch, rChild, rGrandchild, rCreatedGc,
                   rCommittedL2, opsSent, toBrowser, falseBad>>

\* Browser swaps child back from remote R1 to speculative local L2
\* (`SwapRemoteToLocal`), retiring R1 (Race A), and immediately enqueues
\* `CommitNavigation(L2)` behind it on the same FIFO channel.
BrowserSwapRemoteToLocal ==
    /\ bChild = "remote1"
    /\ currentEpoch < MaxEpoch
    /\ LET e == currentEpoch + 1 IN
       /\ bChild' = "speculative2"
       /\ currentEpoch' = e
       /\ retiredRemote' =
            IF Mutation = "race_a_remote_unretired"
            THEN retiredRemote
            ELSE [retiredRemote EXCEPT !["R1"] = e]
       /\ toRenderer' = Append(
            Append(toRenderer, [kind |-> "swap_to_local", epoch |-> e]),
            [kind |-> "commit_nav_l2"])
    /\ UNCHANGED <<bGrandchild, retiredLocal, ackedEpoch, rChild, rGrandchild,
                   rCreatedGc, rCommittedL2, opsSent, toBrowser, falseBad>>

\* Renderer sends an owner-only mutation (`DidChangeSrcDoc` / `DidChangeFramePolicy`)
\* naming whatever child token it currently holds.
RendererSendOwnerOp ==
    /\ rChild # "none"
    /\ opsSent < MaxOps
    /\ opsSent' = opsSent + 1
    /\ toBrowser' = Append(toBrowser, [kind |-> "owner_op", tok |-> rChild])
    /\ UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote, currentEpoch,
                   ackedEpoch, rChild, rGrandchild, rCreatedGc, rCommittedL2,
                   toRenderer, falseBad>>

\* Renderer detaches the iframe (`DidDetachFrame`), removing its local view of
\* both child and grandchild immediately before sending the message.
RendererSendDetach ==
    /\ rChild # "none"
    /\ opsSent < MaxOps
    /\ opsSent' = opsSent + 1
    /\ toBrowser' = Append(toBrowser, [kind |-> "detach_op", tok |-> rChild])
    /\ rChild' = "none"
    /\ rGrandchild' = FALSE
    /\ UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote, currentEpoch,
                   ackedEpoch, rCreatedGc, rCommittedL2, toRenderer, falseBad>>

\* Renderer creates grandchild LG inside a local child (L1 or speculative/local L2).
RendererCreateGrandchild ==
    /\ rChild \in {"L1", "L2"}
    /\ ~rCreatedGc
    /\ rCreatedGc' = TRUE
    /\ rGrandchild' = TRUE
    /\ toBrowser' = Append(toBrowser, [kind |-> "create_gc", parent |-> rChild])
    /\ UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote, currentEpoch,
                   ackedEpoch, rChild, rCommittedL2, opsSent, toRenderer, falseBad>>

\* Renderer sends a frame message targeting grandchild LG (e.g. DidFocusFrame).
RendererSendGrandchildOp ==
    /\ rGrandchild
    /\ opsSent < MaxOps
    /\ opsSent' = opsSent + 1
    /\ toBrowser' = Append(toBrowser, [kind |-> "gc_op"])
    /\ UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote, currentEpoch,
                   ackedEpoch, rChild, rGrandchild, rCreatedGc, rCommittedL2,
                   toRenderer, falseBad>>

\* Renderer processes the next browser control message in FIFO order and queues
\* the monotonic epoch ack (or DidCommitNavigation when CommitNavigation runs).
RendererRecv ==
    /\ Len(toRenderer) > 0
    /\ LET msg == Head(toRenderer) IN
       /\ toRenderer' = Tail(toRenderer)
       /\ IF msg.kind = "swap_to_remote" THEN
             /\ IF Mutation = "early_ack" THEN
                   UNCHANGED <<rChild, rGrandchild>>
                ELSE
                   /\ rChild' = IF rChild = "L1" THEN "R1" ELSE rChild
                   /\ rGrandchild' = IF rChild = "L1" THEN FALSE ELSE rGrandchild
             /\ toBrowser' = Append(toBrowser, [kind |-> "ack", epoch |-> msg.epoch])
             /\ UNCHANGED rCommittedL2
          ELSE IF msg.kind = "swap_to_local" THEN
             /\ IF Mutation = "early_ack" THEN
                   UNCHANGED <<rChild, rGrandchild>>
                ELSE
                   /\ rChild' = IF rChild = "R1" THEN "L2" ELSE rChild
                   /\ UNCHANGED rGrandchild
             /\ toBrowser' = Append(toBrowser, [kind |-> "ack", epoch |-> msg.epoch])
             /\ UNCHANGED rCommittedL2
          ELSE IF msg.kind = "commit_nav_l2" THEN
             \* Committing L2 replaces its temporary placeholder document
             \* (detaching any pre-commit grandchild) and sends DidCommit(L2).
             /\ IF rChild = "L2" /\ ~rCommittedL2 THEN
                   /\ rGrandchild' = FALSE
                   /\ rCommittedL2' = TRUE
                   /\ toBrowser' = Append(toBrowser, [kind |-> "commit_l2"])
                ELSE
                   UNCHANGED <<rGrandchild, rCommittedL2, toBrowser>>
             /\ UNCHANGED rChild
          ELSE
             \* "retire_epoch"
             /\ UNCHANGED <<rChild, rGrandchild, rCommittedL2>>
             /\ toBrowser' = Append(toBrowser, [kind |-> "ack", epoch |-> msg.epoch])
    /\ UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote, currentEpoch,
                   ackedEpoch, rCreatedGc, opsSent, falseBad>>

\* Helper: whether an owner-only token resolves cleanly on the browser side.
OwnerTokenOk(tok) ==
    \/ (tok = "L1" /\ (bChild = "local1" \/ retiredLocal["L1"] > 0))
    \/ (tok = "R1" /\ (bChild = "remote1" \/ retiredRemote["R1"] > 0))
    \/ (tok = "L2" /\ (bChild = "local2"
                       \/ (bChild = "speculative2" /\ Mutation # "race_b_speculative_unknown")
                       \/ retiredLocal["L2"] > 0))

\* Browser processes the next renderer message in FIFO order.
BrowserRecv ==
    /\ Len(toBrowser) > 0
    /\ LET msg == Head(toBrowser) IN
       /\ toBrowser' = Tail(toBrowser)
       /\ IF msg.kind = "owner_op" THEN
             /\ IF OwnerTokenOk(msg.tok) THEN UNCHANGED falseBad ELSE falseBad' = TRUE
             /\ UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote,
                            currentEpoch, ackedEpoch, toRenderer>>
          ELSE IF msg.kind = "detach_op" THEN
             /\ IF ~OwnerTokenOk(msg.tok) THEN
                   /\ falseBad' = TRUE
                   /\ UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote,
                                  currentEpoch, ackedEpoch, toRenderer>>
                ELSE IF bChild # "detached" /\ currentEpoch < MaxEpoch THEN
                   LET e == currentEpoch + 1 IN
                   /\ bChild' = "detached"
                   /\ bGrandchild' = FALSE
                   /\ currentEpoch' = e
                   /\ retiredLocal' =
                        [retiredLocal EXCEPT
                            !["L1"] = IF bChild = "local1" THEN e ELSE @,
                            !["L2"] = IF bChild \in {"speculative2", "local2"} THEN e ELSE @,
                            !["LG"] = IF bGrandchild /\ Mutation # "race_c_descendant_unretired"
                                      THEN e ELSE @]
                   /\ retiredRemote' =
                        [retiredRemote EXCEPT
                            !["R1"] = IF bChild = "remote1" THEN e ELSE @]
                   /\ toRenderer' = Append(toRenderer, [kind |-> "retire_epoch", epoch |-> e])
                   /\ UNCHANGED <<ackedEpoch, falseBad>>
                ELSE
                   UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote,
                               currentEpoch, ackedEpoch, toRenderer, falseBad>>
          ELSE IF msg.kind = "create_gc" THEN
             /\ IF (msg.parent = "L1" /\ bChild = "local1")
                   \/ (msg.parent = "L2" /\ bChild = "local2") THEN
                   /\ bGrandchild' = TRUE
                   /\ UNCHANGED <<bChild, retiredLocal, retiredRemote, currentEpoch,
                                  ackedEpoch, toRenderer, falseBad>>
                ELSE IF (msg.parent = "L1" /\ retiredLocal["L1"] > 0)
                        \/ (msg.parent = "L2" /\ (bChild = "speculative2" \/ retiredLocal["L2"] > 0)) THEN
                   /\ IF Mutation = "race_c_child_under_retired_unretired" THEN
                         UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote,
                                     currentEpoch, ackedEpoch, toRenderer, falseBad>>
                      ELSE IF currentEpoch < MaxEpoch THEN
                         LET e == currentEpoch + 1 IN
                         /\ currentEpoch' = e
                         /\ retiredLocal' = [retiredLocal EXCEPT !["LG"] = e]
                         /\ toRenderer' = Append(toRenderer, [kind |-> "retire_epoch", epoch |-> e])
                         /\ UNCHANGED <<bChild, bGrandchild, retiredRemote, ackedEpoch, falseBad>>
                      ELSE
                         UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote,
                                     currentEpoch, ackedEpoch, toRenderer, falseBad>>
                ELSE
                   /\ falseBad' = TRUE
                   /\ UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote,
                                  currentEpoch, ackedEpoch, toRenderer>>
          ELSE IF msg.kind = "gc_op" THEN
             /\ IF bGrandchild \/ retiredLocal["LG"] > 0 THEN
                   UNCHANGED falseBad
                ELSE
                   falseBad' = TRUE
             /\ UNCHANGED <<bChild, bGrandchild, retiredLocal, retiredRemote,
                            currentEpoch, ackedEpoch, toRenderer>>
          ELSE IF msg.kind = "commit_l2" THEN
             /\ IF bChild = "speculative2" THEN
                   /\ bChild' = "local2"
                   /\ UNCHANGED falseBad
                ELSE IF retiredLocal["L2"] > 0 THEN
                   /\ UNCHANGED <<bChild, falseBad>>
                ELSE
                   /\ falseBad' = TRUE
                   /\ UNCHANGED bChild
             /\ UNCHANGED <<bGrandchild, retiredLocal, retiredRemote,
                            currentEpoch, ackedEpoch, toRenderer>>
          ELSE
             \* "ack"
             /\ IF msg.epoch > ackedEpoch /\ msg.epoch <= currentEpoch THEN
                   /\ ackedEpoch' = msg.epoch
                   /\ retiredLocal' =
                        IF Mutation = "no_reclaim" THEN retiredLocal
                        ELSE [t \in LocalTokens |->
                                IF retiredLocal[t] <= msg.epoch THEN 0 ELSE retiredLocal[t]]
                   /\ retiredRemote' =
                        IF Mutation = "no_reclaim" THEN retiredRemote
                        ELSE [t \in RemoteTokens |->
                                IF retiredRemote[t] <= msg.epoch THEN 0 ELSE retiredRemote[t]]
                ELSE
                   UNCHANGED <<retiredLocal, retiredRemote, ackedEpoch>>
             /\ UNCHANGED <<bChild, bGrandchild, currentEpoch, toRenderer, falseBad>>
    /\ UNCHANGED <<rChild, rGrandchild, rCreatedGc, rCommittedL2, opsSent>>

Next ==
    \/ BrowserSwapLocalToRemote
    \/ BrowserSwapRemoteToLocal
    \/ RendererSendOwnerOp
    \/ RendererSendDetach
    \/ RendererCreateGrandchild
    \/ RendererSendGrandchildOp
    \/ RendererRecv
    \/ BrowserRecv

Spec == Init /\ [][Next]_vars

NoFalseBadMessage == ~falseBad

ConvergesWhenQuiescent ==
    (toRenderer = <<>> /\ toBrowser = <<>> /\ ackedEpoch = currentEpoch)
        => (/\ \A t \in LocalTokens : retiredLocal[t] = 0
            /\ \A t \in RemoteTokens : retiredRemote[t] = 0)

=============================================================================
