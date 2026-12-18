-------------------------------- MODULE Ports --------------------------------
(***************************************************************************)
(* A message port's ends moving between two renderers through the         *)
(* browser's router (`PortRouter`, `PortRouting`) and the renderers'      *)
(* bridges (`PortBridge`), over FIFO control channels.                    *)
(*                                                                         *)
(* Renderer A has one end of the pipe E1-E2 (B has E2) and both of P-S,   *)
(* P leaving in its next message. A ships P to B: through E1, or (as      *)
(* `Carrier` says) in a window's message the UI thread forwards, claimed   *)
(* and then delivered under the router's lock (`deliver_and_arrive`). A   *)
(* send to a renderer may be refused (the channel refuses that one        *)
(* message: once at most) or find it gone (its process died); a send the  *)
(* router's own way makes to one the browser has seen gone fails, and one *)
(* through a frame's sender may seem to go. Meanwhile each renderer posts *)
(* through, or closes, its end of P-S, B gives P back to A through E2     *)
(* (`ReleasePort`, `PortReleased`, `PortReleaseDone` with what reached it *)
(* meanwhile), and B may die, the browser running `renderer_gone` once    *)
(* its channel has ended. An end the router closes is retired for each    *)
(* renderer it tells, which acks it.                                      *)
(*                                                                         *)
(* Left out: the lanes (`PortLane`, memory two renderers share, which a   *)
(* release waits on), the queues' limits, an end given back again before  *)
(* the last giving back is done, a request a renderer fails, and A dying. *)
(*                                                                         *)
(* What must hold:                                                         *)
(*   - `PipesWholeOrClosed`: once nothing is on its way, an end a renderer *)
(*     has is the router's, with it, and its other end is with a renderer *)
(*     that has it; the router keeps no end no renderer has. An end whose  *)
(*     message went nowhere is closed, and its other end told.             *)
(*   - `NothingToClosedPort`: the router sends no message for an end to a  *)
(*     renderer it told the end is closed, and no renderer hears of an end *)
(*     it doesn't have and didn't let go of itself (closed or gave back).  *)
(*   - `NoFalseBadMessage`: no renderer here (each behaves) is found at    *)
(*     fault.                                                              *)
(*   - `ReclaimedWhenQuiescent`: once nothing is on its way, no retired    *)
(*     end waits for an ack.                                               *)
(*                                                                         *)
(* The Rust it describes, and its SHA-256 when the model was last read     *)
(* against it (`python3 scripts/sanity.py tla` checks them):               *)
(***************************************************************************)
\* describes crates/browser/src/port_router.rs sha256:49e35ccc9b68533f0f354285f6aeadd6e211b2dddb3ad3d55234982f830743fa
\* describes crates/renderer/src/port_bridge.rs sha256:60abf1e08821d96ec618bf1045d9baaf7a07176539856ce80fd54c82fc593130
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Carrier,    \* how the message that ships P goes: "port" (through E1) or "window"
    MaxPosts,   \* bound on what each renderer posts through its end of P-S
    Mutation

Mutations == {"none", "arrive_unsent", "arrive_before_send", "arrive_at_gone",
              "drop_untold", "close_unretired"}

ASSUME Mutation \in Mutations /\ Carrier \in {"port", "window"} /\ MaxPosts \in Nat

Rs == {"A", "B"}
ROrder == <<"A", "B">>
Ports == {"E1", "E2", "P", "S"}
POrder == <<"E1", "E2", "P", "S">>
None == "none"
Peer(p) == CASE p = "E1" -> "E2" [] p = "E2" -> "E1" [] p = "P" -> "S" [] p = "S" -> "P"
InOrder(set) == SelectSeq(POrder, LAMBDA p : p \in set)

\* Mutations "arrive_unsent" and "arrive_before_send": the ports a message
\* ships are with its renderer as it is emitted, before it is sent.
AtEmit == Mutation \in {"arrive_unsent", "arrive_before_send"}

(***************************************************************************)
(* The router. An end (`Port`): in the table or not (`live`), with a      *)
(* renderer (`home`), shipped by one (`carrier`), or held by one giving   *)
(* it back (`held`); its other end closed (`peerGone`); the messages that *)
(* wait for it, each the set of ends it ships. What a call asks of its    *)
(* caller (`Action`): a message, `PortClosed` (with the epoch it is       *)
(* retired at), `PortReleased`, or that the renderer is at fault.         *)
(***************************************************************************)
Dead == [live |-> FALSE, home |-> None, carrier |-> None, held |-> None,
         peerGone |-> FALSE, queue |-> <<>>]
With(r) == [Dead EXCEPT !.live = TRUE, !.home = r]
Shipped(r) == [Dead EXCEPT !.live = TRUE, !.carrier = r]

Act(k, to, port, ships, epoch) ==
    [k |-> k, to |-> to, port |-> port, ships |-> ships, epoch |-> epoch]
MsgAct(to, p, ships) == Act("msg", to, p, ships, 0)
ClosedAct(to, p, e) == Act("closed", to, p, {}, e)
ReleasedAct(to, p) == Act("released", to, p, {}, 0)
BadAct(r) == Act("bad", r, None, {}, 0)

\* A call's result: the router after it, and what it asks.
Res(s, acts) == [s |-> s, acts |-> acts]

\* `retire_for`: `p` retired for `r` at its next epoch. With the mutation it
\* is told closed unretired: what it sent before it heard is its fault.
Retire(s, r, p) ==
    IF Mutation = "close_unretired" THEN [s |-> s, e |-> 0]
    ELSE LET e == s.epoch[r] + 1
         IN [s |-> [s EXCEPT !.retired[r][p] = e, !.epoch[r] = e], e |-> e]

RECURSIVE TellClosed(_, _, _), CloseSeq(_, _, _), CloseEnd(_, _, _),
          Emit(_, _, _, _), EmitSeq(_, _, _, _), Flush(_, _), ArriveSeq(_, _, _)

TellClosed(s, rs, p) ==
    IF rs = <<>> THEN Res(s, <<>>)
    ELSE LET t == Retire(s, Head(rs), p)
             rest == TellClosed(t.s, Tail(rs), p)
         IN Res(rest.s, <<ClosedAct(Head(rs), p, t.e)>> \o rest.acts)

CloseSeq(s, ps, init) ==
    IF ps = <<>> THEN Res(s, <<>>)
    ELSE LET one == CloseEnd(s, Head(ps), init)
             rest == CloseSeq(one.s, Tail(ps), init)
         IN Res(rest.s, one.acts \o rest.acts)

\* `close_end`: each renderer that has, ships or holds the end but the one
\* that closed it (`init`) is told; what waited for it is dropped, closing
\* the ends those messages ship; its other end hears now if it is with a
\* renderer and nothing waits for it, or as it arrives (`peer_gone`).
CloseEnd(s, id, init) ==
    IF ~s.port[id].live THEN Res(s, <<>>)
    ELSE
    LET pr == s.port[id]
        told == TellClosed([s EXCEPT !.port[id] = Dead],
                           SelectSeq(ROrder, LAMBDA r : r \in {pr.home, pr.carrier, pr.held} \ {init}),
                           id)
        queued == CloseSeq(told.s, InOrder(UNION {pr.queue[i] : i \in DOMAIN pr.queue}), None)
        q == Peer(id)
        qr == queued.s.port[q]
        other ==
            IF ~qr.live THEN Res(queued.s, <<>>)
            ELSE IF qr.held = None /\ qr.queue = <<>> /\ qr.home # None
            THEN LET t == Retire([queued.s EXCEPT !.port[q] = Dead], qr.home, q)
                 IN Res(t.s, <<ClosedAct(qr.home, q, t.e)>>)
            ELSE Res([queued.s EXCEPT !.port[q].peerGone = TRUE], <<>>)
    IN Res(other.s, told.acts \o queued.acts \o other.acts)

\* A message for the end `p`, with `to` (`Action::Message`).
Emit(s, to, p, ships) ==
    IF AtEmit
    THEN LET a == ArriveSeq(s, to, InOrder(ships))
         IN Res(a.s, <<MsgAct(to, p, ships)>> \o a.acts)
    ELSE Res(s, <<MsgAct(to, p, ships)>>)

EmitSeq(s, to, p, q) ==
    IF q = <<>> THEN Res(s, <<>>)
    ELSE LET one == Emit(s, to, p, Head(q))
             rest == EmitSeq(one.s, to, p, Tail(q))
         IN Res(rest.s, one.acts \o rest.acts)

\* `flush`: what waits for the end, now with a renderer that takes it, in
\* order; then that its other end is closed, if it is.
Flush(s, p) ==
    LET pr == s.port[p] IN
    IF ~pr.live \/ pr.home = None THEN Res(s, <<>>)
    ELSE LET sent == EmitSeq([s EXCEPT !.port[p].queue = <<>>], pr.home, p, pr.queue)
         IN IF pr.peerGone
            THEN LET t == Retire([sent.s EXCEPT !.port[p] = Dead], pr.home, p)
                 IN Res(t.s, sent.acts \o <<ClosedAct(pr.home, p, t.e)>>)
            ELSE sent

\* `arrived`: the message that ships `ps` reached `r`, each with it now and
\* getting what waited for it (unless held); one closed on its way is
\* retired for `r` and told closed.
ArriveSeq(s, r, ps) ==
    IF ps = <<>> THEN Res(s, <<>>)
    ELSE LET p == Head(ps)
             one == IF ~s.port[p].live
                    THEN LET t == Retire(s, r, p) IN Res(t.s, <<ClosedAct(r, p, t.e)>>)
                    ELSE LET s1 == [s EXCEPT !.port[p].home = r, !.port[p].carrier = None]
                         IN IF s1.port[p].held = None THEN Flush(s1, p) ELSE Res(s1, <<>>)
             rest == ArriveSeq(one.s, r, Tail(ps))
         IN Res(rest.s, one.acts \o rest.acts)

RArrive(s, r, ships) == ArriveSeq(s, r, InOrder(ships))
CloseAll(s, set, init) == CloseSeq(s, InOrder(set), init)

\* `ships`: each end is on its way, shipped by `r`, or retired for it.
ShipsOk(s, r, ships) ==
    \A p \in ships : IF s.port[p].live THEN s.port[p].carrier = r ELSE s.retired[r][p] > 0

\* `claim`: the router has them till they arrive or are dropped.
Claim(s, ships) ==
    [s EXCEPT !.port = [p \in Ports |-> IF p \in ships THEN [@[p] EXCEPT !.carrier = None] ELSE @[p]]]

Deliver(s, to, ships) ==
    LET pr == s.port[to] IN
    IF ~pr.live THEN CloseAll(s, ships, None)
    ELSE IF pr.home # None /\ pr.held = None THEN Emit(s, pr.home, to, ships)
    ELSE Res([s EXCEPT !.port[to].queue = Append(@, ships)], <<>>)

\* `PostPortMessage`.
RPost(s, r, from, ships) ==
    IF ~s.port[from].live
    THEN IF s.retired[r][from] > 0 /\ ShipsOk(s, r, ships)
         THEN CloseAll(Claim(s, ships), ships, None)
         ELSE Res(s, <<BadAct(r)>>)
    ELSE IF s.port[from].home # r \/ ~ShipsOk(s, r, ships) THEN Res(s, <<BadAct(r)>>)
    ELSE Deliver(Claim(s, ships), Peer(from), ships)

\* `dropped`: the message that shipped them went nowhere. With the mutation
\* they are forgotten, their other ends untold.
RDropped(s, ships) ==
    IF Mutation = "drop_untold"
    THEN Res([s EXCEPT !.port = [p \in Ports |-> IF p \in ships THEN Dead ELSE @[p]]], <<>>)
    ELSE CloseAll(Claim(s, ships), ships, None)

\* `ReleasePort` (no end is given back again here before it is done).
RRelease(s, r, p) ==
    IF ~s.port[p].live
    THEN IF s.retired[r][p] > 0 THEN Res(s, <<ReleasedAct(r, p)>>) ELSE Res(s, <<BadAct(r)>>)
    ELSE IF s.port[p].home # r \/ s.port[p].held # None THEN Res(s, <<BadAct(r)>>)
    ELSE Res([s EXCEPT !.port[p].home = None, !.port[p].carrier = r, !.port[p].held = r],
             <<ReleasedAct(r, p)>>)

\* `PortReleaseDone`: what reached `r` for it (`n` messages, shipping
\* nothing here) goes first. In Rust each comes in a `PortReleaseMessage`
\* before it, kept apart (`returned`) till this: nothing sees them sooner,
\* so here they come with it.
RReleaseDone(s, r, p, n) ==
    IF ~s.port[p].live
    THEN IF s.retired[r][p] > 0 THEN Res(s, <<>>) ELSE Res(s, <<BadAct(r)>>)
    ELSE IF s.port[p].held # r THEN Res(s, <<BadAct(r)>>)
    ELSE Flush([s EXCEPT !.port[p].held = None,
                         !.port[p].queue = [i \in 1..n |-> {}] \o @], p)

\* `ClosePort`.
RClose(s, r, p) ==
    IF ~s.port[p].live
    THEN IF s.retired[r][p] > 0 THEN Res(s, <<>>) ELSE Res(s, <<BadAct(r)>>)
    ELSE IF r \notin {s.port[p].home, s.port[p].carrier, s.port[p].held}
         THEN Res(s, <<BadAct(r)>>)
    ELSE CloseEnd(s, p, r)

\* `AckPortEpoch`.
RAck(s, r, e) ==
    IF e > s.epoch[r] THEN Res(s, <<BadAct(r)>>)
    ELSE Res([s EXCEPT !.retired[r] = [p \in Ports |-> IF @[p] <= e THEN 0 ELSE @[p]]], <<>>)

\* `renderer_gone`: every end it has, ships or holds is closed; nothing is
\* sent to it.
RGone(s, r) ==
    LET c == CloseAll(s, {p \in Ports : s.port[p].live
                                         /\ r \in {s.port[p].home, s.port[p].carrier, s.port[p].held}}, r)
    IN Res([c.s EXCEPT !.retired[r] = [p \in Ports |-> 0]], SelectSeq(c.acts, LAMBDA a : a.to # r))

(***************************************************************************)
(* The browser, the renderers, and the channels between them.             *)
(***************************************************************************)
VARIABLES
    rt,          \* the router: [port, retired, epoch]
    todo,        \* what its call asked, carried out under its lock (`carry_out`)
    ui,          \* A's window message at the UI thread: "none", "queued", "claimed"
    alive,       \* [Rs -> BOOLEAN]: its process runs
    gone,        \* [Rs -> BOOLEAN]: the browser ran `renderer_gone` for it
    refused,     \* a send was refused (once at most)
    shipped,     \* A sent the message that ships P
    gaveBack,    \* B gave P back (once at most)
    posts,       \* [Rs -> 0..MaxPosts]: what each posted through P-S
    has,         \* [Rs -> SUBSET Ports]: the ends each renderer has
    left,        \* [Rs -> SUBSET Ports]: the ends it closed or gave back itself
    releasing,   \* [Rs -> SUBSET Ports]: ends it gave back, waiting for `PortReleased`
    pend,        \* [Rs -> Nat]: what reached it meanwhile for the one it gives back
    toBrowser,   \* [Rs -> Seq]: each renderer's channel to the browser
    toRenderer,  \* [Rs -> Seq]: the browser's to it
    falseBad,    \* a renderer that behaves was found at fault
    stray,       \* a renderer heard of an end it doesn't have and didn't let go of
    toldClosed,  \* the (renderer, end) pairs the router sent `PortClosed`
    sentToClosed \* the router sent a message for an end to one it told it closed

vars == <<rt, todo, ui, alive, gone, refused, shipped, gaveBack, posts, has, left,
          releasing, pend, toBrowser, toRenderer, falseBad, stray, toldClosed, sentToClosed>>

TypeOK ==
    /\ ui \in {"none", "queued", "claimed"}
    /\ alive \in [Rs -> BOOLEAN]
    /\ gone \in [Rs -> BOOLEAN]
    /\ posts \in [Rs -> 0..MaxPosts]
    /\ has \in [Rs -> SUBSET Ports]
    /\ left \in [Rs -> SUBSET Ports]
    /\ releasing \in [Rs -> SUBSET Ports]
    /\ \A p \in Ports : rt.port[p].live \/ rt.port[p] = Dead

\* The end A hasn't sent yet.
Pocket(r) == IF r = "A" /\ ~shipped THEN {"P"} ELSE {}

Init ==
    /\ rt = [port |-> [p \in Ports |-> CASE p = "E1" -> With("A")
                                         [] p = "E2" -> With("B")
                                         [] p = "S" -> With("A")
                                         [] p = "P" -> Shipped("A")],
             retired |-> [r \in Rs |-> [p \in Ports |-> 0]],
             epoch |-> [r \in Rs |-> 0]]
    /\ todo = <<>>
    /\ ui = "none"
    /\ alive = [r \in Rs |-> TRUE]
    /\ gone = [r \in Rs |-> FALSE]
    /\ refused = FALSE
    /\ shipped = FALSE
    /\ gaveBack = FALSE
    /\ posts = [r \in Rs |-> 0]
    /\ has = [r \in Rs |-> IF r = "A" THEN {"E1", "S"} ELSE {"E2"}]
    /\ left = [r \in Rs |-> {}]
    /\ releasing = [r \in Rs |-> {}]
    /\ pend = [r \in Rs |-> 0]
    /\ toBrowser = [r \in Rs |-> <<>>]
    /\ toRenderer = [r \in Rs |-> <<>>]
    /\ falseBad = FALSE
    /\ stray = FALSE
    /\ toldClosed = {}
    /\ sentToClosed = FALSE

ToB(k, port, ships, n) == [k |-> k, port |-> port, ships |-> ships, n |-> n]
ToR(k, port, ships, epoch) == [k |-> k, port |-> port, ships |-> ships, epoch |-> epoch]

\* What reaches a renderer whose process runs; to one that died, nothing.
Reaching(r, m) == IF alive[r] THEN [toRenderer EXCEPT ![r] = Append(@, m)] ELSE toRenderer

\* What a send to `r` may do: through the router's way (`routed`, which a
\* renderer seen gone has left) or a frame's sender.
Outcomes(r, routed) ==
    IF gone[r] /\ routed THEN {"gone"}
    ELSE IF alive[r] THEN {"sent"} \cup (IF refused THEN {} ELSE {"refused"})
    ELSE {"sent", "gone"}

\* A ships P (`PortBridge::export` of the end it made, then the message).
AShip ==
    /\ ~shipped
    /\ Carrier = "port" => "E1" \in has["A"]
    /\ shipped' = TRUE
    /\ toBrowser' = [toBrowser EXCEPT !["A"] = Append(@,
           IF Carrier = "port" THEN ToB("post", "E1", {"P"}, 0) ELSE ToB("route", None, {"P"}, 0))]
    /\ UNCHANGED <<rt, todo, ui, alive, gone, refused, gaveBack, posts, has, left,
                   releasing, pend, toRenderer, falseBad, stray, toldClosed, sentToClosed>>

RendererPost(r, p) ==
    /\ alive[r] /\ p \in has[r] \cap {"P", "S"} /\ posts[r] < MaxPosts
    /\ posts' = [posts EXCEPT ![r] = @ + 1]
    /\ toBrowser' = [toBrowser EXCEPT ![r] = Append(@, ToB("post", p, {}, 0))]
    /\ UNCHANGED <<rt, todo, ui, alive, gone, refused, shipped, gaveBack, has, left,
                   releasing, pend, toRenderer, falseBad, stray, toldClosed, sentToClosed>>

RendererClose(r, p) ==
    /\ alive[r] /\ p \in has[r] \cap {"P", "S"}
    /\ has' = [has EXCEPT ![r] = @ \ {p}]
    /\ left' = [left EXCEPT ![r] = @ \cup {p}]
    /\ toBrowser' = [toBrowser EXCEPT ![r] = Append(@, ToB("close", p, {}, 0))]
    /\ UNCHANGED <<rt, todo, ui, alive, gone, refused, shipped, gaveBack, posts,
                   releasing, pend, toRenderer, falseBad, stray, toldClosed, sentToClosed>>

\* B gives P back in a message through E2 (`PortBridge::export` of an end
\* it has: `ReleasePort`, then the message).
GiveBack ==
    /\ alive["B"] /\ ~gaveBack /\ {"P", "E2"} \subseteq has["B"]
    /\ gaveBack' = TRUE
    /\ has' = [has EXCEPT !["B"] = @ \ {"P"}]
    /\ left' = [left EXCEPT !["B"] = @ \cup {"P"}]
    /\ releasing' = [releasing EXCEPT !["B"] = @ \cup {"P"}]
    /\ toBrowser' = [toBrowser EXCEPT !["B"] =
           @ \o <<ToB("release", "P", {}, 0), ToB("post", "E2", {"P"}, 0)>>]
    /\ UNCHANGED <<rt, todo, ui, alive, gone, refused, shipped, posts, pend,
                   toRenderer, falseBad, stray, toldClosed, sentToClosed>>

BDies ==
    /\ alive["B"]
    /\ alive' = [alive EXCEPT !["B"] = FALSE]
    /\ toRenderer' = [toRenderer EXCEPT !["B"] = <<>>]
    /\ UNCHANGED <<rt, todo, ui, gone, refused, shipped, gaveBack, posts, has, left,
                   releasing, pend, toBrowser, falseBad, stray, toldClosed, sentToClosed>>

\* The renderer takes the router's next message (`PortBridge::on_message`).
RendererRecv(r) ==
    /\ alive[r] /\ toRenderer[r] # <<>>
    /\ LET m == Head(toRenderer[r]) IN
       /\ toRenderer' = [toRenderer EXCEPT ![r] = Tail(@)]
       /\ CASE m.k = "msg" ->
                 IF m.port \in releasing[r] THEN
                    \* Goes back with the end.
                    /\ pend' = [pend EXCEPT ![r] = @ + 1]
                    /\ UNCHANGED <<has, left, releasing, toBrowser, stray>>
                 ELSE IF m.port \in has[r] THEN
                    /\ has' = [has EXCEPT ![r] = @ \cup m.ships]
                    /\ UNCHANGED <<left, releasing, pend, toBrowser, stray>>
                 ELSE IF m.port \in left[r] THEN
                    \* Closed as it came: the ends it ships are nobody's.
                    /\ left' = [left EXCEPT ![r] = @ \cup m.ships]
                    /\ toBrowser' = [toBrowser EXCEPT ![r] = @ \o
                           [i \in 1..Len(InOrder(m.ships)) |-> ToB("close", InOrder(m.ships)[i], {}, 0)]]
                    /\ UNCHANGED <<has, releasing, pend, stray>>
                 ELSE
                    /\ stray' = TRUE
                    /\ UNCHANGED <<has, left, releasing, pend, toBrowser>>
            [] m.k = "event" ->
                 /\ has' = [has EXCEPT ![r] = @ \cup m.ships]
                 /\ UNCHANGED <<left, releasing, pend, toBrowser, stray>>
            [] m.k = "closed" ->
                 /\ stray' = (stray \/ m.port \notin has[r] \cup left[r] \cup Pocket(r))
                 /\ has' = [has EXCEPT ![r] = @ \ {m.port}]
                 /\ releasing' = [releasing EXCEPT ![r] = @ \ {m.port}]
                 /\ pend' = IF m.port \in releasing[r] THEN [pend EXCEPT ![r] = 0] ELSE pend
                 \* Acked once its threads are past it (the barrier): nothing
                 \* of it follows the ack.
                 /\ toBrowser' = IF m.epoch > 0
                                 THEN [toBrowser EXCEPT ![r] = Append(@, ToB("ack", None, {}, m.epoch))]
                                 ELSE toBrowser
                 /\ UNCHANGED left
            [] m.k = "released" ->
                 \* Unanswered when nothing of it is being given back here.
                 IF m.port \in releasing[r] THEN
                    /\ toBrowser' = [toBrowser EXCEPT ![r] = Append(@, ToB("done", m.port, {}, pend[r]))]
                    /\ releasing' = [releasing EXCEPT ![r] = @ \ {m.port}]
                    /\ pend' = [pend EXCEPT ![r] = 0]
                    /\ UNCHANGED <<has, left, stray>>
                 ELSE UNCHANGED <<has, left, releasing, pend, toBrowser, stray>>
    /\ UNCHANGED <<rt, todo, ui, alive, gone, refused, shipped, gaveBack, posts,
                   falseBad, toldClosed, sentToClosed>>

\* The router's lock is free: no call's actions are being carried out.
Free == todo = <<>>

\* The browser takes a renderer's next message (its IO thread).
BrowserRecv(r) ==
    /\ Free /\ toBrowser[r] # <<>>
    /\ LET m == Head(toBrowser[r])
           res == CASE m.k = "post" -> RPost(rt, r, m.port, m.ships)
                    [] m.k = "close" -> RClose(rt, r, m.port)
                    [] m.k = "release" -> RRelease(rt, r, m.port)
                    [] m.k = "done" -> RReleaseDone(rt, r, m.port, m.n)
                    [] m.k = "ack" -> RAck(rt, r, m.n)
                    [] m.k = "route" -> Res(rt, <<>>)
       IN /\ rt' = res.s
          /\ todo' = res.acts
          \* A window's message goes on to the UI thread.
          /\ ui' = IF m.k = "route" THEN "queued" ELSE ui
    /\ toBrowser' = [toBrowser EXCEPT ![r] = Tail(@)]
    /\ UNCHANGED <<alive, gone, refused, shipped, gaveBack, posts, has, left, releasing,
                   pend, toRenderer, falseBad, stray, toldClosed, sentToClosed>>

\* Its channel has ended, after all it sent.
BrowserGone(r) ==
    /\ Free /\ ~alive[r] /\ ~gone[r] /\ toBrowser[r] = <<>>
    /\ gone' = [gone EXCEPT ![r] = TRUE]
    /\ LET res == RGone(rt, r) IN rt' = res.s /\ todo' = res.acts
    /\ UNCHANGED <<ui, alive, refused, shipped, gaveBack, posts, has, left, releasing,
                   pend, toBrowser, toRenderer, falseBad, stray, toldClosed, sentToClosed>>

\* `carry_out`: the next of what the call asked. A message sent, its ports
\* are with its renderer, what waited for them following it before the
\* rest; not sent, they are dropped.
BrowserAct ==
    /\ todo # <<>>
    /\ LET a == Head(todo) IN
       CASE a.k = "msg" ->
              \E out \in Outcomes(a.to, TRUE) :
                 LET next == IF out = "sent"
                             THEN (IF AtEmit THEN Res(rt, <<>>) ELSE RArrive(rt, a.to, a.ships))
                             ELSE (IF Mutation = "arrive_unsent" THEN Res(rt, <<>>)
                                   ELSE RDropped(rt, a.ships))
                 IN /\ sentToClosed' = (sentToClosed \/ <<a.to, a.port>> \in toldClosed)
                    /\ toRenderer' = IF out = "sent" THEN Reaching(a.to, ToR("msg", a.port, a.ships, 0))
                                     ELSE toRenderer
                    /\ refused' = (refused \/ out = "refused")
                    /\ rt' = next.s
                    /\ todo' = next.acts \o Tail(todo)
                    /\ UNCHANGED <<falseBad, toldClosed>>
         [] a.k \in {"closed", "released"} ->
              /\ toRenderer' = IF gone[a.to] THEN toRenderer
                               ELSE Reaching(a.to, ToR(a.k, a.port, {}, a.epoch))
              /\ toldClosed' = IF a.k = "closed" THEN toldClosed \cup {<<a.to, a.port>>} ELSE toldClosed
              /\ todo' = Tail(todo)
              /\ UNCHANGED <<rt, refused, sentToClosed, falseBad>>
         [] a.k = "bad" ->
              /\ falseBad' = TRUE
              /\ todo' = Tail(todo)
              /\ UNCHANGED <<rt, refused, sentToClosed, toRenderer, toldClosed>>
    /\ UNCHANGED <<ui, alive, gone, shipped, gaveBack, posts, has, left, releasing,
                   pend, toBrowser, stray>>

\* The UI thread takes A's window message: its ports are claimed
\* (`claim_checked`).
UIClaim ==
    /\ Free /\ ui = "queued"
    /\ IF ShipsOk(rt, "A", {"P"})
       THEN /\ rt' = Claim(rt, {"P"})
            /\ ui' = "claimed"
            /\ UNCHANGED falseBad
       ELSE /\ falseBad' = TRUE
            /\ ui' = "none"
            /\ UNCHANGED rt
    /\ UNCHANGED <<todo, alive, gone, refused, shipped, gaveBack, posts, has, left,
                   releasing, pend, toBrowser, toRenderer, stray, toldClosed, sentToClosed>>

\* ... and delivers it to B's frame under the router's lock
\* (`deliver_and_arrive`): to a renderer seen gone, or not sent, its ports
\* are dropped. The mutations are the ways it was: ports arrived whatever
\* the send did ("arrive_unsent"), or arrived and then were dropped
\* ("arrive_before_send"); or one seen gone is sent to ("arrive_at_gone").
UIDeliver ==
    /\ Free /\ ui = "claimed"
    /\ ui' = "none"
    /\ IF gone["B"] /\ Mutation # "arrive_at_gone"
       THEN LET res == RDropped(rt, {"P"})
            IN /\ rt' = res.s /\ todo' = res.acts
               /\ UNCHANGED <<toRenderer, refused>>
       ELSE \E out \in Outcomes("B", FALSE) :
              LET arrived == RArrive(rt, "B", {"P"})
                  next == IF out = "sent" \/ Mutation = "arrive_unsent" THEN arrived
                          ELSE IF Mutation = "arrive_before_send"
                          THEN LET d == RDropped(arrived.s, {"P"}) IN Res(d.s, arrived.acts \o d.acts)
                          ELSE RDropped(rt, {"P"})
              IN /\ toRenderer' = IF out = "sent" THEN Reaching("B", ToR("event", None, {"P"}, 0))
                                  ELSE toRenderer
                 /\ refused' = (refused \/ out = "refused")
                 /\ rt' = next.s /\ todo' = next.acts
    /\ UNCHANGED <<alive, gone, shipped, gaveBack, posts, has, left, releasing, pend,
                   toBrowser, falseBad, stray, toldClosed, sentToClosed>>

Next ==
    \/ AShip
    \/ \E r \in Rs, p \in Ports : RendererPost(r, p) \/ RendererClose(r, p)
    \/ GiveBack
    \/ BDies
    \/ \E r \in Rs : RendererRecv(r) \/ BrowserRecv(r) \/ BrowserGone(r)
    \/ BrowserAct
    \/ UIClaim
    \/ UIDeliver

Spec == Init /\ [][Next]_vars

\* Nothing is on its way: no call's actions left, no message in a channel
\* to a renderer that runs or from any, and each that died seen gone.
Quiescent ==
    /\ todo = <<>> /\ ui = "none"
    /\ \A r \in Rs : /\ toBrowser[r] = <<>>
                     /\ alive[r] => toRenderer[r] = <<>>
                     /\ ~alive[r] => gone[r]

Holds(r) == has[r] \cup Pocket(r)

PipesWholeOrClosed ==
    Quiescent =>
        /\ \A r \in Rs : alive[r] => \A p \in has[r] :
               /\ rt.port[p].live /\ rt.port[p].home = r /\ rt.port[p].held = None
               /\ \E r2 \in Rs : alive[r2] /\ Peer(p) \in Holds(r2)
        /\ \A p \in Ports : rt.port[p].live => \E r \in Rs : alive[r] /\ p \in Holds(r)

NothingToClosedPort == ~stray /\ ~sentToClosed

NoFalseBadMessage == ~falseBad

ReclaimedWhenQuiescent ==
    Quiescent => \A r \in Rs, p \in Ports : rt.retired[r][p] = 0

=============================================================================
