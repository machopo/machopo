------------------------------ MODULE Requests ------------------------------
(***************************************************************************)
(* Requests that wait for an answer across a channel, and what makes each  *)
(* end in one result: the renderer's thread that asks (one call at a time, *)
(* as its sync calls are; or, `Async`, many at once, as its loads are),    *)
(* the table of the requests that wait (base's SyncReplies; for the        *)
(* others, each kind's own, which gives the same guarantees), the channel  *)
(* each way (which refuses a message too long, and ends), and the browser, *)
(* which holds a responder for each request it took (protocol's            *)
(* Responder): it sends a part of the answer (a redirect, a response's     *)
(* head), or answers, or the channel refuses the part or the answer, or it *)
(* lets the request go; the last two send a failure, of fixed size, in the *)
(* answer's place. The thread that asks gives up as its local root goes or *)
(* the renderer shuts down, or cancels; the browser then lets the request  *)
(* go saying nothing (forgets it).                                         *)
(*                                                                         *)
(* What must hold: a call takes one result, its own, an answer or a        *)
(* failure (a part ends nothing); no call waits for an answer nothing will *)
(* send; the table holds only calls that wait; and once the channel is     *)
(* over the table is empty. `Mutation` takes one part out; check.py lists  *)
(* the counterexample each must give.                                      *)
(*                                                                         *)
(* The Rust it describes, and its SHA-256 when the model was last read     *)
(* against it (`python3 scripts/sanity.py tla` checks them; after reading  *)
(* the model again, `python3 scripts/sanity.py tla --update` writes them): *)
(***************************************************************************)
\* describes crates/protocol/src/request.rs sha256:3a4c05faabd54e8187f05fc722214ddf5fbe291150724af667a08e28239b0cb2
\* describes crates/base/src/sequence_manager/sync_replies.rs sha256:e95eca622bdb47085e52f26d6721066ad0fb17366e29f4dce350347363516e4f
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Calls,      \* how many calls the thread makes
    Async,      \* whether it makes one before the one before is over
    Mutation

Mutations == {"none", "register_after_send", "not_sent_waits", "no_drop_failure",
              "no_refused_failure", "keep_late_answers", "give_up_keeps_call",
              "close_keeps_table", "reused_number", "no_refused_part_failure",
              "part_ends_call", "forget_while_waiting"}

ASSUME Mutation \in Mutations /\ Calls \in Nat /\ Async \in BOOLEAN

CallIds == 1..Calls
(* A table's slot for a call that has no answer yet (a record, as TLC      *)
(* compares records only with records).                                   *)
Unanswered == [call |-> 0, kind |-> "unanswered"]

(* The number a call goes by on the wire: its own, unless they are reused. *)
Number(c) == IF Mutation = "reused_number" THEN 1 ELSE c

VARIABLES
    phase,      \* each call's: idle, sending, sent (not registered yet), waiting, over
    table,      \* the calls that wait, by number: [number |-> answer or Unanswered]
    toBrowser,  \* the requests on their way, in order
    held,       \* the calls the browser holds a responder for
    parted,     \* the calls a part of whose answer the browser sent (one each, to bound the model)
    toRenderer, \* the parts, answers and failures on their way, in order
    taken,      \* what each call ended with: a sequence of results
    closed      \* the channel is over

vars == <<phase, table, toBrowser, held, parted, toRenderer, taken, closed>>

Results == [call: CallIds, kind: {"answer", "failed"}] \cup [call: {0}, kind: {"gone", "not_sent"}]
Parts == [call: CallIds, kind: {"part"}]

TypeOK ==
    /\ phase \in [CallIds -> {"idle", "sending", "sent", "waiting", "over"}]
    /\ DOMAIN table \subseteq {Number(c) : c \in CallIds}
    /\ \A n \in DOMAIN table : table[n] \in Results \cup {Unanswered}
    /\ held \subseteq CallIds
    /\ parted \subseteq CallIds
    /\ \A i \in 1..Len(toBrowser) : toBrowser[i] \in CallIds
    /\ \A i \in 1..Len(toRenderer) : toRenderer[i] \in Results \cup Parts
    /\ taken \in [CallIds -> Seq(Results)]
    /\ closed \in BOOLEAN

Init ==
    /\ phase = [c \in CallIds |-> "idle"]
    /\ table = <<>>
    /\ toBrowser = <<>>
    /\ held = {}
    /\ parted = {}
    /\ toRenderer = <<>>
    /\ taken = [c \in CallIds |-> <<>>]
    /\ closed = FALSE

(* A function with `n` mapped to `v` added, or replaced.                   *)
Put(f, n, v) == [m \in DOMAIN f \cup {n} |-> IF m = n THEN v ELSE f[m]]
(* A function without `n`.                                                 *)
Without(f, n) == [m \in DOMAIN f \ {n} |-> f[m]]

(* The call `c` ends with `result`, not on its own wire message.           *)
End(c, kind) ==
    /\ phase' = [phase EXCEPT ![c] = "over"]
    /\ taken' = [taken EXCEPT ![c] = Append(@, [call |-> 0, kind |-> kind])]

(* The thread makes its next call (a sync one once the one before is       *)
(* over): it registers the call's number, then sends it.                   *)
Ask(c) ==
    /\ phase[c] = "idle"
    /\ Async \/ \A d \in CallIds : d < c => phase[d] = "over"
    /\ phase' = [phase EXCEPT ![c] = "sending"]
    \* Not once the channel is over: nothing would answer it.
    /\ table' = IF Mutation = "register_after_send" \/ closed THEN table ELSE Put(table, Number(c), Unanswered)
    /\ UNCHANGED <<toBrowser, held, parted, toRenderer, taken, closed>>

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
          /\ table' = Without(table, Number(c))
          /\ UNCHANGED toBrowser
    /\ UNCHANGED <<held, parted, toRenderer, closed>>

(* Registered after it was sent: what answered it meanwhile was dropped.   *)
Register(c) ==
    /\ phase[c] = "sent"
    /\ phase' = [phase EXCEPT ![c] = "waiting"]
    /\ table' = Put(table, Number(c), Unanswered)
    /\ UNCHANGED <<toBrowser, held, parted, toRenderer, taken, closed>>

(* The browser takes a request: a responder for it.                        *)
Receive ==
    /\ toBrowser # <<>>
    /\ held' = held \cup {Head(toBrowser)}
    /\ toBrowser' = Tail(toBrowser)
    /\ UNCHANGED <<phase, table, parted, toRenderer, taken, closed>>

(* What the browser's responder sends, if the channel isn't over.          *)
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
    /\ UNCHANGED <<phase, table, toBrowser, parted, taken, closed>>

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
    /\ UNCHANGED <<phase, table, toBrowser, taken, closed>>

(* The call that asked was given up (it cancelled, or its local root       *)
(* went): the browser lets the request go, saying nothing.                 *)
Forget(c) ==
    /\ c \in held
    /\ Mutation = "forget_while_waiting" \/ phase[c] = "over"
    /\ held' = held \ {c}
    /\ UNCHANGED <<phase, table, toBrowser, parted, toRenderer, taken, closed>>

(* It lets the request go unanswered: dropped, its responder says so.      *)
Drop(c) ==
    /\ c \in held
    /\ held' = held \ {c}
    /\ IF Mutation = "no_drop_failure" THEN UNCHANGED toRenderer
       ELSE Reply([call |-> c, kind |-> "failed"])
    /\ UNCHANGED <<phase, table, toBrowser, parted, taken, closed>>

(* The renderer's IO thread hands an answer to the table: kept for a call  *)
(* that waits for it and has none, else dropped. A part goes to the call   *)
(* that waits, which waits on.                                             *)
Deliver ==
    /\ toRenderer # <<>>
    /\ LET msg == Head(toRenderer)
           n == Number(msg.call)
       IN table' = IF msg.kind = "part" /\ Mutation # "part_ends_call" THEN table
                   ELSE IF (n \in DOMAIN table /\ table[n] = Unanswered) THEN Put(table, n, msg)
                   ELSE IF Mutation = "keep_late_answers" /\ n \notin DOMAIN table THEN Put(table, n, msg)
                   ELSE table
    /\ toRenderer' = Tail(toRenderer)
    /\ UNCHANGED <<phase, toBrowser, held, parted, taken, closed>>

(* The call takes its answer, which ends it.                               *)
Take(c) ==
    /\ phase[c] = "waiting"
    /\ Number(c) \in DOMAIN table
    /\ table[Number(c)] # Unanswered
    /\ phase' = [phase EXCEPT ![c] = "over"]
    /\ taken' = [taken EXCEPT ![c] = Append(@, table[Number(c)])]
    /\ table' = Without(table, Number(c))
    /\ UNCHANGED <<toBrowser, held, parted, toRenderer, closed>>

(* The call gives up: its local root went, or the renderer shuts down, or  *)
(* the channel is over.                                                    *)
GiveUp(c) ==
    /\ phase[c] = "waiting"
    /\ End(c, "gone")
    /\ table' = IF Mutation = "give_up_keeps_call" THEN table ELSE Without(table, Number(c))
    /\ UNCHANGED <<toBrowser, held, parted, toRenderer, closed>>

(* The channel is over (the renderer or the browser went): what is on its  *)
(* way goes, and every call with it.                                       *)
Close ==
    /\ ~closed
    /\ closed' = TRUE
    /\ toBrowser' = <<>>
    /\ toRenderer' = <<>>
    /\ held' = {}
    /\ table' = IF Mutation = "close_keeps_table" THEN table ELSE <<>>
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
(* the table or on its way, or the browser holds its request, or the       *)
(* request is on its way there, or the channel is over (the call gives up).*)
NoWaitForNothing == \A c \in CallIds :
    phase[c] = "waiting" =>
        \/ closed
        \/ Number(c) \in DOMAIN table /\ table[Number(c)] # Unanswered
        \/ \E i \in 1..Len(toRenderer) : toRenderer[i].call = c /\ toRenderer[i].kind # "part"
        \/ c \in held
        \/ \E i \in 1..Len(toBrowser) : toBrowser[i] = c

(* The table holds only calls that wait (or are being sent).               *)
TableHoldsOnlyWaiting == \A n \in DOMAIN table :
    \E c \in CallIds : Number(c) = n /\ phase[c] \in {"sending", "waiting"}

(* Once the channel is over, nothing is kept.                              *)
EmptyWhenClosed == closed => DOMAIN table = {}

=============================================================================
