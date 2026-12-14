------------------------------ MODULE Requests ------------------------------
(***************************************************************************)
(* Requests that wait for an answer across a channel, and what makes each  *)
(* end in one result, either way: the side that asks (a renderer's thread, *)
(* one call at a time as its sync calls are or, `Async`, many at once as   *)
(* its loads are; or the browser, of a renderer) keeps each call by its    *)
(* number, of one count, in the table of its kind (base's SyncReplies; the *)
(* others each kind's own, which gives the same guarantees; the browser's  *)
(* in its tabs and its IO thread's services): `Tables` of them. The        *)
(* channel each way refuses a message too long, and ends. The side that    *)
(* answers holds a responder for each request it took (protocol's          *)
(* Responder): it sends a part of the answer (a redirect, a response's     *)
(* head), or answers, or the channel refuses the part or the answer, or it *)
(* lets the request go; the last two send a failure, of fixed size, in the *)
(* answer's place, which goes to the table of its kind (the renderer finds *)
(* it by its worker and kind, the browser by its owner). The side that     *)
(* asks gives up as its local root goes or it shuts down, or cancels; the  *)
(* side that answers then lets the request go saying nothing (forgets it). *)
(* The channel's end is told to every table: the browser tells every tab a *)
(* renderer went (one it let go of too), as a tab may wait on a renderer   *)
(* it has no frame in (a navigation that renderer began).                  *)
(*                                                                         *)
(* What must hold: a call takes one result, its own, an answer or a        *)
(* failure (a part ends nothing); no call waits for an answer nothing will *)
(* send; a table holds only calls that wait; and once the channel is over  *)
(* every table is empty. `Mutation` takes one part out; check.py lists the *)
(* counterexample each must give.                                          *)
(*                                                                         *)
(* The Rust it describes, and its SHA-256 when the model was last read     *)
(* against it (`python3 scripts/sanity.py tla` checks them; after reading  *)
(* the model again, `python3 scripts/sanity.py tla --update` writes them): *)
(***************************************************************************)
\* describes crates/protocol/src/request.rs sha256:807065ed961470d6f729326c744b828520d08c1c62eb61855bf82839395d8de9
\* describes crates/base/src/sequence_manager/sync_replies.rs sha256:e95eca622bdb47085e52f26d6721066ad0fb17366e29f4dce350347363516e4f
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Calls,      \* how many calls the side that asks makes
    Async,      \* whether it makes one before the one before is over
    Tables,     \* how many tables it keeps them in
    Mutation

Mutations == {"none", "register_after_send", "not_sent_waits", "no_drop_failure",
              "no_refused_failure", "keep_late_answers", "give_up_keeps_call",
              "close_keeps_table", "reused_number", "no_refused_part_failure",
              "part_ends_call", "forget_while_waiting", "failure_to_another_table",
              "end_told_to_one_table"}

ASSUME Mutation \in Mutations /\ Calls \in Nat /\ Async \in BOOLEAN /\ Tables \in Nat \ {0}

CallIds == 1..Calls
TableIds == 1..Tables
(* The table of each call's kind, in turn.                                 *)
Home(c) == ((c - 1) % Tables) + 1
(* A table's slot for a call that has no answer yet (a record, as TLC      *)
(* compares records only with records).                                   *)
Unanswered == [call |-> 0, kind |-> "unanswered"]

(* The number a call goes by on the wire: its own, unless they are reused. *)
Number(c) == IF Mutation = "reused_number" THEN 1 ELSE c

VARIABLES
    phase,      \* each call's: idle, sending, sent (not registered yet), waiting, over
    table,      \* each table's calls that wait, by number: [table |-> [number |-> answer or Unanswered]]
    toBrowser,  \* the requests on their way, in order (to the side that answers)
    held,       \* the calls the side that answers holds a responder for
    parted,     \* the calls a part of whose answer it sent (one each, to bound the model)
    toRenderer, \* the parts, answers and failures on their way, in order (to the side that asks)
    taken,      \* what each call ended with: a sequence of results
    closed,     \* the channel is over
    told        \* the tables told it is

vars == <<phase, table, toBrowser, held, parted, toRenderer, taken, closed, told>>

Results == [call: CallIds, kind: {"answer", "failed"}] \cup [call: {0}, kind: {"gone", "not_sent"}]
Parts == [call: CallIds, kind: {"part"}]

TypeOK ==
    /\ phase \in [CallIds -> {"idle", "sending", "sent", "waiting", "over"}]
    /\ DOMAIN table = TableIds
    /\ \A t \in TableIds : DOMAIN table[t] \subseteq {Number(c) : c \in CallIds}
    /\ \A t \in TableIds : \A n \in DOMAIN table[t] : table[t][n] \in Results \cup {Unanswered}
    /\ held \subseteq CallIds
    /\ parted \subseteq CallIds
    /\ \A i \in 1..Len(toBrowser) : toBrowser[i] \in CallIds
    /\ \A i \in 1..Len(toRenderer) : toRenderer[i] \in Results \cup Parts
    /\ taken \in [CallIds -> Seq(Results)]
    /\ closed \in BOOLEAN
    /\ told \subseteq TableIds

Init ==
    /\ phase = [c \in CallIds |-> "idle"]
    /\ table = [t \in TableIds |-> <<>>]
    /\ toBrowser = <<>>
    /\ held = {}
    /\ parted = {}
    /\ toRenderer = <<>>
    /\ taken = [c \in CallIds |-> <<>>]
    /\ closed = FALSE
    /\ told = {}

(* A function with `n` mapped to `v` added, or replaced.                   *)
Put(f, n, v) == [m \in DOMAIN f \cup {n} |-> IF m = n THEN v ELSE f[m]]
(* A function without `n`.                                                 *)
Without(f, n) == [m \in DOMAIN f \ {n} |-> f[m]]
(* The tables, with call `c`'s number mapped to `v` in its own.             *)
PutCall(c, v) == [table EXCEPT ![Home(c)] = Put(@, Number(c), v)]
(* The tables, without call `c`'s number in its own.                        *)
WithoutCall(c) == [table EXCEPT ![Home(c)] = Without(@, Number(c))]

(* The call `c` ends with `result`, not on its own wire message.           *)
End(c, kind) ==
    /\ phase' = [phase EXCEPT ![c] = "over"]
    /\ taken' = [taken EXCEPT ![c] = Append(@, [call |-> 0, kind |-> kind])]

(* The side that asks makes its next call (a sync one once the one before *)
(* is over): it registers the call's number, then sends it.                *)
Ask(c) ==
    /\ phase[c] = "idle"
    /\ Async \/ \A d \in CallIds : d < c => phase[d] = "over"
    /\ phase' = [phase EXCEPT ![c] = "sending"]
    \* Not once the channel is over: nothing would answer it.
    /\ table' = IF Mutation = "register_after_send" \/ closed THEN table ELSE PutCall(c, Unanswered)
    /\ UNCHANGED <<toBrowser, held, parted, toRenderer, taken, closed, told>>

(* The channel takes the request, or refuses it (too long), or is over:    *)
(* a call not sent ends at once, its number forgotten.                     *)
Send(c) ==
    /\ phase[c] = "sending"
    /\ \/ /\ ~closed
          /\ toBrowser' = Append(toBrowser, c)
          /\ phase' = [phase EXCEPT ![c] = IF Mutation = "register_after_send" THEN "sent" ELSE "waiting"]
          /\ UNCHANGED <<table, taken>>
       \/ /\ Mutation = "not_sent_waits"
          /\ phase' = [phase EXCEPT ![c] = "waiting"]
          /\ UNCHANGED <<toBrowser, table, taken>>
       \/ /\ Mutation # "not_sent_waits"
          /\ \E kind \in {"not_sent", "gone"} :
                /\ kind = "gone" <=> closed
                /\ End(c, kind)
          /\ table' = WithoutCall(c)
          /\ UNCHANGED toBrowser
    /\ UNCHANGED <<held, parted, toRenderer, closed, told>>

(* Registered after it was sent: what answered it meanwhile was dropped.   *)
Register(c) ==
    /\ phase[c] = "sent"
    /\ phase' = [phase EXCEPT ![c] = "waiting"]
    /\ table' = PutCall(c, Unanswered)
    /\ UNCHANGED <<toBrowser, held, parted, toRenderer, taken, closed, told>>

(* The side that answers takes a request: a responder for it.              *)
Receive ==
    /\ toBrowser # <<>>
    /\ held' = held \cup {Head(toBrowser)}
    /\ toBrowser' = Tail(toBrowser)
    /\ UNCHANGED <<phase, table, parted, toRenderer, taken, closed, told>>

(* What its responder sends, if the channel isn't over.                    *)
Reply(msg) == toRenderer' = IF closed THEN toRenderer ELSE Append(toRenderer, msg)

(* It answers; an answer the channel refuses is told as a failure.         *)
Answer(c) ==
    /\ c \in held
    /\ held' = held \ {c}
    /\ \/ Reply([call |-> c, kind |-> "answer"])
       \/ /\ Mutation # "no_refused_failure"
          /\ Reply([call |-> c, kind |-> "failed"])
       \/ /\ Mutation = "no_refused_failure"
          /\ UNCHANGED toRenderer
    /\ UNCHANGED <<phase, table, toBrowser, parted, taken, closed, told>>

(* It sends a part of the answer, the request still unanswered; a part the *)
(* channel refuses fails the request, told as an answer refused is.        *)
Part(c) ==
    /\ c \in held
    /\ c \notin parted
    /\ parted' = parted \cup {c}
    /\ \/ /\ Reply([call |-> c, kind |-> "part"])
          /\ UNCHANGED held
       \/ /\ held' = held \ {c}
          /\ IF Mutation = "no_refused_part_failure" THEN UNCHANGED toRenderer
             ELSE Reply([call |-> c, kind |-> "failed"])
    /\ UNCHANGED <<phase, table, toBrowser, taken, closed, told>>

(* The call that asked was given up (it cancelled, or its local root       *)
(* went): the side that answers lets the request go, saying nothing.       *)
Forget(c) ==
    /\ c \in held
    /\ Mutation = "forget_while_waiting" \/ phase[c] = "over"
    /\ held' = held \ {c}
    /\ UNCHANGED <<phase, table, toBrowser, parted, toRenderer, taken, closed, told>>

(* It lets the request go unanswered: dropped, its responder says so.      *)
Drop(c) ==
    /\ c \in held
    /\ held' = held \ {c}
    /\ IF Mutation = "no_drop_failure" THEN UNCHANGED toRenderer
       ELSE Reply([call |-> c, kind |-> "failed"])
    /\ UNCHANGED <<phase, table, toBrowser, parted, taken, closed, told>>

(* The tables an answer or a failure is offered to: every one, each of    *)
(* which looks for it by its number (the browser's IO thread hands it to   *)
(* its owner's, its UI thread asks every tab; the renderer looks in each   *)
(* kind's table of the thread it is for). The numbers being of one count, *)
(* one call's table has it.                                                *)
Offered(msg) ==
    IF Mutation = "failure_to_another_table" /\ msg.kind = "failed"
    THEN TableIds \ {Home(msg.call)}
    ELSE TableIds

(* The side that asks hands an answer to its tables: kept for a call that  *)
(* waits for it and has none, else dropped. A part goes to the call that   *)
(* waits, which waits on.                                                  *)
Deliver ==
    /\ toRenderer # <<>>
    /\ LET msg == Head(toRenderer)
           n == Number(msg.call)
       IN table' = IF msg.kind = "part" /\ Mutation # "part_ends_call" THEN table
                   ELSE [t \in TableIds |->
                           IF t \in Offered(msg) /\ n \in DOMAIN table[t] /\ table[t][n] = Unanswered
                           THEN Put(table[t], n, msg)
                           ELSE IF Mutation = "keep_late_answers" /\ t = Home(msg.call)
                                   /\ n \notin DOMAIN table[t]
                           THEN Put(table[t], n, msg)
                           ELSE table[t]]
    /\ toRenderer' = Tail(toRenderer)
    /\ UNCHANGED <<phase, toBrowser, held, parted, taken, closed, told>>

(* The call takes its answer, which ends it.                               *)
Take(c) ==
    /\ phase[c] = "waiting"
    /\ Number(c) \in DOMAIN table[Home(c)]
    /\ table[Home(c)][Number(c)] # Unanswered
    /\ phase' = [phase EXCEPT ![c] = "over"]
    /\ taken' = [taken EXCEPT ![c] = Append(@, table[Home(c)][Number(c)])]
    /\ table' = WithoutCall(c)
    /\ UNCHANGED <<toBrowser, held, parted, toRenderer, closed, told>>

(* The call gives up: its local root went, or its side shuts down, or the  *)
(* channel is over.                                                        *)
GiveUp(c) ==
    /\ phase[c] = "waiting"
    /\ End(c, "gone")
    /\ table' = IF Mutation = "give_up_keeps_call" THEN table ELSE WithoutCall(c)
    /\ UNCHANGED <<toBrowser, held, parted, toRenderer, closed, told>>

(* The channel is over (the renderer went, or the browser let it go): what *)
(* is on its way goes, and every table is told, and its calls go.          *)
Close ==
    /\ ~closed
    /\ closed' = TRUE
    /\ told' = IF Mutation = "end_told_to_one_table" THEN {1} ELSE TableIds
    /\ toBrowser' = <<>>
    /\ toRenderer' = <<>>
    /\ held' = {}
    /\ table' = IF Mutation = "close_keeps_table" THEN table
                ELSE [t \in TableIds |-> IF t \in told' THEN <<>> ELSE table[t]]
    /\ UNCHANGED <<phase, parted, taken>>

Next ==
    \/ \E c \in CallIds : Ask(c) \/ Send(c) \/ Register(c) \/ Answer(c) \/ Part(c) \/ Forget(c)
                         \/ Drop(c) \/ Take(c) \/ GiveUp(c)
    \/ Receive \/ Deliver \/ Close

Spec == Init /\ [][Next]_vars

(* Each call ends with one result at most.                                 *)
OneResult == \A c \in CallIds : Len(taken[c]) <= 1

(* What a call ends with is an answer or a failure, never a part.          *)
EndsWithResult == \A c \in CallIds : \A i \in 1..Len(taken[c]) :
    taken[c][i].kind # "part"

(* What a call takes is its own call's answer or failure.                  *)
OwnResult == \A c \in CallIds : \A i \in 1..Len(taken[c]) :
    taken[c][i].call \in {0, c}

(* Something will end every call that waits: its answer or failure is in   *)
(* its table or on its way, or the side that answers holds its request, or *)
(* the request is on its way there, or its table was told the channel is   *)
(* over (the call gives up).                                               *)
NoWaitForNothing == \A c \in CallIds :
    phase[c] = "waiting" =>
        \/ Home(c) \in told
        \/ Number(c) \in DOMAIN table[Home(c)] /\ table[Home(c)][Number(c)] # Unanswered
        \/ \E i \in 1..Len(toRenderer) : toRenderer[i].call = c /\ toRenderer[i].kind # "part"
        \/ c \in held
        \/ \E i \in 1..Len(toBrowser) : toBrowser[i] = c

(* A table holds only calls of its kind that wait (or are being sent).     *)
TableHoldsOnlyWaiting == \A t \in TableIds : \A n \in DOMAIN table[t] :
    \E c \in CallIds : Home(c) = t /\ Number(c) = n /\ phase[c] \in {"sending", "waiting"}

(* Once the channel is over, nothing is kept.                              *)
EmptyWhenClosed == closed => \A t \in TableIds : DOMAIN table[t] = {}

=============================================================================
