------------------------------- MODULE Getter -------------------------------
(***************************************************************************)
(* A getter across a channel (ipc's getter): the end that attaches no      *)
(* handles (a renderer, the sender) sends bytes it keeps under a number;   *)
(* the other end (the browser, the puller) pulls them as often as it       *)
(* likes, each pull a pipe of its own, and lets the getter go once, after  *)
(* which the sender lets the bytes go.                                     *)
(*                                                                         *)
(* The sender numbers its getters each past the last and names each in one *)
(* message: a number named again, or lower, is a bad message (two handles  *)
(* of one getter would let it go twice). The puller numbers its pulls the  *)
(* same way, each a new pipe, and asks only of a getter it holds. A pull   *)
(* has the bytes it asked for from when it is asked, so a getter let go    *)
(* while a pull of it is on its way still gives all of it, and no more: a  *)
(* piece past what it asked is a bad message. What happens in a pipe is    *)
(* Pipe.tla's: here a pull is written in pieces, then ended.               *)
(*                                                                         *)
(* `Hostile` lets the sender's end name any number, write to and end any   *)
(* pull at any time, as a renderer that is not ours would. `Mutation`      *)
(* takes one part out; check.py lists the counterexample each must give.   *)
(***************************************************************************)
EXTENDS Integers, Sequences, FiniteSets

CONSTANTS
    Getters,    \* the getters the sender names (a hostile sender: messages)
    Pulls,      \* the pulls the puller makes
    Pieces,     \* the pieces each pull is written in
    Hostile,    \* the sender's end names and ends whatever it likes
    Mutation    \* "none", or the part of the protocol taken out

Mutations == {"none", "number_again", "no_reuse_check", "pull_after_release",
              "pipe_number_again", "bytes_at_write", "no_release", "no_len_check"}

ASSUME Getters \in Nat /\ Pulls \in Nat /\ Pieces \in Nat \ {0}
ASSUME Hostile \in BOOLEAN /\ Mutation \in Mutations

(* What a sender that is not ours may name: the numbers there are, and one *)
(* past them.                                                              *)
Numbers == 0..Getters
Pipes == 0..Pulls

VARIABLES
    alive,       \* the channel is up
    named,       \* the sender: the getters it named (a hostile one: messages)
    nextGetter,  \* the sender: the next getter's number
    kept,        \* the sender: the getters whose bytes it keeps
    writing,     \* the sender: the pulls it writes, with the pieces left
    nextAsked,   \* the sender: one past the highest pipe it was asked for
    nextSeen,    \* the puller: the lowest number the next getter may have
    held,        \* the puller: the getters it holds
    released,    \* the puller: the getters it let go
    taken,       \* the puller: how many times it took each number
    made,        \* the puller: the pulls it made
    nextPipe,    \* the puller: the next pull's pipe
    pulling,     \* the puller: its pulls not yet ended, with the pieces come
    toPuller,    \* messages on their way to the puller, in order
    toSender,    \* messages on their way to the sender, in order
    short,       \* a pull of ours ended with fewer pieces than it is
    senderBad,   \* the sender took a message for a bad one
    pullerBad    \* the puller did

vars == <<alive, named, nextGetter, kept, writing, nextAsked, nextSeen, held, released,
          taken, made, nextPipe, pulling, toPuller, toSender, short, senderBad, pullerBad>>

Init ==
    /\ alive = TRUE
    /\ named = 0
    /\ nextGetter = 0
    /\ kept = {}
    /\ writing = {}
    /\ nextAsked = 0
    /\ nextSeen = 0
    /\ held = {}
    /\ released = {}
    /\ taken = [n \in Numbers |-> 0]
    /\ made = 0
    /\ nextPipe = 0
    /\ pulling = {}
    /\ toPuller = <<>>
    /\ toSender = <<>>
    /\ short = FALSE
    /\ senderBad = FALSE
    /\ pullerBad = FALSE

Msg(type, n, p) == [type |-> type, n |-> n, pipe |-> p]

(* The sender sends a message that names a getter: its bytes kept here.    *)
Name ==
    /\ alive /\ ~Hostile /\ named < Getters
    /\ named' = named + 1
    /\ kept' = kept \cup {nextGetter}
    /\ toPuller' = Append(toPuller, Msg("name", nextGetter, 0))
    /\ nextGetter' = IF Mutation = "number_again" /\ named = 0 THEN nextGetter
                     ELSE nextGetter + 1
    /\ UNCHANGED <<alive, writing, nextAsked, nextSeen, held, released, taken, made,
                   nextPipe, pulling, toSender, short, senderBad, pullerBad>>

(* The puller takes the next message from the sender.                      *)
PullerReceive ==
    /\ alive /\ toPuller # <<>>
    /\ LET m == Head(toPuller) IN
        /\ toPuller' = Tail(toPuller)
        /\ IF m.type = "name" THEN
               IF m.n < nextSeen /\ Mutation # "no_reuse_check" THEN
                   /\ pullerBad' = TRUE
                   /\ UNCHANGED <<nextSeen, held, taken, pulling, short>>
               ELSE
                   /\ nextSeen' = IF m.n + 1 > nextSeen THEN m.n + 1 ELSE nextSeen
                   /\ held' = held \cup {m.n}
                   /\ taken' = [taken EXCEPT ![m.n] = @ + 1]
                   /\ UNCHANGED <<pulling, short, pullerBad>>
           ELSE IF m.pipe >= nextPipe THEN
               \* A pull never made.
               /\ pullerBad' = TRUE
               /\ UNCHANGED <<nextSeen, held, taken, pulling, short>>
           ELSE IF m.type = "piece" THEN
               IF /\ \E p \in pulling : p.pipe = m.pipe /\ p.come >= Pieces
                  /\ Mutation # "no_len_check" THEN
                   \* Past what the pull asked.
                   /\ pullerBad' = TRUE
                   /\ UNCHANGED <<nextSeen, held, taken, pulling, short>>
               ELSE
                   \* One more piece of a pull; for one that is over, let go.
                   /\ pulling' = {IF p.pipe = m.pipe THEN [p EXCEPT !.come = @ + 1] ELSE p
                                  : p \in pulling}
                   /\ UNCHANGED <<nextSeen, held, taken, short, pullerBad>>
           ELSE
               \* The end of a pull; a second is let go.
               /\ pulling' = {p \in pulling : p.pipe # m.pipe}
               /\ short' = (short \/ \E p \in pulling : p.pipe = m.pipe /\ p.come < Pieces)
               /\ UNCHANGED <<nextSeen, held, taken, pullerBad>>
    /\ alive' = ~pullerBad'
    /\ UNCHANGED <<named, nextGetter, kept, writing, nextAsked, released, made, nextPipe,
                   toSender, senderBad>>

(* The puller pulls a getter it holds: a new pipe.                         *)
Pull ==
    /\ alive /\ made < Pulls
    /\ \E g \in held \cup (IF Mutation = "pull_after_release" THEN released ELSE {}) :
        /\ toSender' = Append(toSender, Msg("read", g, nextPipe))
        /\ pulling' = pulling \cup {[pipe |-> nextPipe, come |-> 0]}
    /\ made' = made + 1
    /\ nextPipe' = IF Mutation = "pipe_number_again" /\ made = 1 THEN nextPipe
                   ELSE nextPipe + 1
    /\ UNCHANGED <<alive, named, nextGetter, kept, writing, nextAsked, nextSeen, held,
                   released, taken, toPuller, short, senderBad, pullerBad>>

(* The puller lets a getter go, once: its last clone went, whether or not  *)
(* a pull of it is on its way.                                             *)
Release ==
    /\ alive
    /\ \E g \in held :
        /\ held' = held \ {g}
        /\ released' = released \cup {g}
        /\ toSender' = IF Mutation = "no_release" THEN toSender
                       ELSE Append(toSender, Msg("released", g, 0))
    /\ UNCHANGED <<alive, named, nextGetter, kept, writing, nextAsked, nextSeen, taken,
                   made, nextPipe, pulling, toPuller, short, senderBad, pullerBad>>

(* The sender takes the next message from the puller.                      *)
SenderReceive ==
    /\ alive /\ toSender # <<>>
    /\ LET m == Head(toSender) IN
        /\ toSender' = Tail(toSender)
        /\ IF Hostile THEN
               \* A sender's end that is not ours makes of it what it likes.
               UNCHANGED <<kept, writing, nextAsked, senderBad>>
           ELSE IF m.n \notin kept THEN
               \* A getter it doesn't have.
               /\ senderBad' = TRUE
               /\ UNCHANGED <<kept, writing, nextAsked>>
           ELSE IF m.type = "released" THEN
               /\ kept' = kept \ {m.n}
               /\ UNCHANGED <<writing, nextAsked, senderBad>>
           ELSE IF m.pipe < nextAsked THEN
               \* A pipe's number used again.
               /\ senderBad' = TRUE
               /\ UNCHANGED <<kept, writing, nextAsked>>
           ELSE
               \* The pull has its bytes from now.
               /\ nextAsked' = m.pipe + 1
               /\ writing' = writing \cup {[pipe |-> m.pipe, getter |-> m.n, left |-> Pieces]}
               /\ UNCHANGED <<kept, senderBad>>
    /\ alive' = ~senderBad'
    /\ UNCHANGED <<named, nextGetter, nextSeen, held, released, taken, made, nextPipe,
                   pulling, toPuller, short, pullerBad>>

(* The sender writes a piece of a pull, or, with none left, ends it.       *)
Write ==
    /\ alive /\ ~Hostile
    /\ \E w \in writing :
        IF w.left = 0 \/ (Mutation = "bytes_at_write" /\ w.getter \notin kept) THEN
            \* Done; or (taken out) the bytes are looked for as they are
            \* written, and are gone.
            /\ writing' = writing \ {w}
            /\ toPuller' = Append(toPuller, Msg("end", 0, w.pipe))
        ELSE
            /\ writing' = (writing \ {w}) \cup {[w EXCEPT !.left = @ - 1]}
            /\ toPuller' = Append(toPuller, Msg("piece", 0, w.pipe))
    /\ UNCHANGED <<alive, named, nextGetter, kept, nextAsked, nextSeen, held, released,
                   taken, made, nextPipe, pulling, toSender, short, senderBad, pullerBad>>

(* A sender's end that is not ours: names any number, writes to and ends   *)
(* any pull, at any time (`Getters + Pieces` messages, enough to name one  *)
(* and write past it; a few at once at most).                              *)
HostileSend ==
    /\ alive /\ Hostile /\ named < Getters + Pieces /\ Len(toPuller) < 2
    /\ named' = named + 1
    /\ \/ \E n \in Numbers : toPuller' = Append(toPuller, Msg("name", n, 0))
       \/ \E p \in Pipes : toPuller' = Append(toPuller, Msg("piece", 0, p))
       \/ \E p \in Pipes : toPuller' = Append(toPuller, Msg("end", 0, p))
    /\ UNCHANGED <<alive, nextGetter, kept, writing, nextAsked, nextSeen, held, released,
                   taken, made, nextPipe, pulling, toSender, short, senderBad, pullerBad>>

(* Either process goes, or the channel is closed.                          *)
Cut ==
    /\ alive
    /\ alive' = FALSE
    /\ UNCHANGED <<named, nextGetter, kept, writing, nextAsked, nextSeen, held, released,
                   taken, made, nextPipe, pulling, toPuller, toSender, short, senderBad,
                   pullerBad>>

Next == Name \/ PullerReceive \/ Pull \/ Release \/ SenderReceive \/ Write \/ HostileSend
        \/ Cut

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------

Message == [type : {"name", "read", "released", "piece", "end"}, n : Numbers, pipe : Pipes]

TypeOK ==
    /\ alive \in BOOLEAN
    /\ named \in 0..(Getters + Pieces)
    /\ nextGetter \in 0..Getters
    /\ kept \subseteq Numbers
    /\ writing \subseteq [pipe : Pipes, getter : Numbers, left : 0..Pieces]
    /\ nextAsked \in 0..(Pulls + 1)
    /\ nextSeen \in 0..(Getters + 1)
    /\ held \subseteq Numbers
    /\ released \subseteq Numbers
    /\ taken \in [Numbers -> Nat]
    /\ made \in 0..Pulls
    /\ nextPipe \in 0..Pulls
    /\ pulling \subseteq [pipe : Pipes, come : Nat]
    /\ toPuller \in Seq(Message)
    /\ toSender \in Seq(Message)
    /\ short \in BOOLEAN
    /\ senderBad \in BOOLEAN
    /\ pullerBad \in BOOLEAN

(* Ends of ours never take each other's messages for bad ones.             *)
NoFalseBad == ~Hostile => (~senderBad /\ ~pullerBad)

(* The puller takes each number once, whatever the sender's end names: it  *)
(* never has two handles of one getter, to let it go twice.                *)
OneHandle == \A n \in Numbers : taken[n] <= 1

(* A pull of ours gives all of its bytes, even of a getter let go while it *)
(* was on its way.                                                         *)
WholePulls == ~Hostile => ~short

(* Whatever the sender's end writes, a pull is given no more than it       *)
(* asked.                                                                  *)
NoPastAsked == \A p \in pulling : p.come <= Pieces

(* What the puller holds, the sender keeps.                                *)
Kept == ~Hostile => held \subseteq kept

(* Once the puller let every getter go and the sender heard, the sender    *)
(* keeps none.                                                             *)
LetGo ==
    (~Hostile /\ alive /\ held = {} /\ toPuller = <<>> /\ toSender = <<>>) => kept = {}

=============================================================================
