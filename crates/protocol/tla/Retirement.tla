----------------------------- MODULE Retirement -----------------------------
(***************************************************************************)
(* Monotonic barrier-epoch retirement tracking (`RetiredSet<K>`) between   *)
(* the browser and a renderer over a FIFO control channel.                 *)
(*                                                                         *)
(* When the browser retires an object ID (a frame token, a Viz embed       *)
(* grant, a WebSocket ID, or a MessagePort ID), messages from a            *)
(* well-behaved renderer referencing that ID may still be in flight. The   *)
(* browser records the retired ID alongside a monotonic `epoch`, sends a   *)
(* retirement barrier to the renderer, silently absorbs in-flight uses of  *)
(* retired IDs, and reclaims every entry retired at or before `epoch` once *)
(* the renderer acknowledges applying the retirement.                      *)
(*                                                                         *)
(* What must hold:                                                         *)
(*   - `NoFalseBadMessage`: a well-behaved renderer's in-flight use of a   *)
(*     retired ID is never rejected as a bad message.                      *)
(*   - `ForgedAlwaysRejected`: an ID that was never granted (or already    *)
(*     reclaimed after ack) is always rejected as a bad message.           *)
(*   - `AckBounded`: the acknowledged epoch never exceeds the issued       *)
(*     epoch.                                                              *)
(*   - `ReclaimedWhenQuiescent`: once both FIFO channels drain and every   *)
(*     issued retirement has been acknowledged, the retired set is empty.  *)
(*                                                                         *)
(* The Rust it describes, and its SHA-256 when the model was last read     *)
(* against it (`python3 scripts/sanity.py tla` checks them):               *)
(***************************************************************************)
\* describes crates/protocol/src/retirement.rs sha256:9f5d6daefde8c61896dfd8e7f1b08ad46467743d762c5285b6369f2d7d32ed41
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Objects,    \* number of legitimate object IDs granted to the renderer
    MaxUses,    \* bound on in-flight uses per object to keep state space finite
    Mutation

Mutations == {"none", "forget_retire", "single_frame_prune", "fifo_evict",
              "early_ack", "no_reclaim", "accept_unknown"}

ASSUME Mutation \in Mutations /\ Objects \in Nat \ {0} /\ MaxUses \in Nat \ {0}

Ids == 1..Objects
ForgedId == Objects + 1
AllIds == Ids \cup {ForgedId}

VARIABLES
    live,           \* set of IDs currently live on the browser side
    retired,        \* [Ids -> 0..Objects]: 0 if not retired, else retirement epoch
    currentEpoch,   \* highest epoch issued by browser
    ackedEpoch,     \* highest epoch acknowledged by renderer
    known,          \* set of IDs the well-behaved renderer still believes are live
    usesSent,       \* [Ids -> 0..MaxUses]: bounds renderer send count
    toRenderer,     \* FIFO of [kind |-> "retire", id, epoch]
    toBrowser,      \* FIFO of [kind |-> "use", id] or [kind |-> "ack", epoch]
    falseBad,       \* TRUE if a well-behaved renderer's message was wrongly marked bad
    forgedAccepted  \* TRUE if a forged/unknown ID was wrongly accepted

vars == <<live, retired, currentEpoch, ackedEpoch, known, usesSent,
          toRenderer, toBrowser, falseBad, forgedAccepted>>

ToRendererMsgs == [kind: {"retire"}, id: Ids, epoch: 1..Objects]
ToBrowserMsgs == [kind: {"use"}, id: Ids] \cup [kind: {"ack"}, epoch: 1..Objects]

TypeOK ==
    /\ live \subseteq Ids
    /\ retired \in [Ids -> 0..Objects]
    /\ currentEpoch \in 0..Objects
    /\ ackedEpoch \in 0..Objects
    /\ known \subseteq Ids
    /\ usesSent \in [Ids -> 0..MaxUses]
    /\ toRenderer \in Seq(ToRendererMsgs)
    /\ toBrowser \in Seq(ToBrowserMsgs)
    /\ falseBad \in BOOLEAN
    /\ forgedAccepted \in BOOLEAN

Init ==
    /\ live = Ids
    /\ retired = [id \in Ids |-> 0]
    /\ currentEpoch = 0
    /\ ackedEpoch = 0
    /\ known = Ids
    /\ usesSent = [id \in Ids |-> 0]
    /\ toRenderer = <<>>
    /\ toBrowser = <<>>
    /\ falseBad = FALSE
    /\ forgedAccepted = FALSE

\* Browser retires a live object and sends a barrier carrying the new epoch.
BrowserRetire(id) ==
    /\ id \in live
    /\ currentEpoch < Objects
    /\ LET e == currentEpoch + 1 IN
       /\ live' = live \ {id}
       /\ currentEpoch' = e
       /\ retired' = IF Mutation = "forget_retire"
                     THEN retired
                     ELSE [retired EXCEPT ![id] = e]
       /\ toRenderer' = Append(toRenderer, [kind |-> "retire", id |-> id, epoch |-> e])
    /\ UNCHANGED <<ackedEpoch, known, usesSent, toBrowser, falseBad, forgedAccepted>>

\* Well-behaved renderer sends a message naming an object it still knows as live.
RendererUse(id) ==
    /\ id \in known
    /\ usesSent[id] < MaxUses
    /\ usesSent' = [usesSent EXCEPT ![id] = @ + 1]
    /\ toBrowser' = Append(toBrowser, [kind |-> "use", id |-> id])
    /\ UNCHANGED <<live, retired, currentEpoch, ackedEpoch, known,
                   toRenderer, falseBad, forgedAccepted>>

\* Renderer receives a retirement barrier in FIFO order, removes the ID from
\* its local table, and queues the barrier ack.
RendererRecvRetire ==
    /\ Len(toRenderer) > 0
    /\ LET msg == Head(toRenderer) IN
       /\ toRenderer' = Tail(toRenderer)
       /\ known' = IF Mutation = "early_ack" THEN known ELSE known \ {msg.id}
       /\ toBrowser' = Append(toBrowser, [kind |-> "ack", epoch |-> msg.epoch])
    /\ UNCHANGED <<live, retired, currentEpoch, ackedEpoch, usesSent,
                   falseBad, forgedAccepted>>

\* Browser receives the next message from the renderer in FIFO order.
BrowserRecv ==
    /\ Len(toBrowser) > 0
    /\ LET msg == Head(toBrowser) IN
       /\ toBrowser' = Tail(toBrowser)
       /\ IF msg.kind = "use" THEN
             /\ IF msg.id \in live \/ retired[msg.id] > 0 THEN
                   UNCHANGED falseBad
                ELSE
                   falseBad' = TRUE
             /\ UNCHANGED <<retired, ackedEpoch>>
          ELSE
             \* msg.kind = "ack"
             /\ IF msg.epoch > ackedEpoch /\ msg.epoch <= currentEpoch THEN
                   /\ ackedEpoch' = msg.epoch
                   /\ retired' = IF Mutation = "no_reclaim"
                                 THEN retired
                                 ELSE [id \in Ids |-> IF retired[id] <= msg.epoch THEN 0 ELSE retired[id]]
                ELSE
                   UNCHANGED <<retired, ackedEpoch>>
             /\ UNCHANGED falseBad
    /\ UNCHANGED <<live, currentEpoch, known, usesSent, toRenderer, forgedAccepted>>

\* Mutation: prune a retired entry as soon as no currently queued message
\* references it (models Viz SinkAuth's buggy single-frame `retain` prune).
BugSingleFramePrune(id) ==
    /\ Mutation = "single_frame_prune"
    /\ retired[id] > 0
    /\ ~\E i \in 1..Len(toBrowser) : toBrowser[i].kind = "use" /\ toBrowser[i].id = id
    /\ retired' = [retired EXCEPT ![id] = 0]
    /\ UNCHANGED <<live, currentEpoch, ackedEpoch, known, usesSent,
                   toRenderer, toBrowser, falseBad, forgedAccepted>>

\* Mutation: fixed-capacity FIFO eviction once more than 1 entry is retired
\* (models WebSocket's bounded `recently_closed` VecDeque).
BugFifoEvict(id) ==
    /\ Mutation = "fifo_evict"
    /\ retired[id] > 0
    /\ Cardinality({x \in Ids : retired[x] > 0}) > 1
    /\ \A x \in Ids : retired[x] > 0 => retired[id] <= retired[x]
    /\ retired' = [retired EXCEPT ![id] = 0]
    /\ UNCHANGED <<live, currentEpoch, ackedEpoch, known, usesSent,
                   toRenderer, toBrowser, falseBad, forgedAccepted>>

\* Adversarial check: a forged ID (never granted, or already reclaimed after ack)
\* must never be accepted.
BrowserCheckForged ==
    /\ \E id \in AllIds :
          /\ id \notin live
          /\ (IF id \in Ids THEN retired[id] = 0 ELSE TRUE)
          /\ forgedAccepted' = (Mutation = "accept_unknown")
    /\ UNCHANGED <<live, retired, currentEpoch, ackedEpoch, known, usesSent,
                   toRenderer, toBrowser, falseBad>>

Next ==
    \/ \E id \in Ids : BrowserRetire(id)
    \/ \E id \in Ids : RendererUse(id)
    \/ RendererRecvRetire
    \/ BrowserRecv
    \/ \E id \in Ids : BugSingleFramePrune(id)
    \/ \E id \in Ids : BugFifoEvict(id)
    \/ BrowserCheckForged

Spec == Init /\ [][Next]_vars

NoFalseBadMessage == ~falseBad

ForgedAlwaysRejected == ~forgedAccepted

AckBounded == ackedEpoch <= currentEpoch

ReclaimedWhenQuiescent ==
    (toRenderer = <<>> /\ toBrowser = <<>> /\ ackedEpoch = currentEpoch)
        => (\A id \in Ids : retired[id] = 0)

=============================================================================
