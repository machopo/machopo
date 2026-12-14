------------------------------ MODULE Requests ------------------------------
(***************************************************************************)
(* Requests that wait for an answer across a channel, and what makes each  *)
(* end in one result: the renderer's thread that asks (one call at a time, *)
(* as its sync calls are), the table of the calls that wait               *)
(* (base's SyncReplies), the channel each way (which refuses a message too *)
(* long, and ends), and the browser, which holds a responder for each      *)
(* request it took (protocol's Responder): it answers, or the channel      *)
(* refuses the answer, or it lets the request go; the last two send a      *)
(* failure, of fixed size, in the answer's place. The thread that asks     *)
(* gives up as its local root goes or the renderer shuts down.             *)
(*                                                                         *)
(* What must hold: a call takes one result, its own; no call waits for an  *)
(* answer nothing will send; the table holds only calls that wait; and     *)
(* once the channel is over the table is empty. `Mutation` takes one part  *)
(* out; check.py lists the counterexample each must give.                  *)
(*                                                                         *)
(* The Rust it describes, and its SHA-256 when the model was last read     *)
(* against it (`python3 scripts/sanity.py tla` checks them; after reading  *)
(* the model again, `python3 scripts/sanity.py tla --update` writes them): *)
(***************************************************************************)
\* describes crates/protocol/src/request.rs sha256:a9694683ccbef47d339d014c540e0efe9229549bd8ccaa570bf6a6db385cd97d
\* describes crates/base/src/sequence_manager/sync_replies.rs sha256:8ec781adb6ed0eef50bc01e71dc4355c06b7db26a8e911c05359ebe692874534
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Calls,      \* how many calls the thread makes, one after another
    Mutation

Mutations == {"none", "register_after_send", "not_sent_waits", "no_drop_failure",
              "no_refused_failure", "keep_late_answers", "give_up_keeps_call",
              "close_keeps_table", "reused_number"}

ASSUME Mutation \in Mutations /\ Calls \in Nat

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
    toRenderer, \* the answers and failures on their way, in order
    taken,      \* what each call ended with: a sequence of results
    closed      \* the channel is over

vars == <<phase, table, toBrowser, held, toRenderer, taken, closed>>

Results == [call: CallIds, kind: {"answer", "failed"}] \cup [call: {0}, kind: {"gone", "not_sent"}]

TypeOK ==
    /\ phase \in [CallIds -> {"idle", "sending", "sent", "waiting", "over"}]
    /\ DOMAIN table \subseteq {Number(c) : c \in CallIds}
    /\ \A n \in DOMAIN table : table[n] \in Results \cup {Unanswered}
    /\ held \subseteq CallIds
    /\ \A i \in 1..Len(toBrowser) : toBrowser[i] \in CallIds
    /\ \A i \in 1..Len(toRenderer) : toRenderer[i] \in Results
    /\ taken \in [CallIds -> Seq(Results)]
    /\ closed \in BOOLEAN

Init ==
    /\ phase = [c \in CallIds |-> "idle"]
    /\ table = <<>>
    /\ toBrowser = <<>>
    /\ held = {}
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

(* The thread makes its next call once the one before is over: it          *)
(* registers the call's number, then sends it.                             *)
Ask(c) ==
    /\ phase[c] = "idle"
    /\ \A d \in CallIds : d < c => phase[d] = "over"
    /\ phase' = [phase EXCEPT ![c] = "sending"]
    \* Not once the channel is over: nothing would answer it.
    /\ table' = IF Mutation = "register_after_send" \/ closed THEN table ELSE Put(table, Number(c), Unanswered)
    /\ UNCHANGED <<toBrowser, held, toRenderer, taken, closed>>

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
    /\ UNCHANGED <<held, toRenderer, closed>>

(* Registered after it was sent: what answered it meanwhile was dropped.   *)
Register(c) ==
    /\ phase[c] = "sent"
    /\ phase' = [phase EXCEPT ![c] = "waiting"]
    /\ table' = Put(table, Number(c), Unanswered)
    /\ UNCHANGED <<toBrowser, held, toRenderer, taken, closed>>

(* The browser takes a request: a responder for it.                        *)
Receive ==
    /\ toBrowser # <<>>
    /\ held' = held \cup {Head(toBrowser)}
    /\ toBrowser' = Tail(toBrowser)
    /\ UNCHANGED <<phase, table, toRenderer, taken, closed>>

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
    /\ UNCHANGED <<phase, table, toBrowser, taken, closed>>

(* It lets the request go unanswered: dropped, its responder says so.      *)
Drop(c) ==
    /\ c \in held
    /\ held' = held \ {c}
    /\ IF Mutation = "no_drop_failure" THEN UNCHANGED toRenderer
       ELSE Reply([call |-> c, kind |-> "failed"])
    /\ UNCHANGED <<phase, table, toBrowser, taken, closed>>

(* The renderer's IO thread hands an answer to the table: kept for a call  *)
(* that waits for it and has none, else dropped.                           *)
Deliver ==
    /\ toRenderer # <<>>
    /\ LET msg == Head(toRenderer)
           n == Number(msg.call)
       IN table' = IF (n \in DOMAIN table /\ table[n] = Unanswered) THEN Put(table, n, msg)
                   ELSE IF Mutation = "keep_late_answers" /\ n \notin DOMAIN table THEN Put(table, n, msg)
                   ELSE table
    /\ toRenderer' = Tail(toRenderer)
    /\ UNCHANGED <<phase, toBrowser, held, taken, closed>>

(* The call takes its answer, which ends it.                               *)
Take(c) ==
    /\ phase[c] = "waiting"
    /\ Number(c) \in DOMAIN table
    /\ table[Number(c)] # Unanswered
    /\ phase' = [phase EXCEPT ![c] = "over"]
    /\ taken' = [taken EXCEPT ![c] = Append(@, table[Number(c)])]
    /\ table' = Without(table, Number(c))
    /\ UNCHANGED <<toBrowser, held, toRenderer, closed>>

(* The call gives up: its local root went, or the renderer shuts down, or  *)
(* the channel is over.                                                    *)
GiveUp(c) ==
    /\ phase[c] = "waiting"
    /\ End(c, "gone")
    /\ table' = IF Mutation = "give_up_keeps_call" THEN table ELSE Without(table, Number(c))
    /\ UNCHANGED <<toBrowser, held, toRenderer, closed>>

(* The channel is over (the renderer or the browser went): what is on its  *)
(* way goes, and every call with it.                                       *)
Close ==
    /\ ~closed
    /\ closed' = TRUE
    /\ toBrowser' = <<>>
    /\ toRenderer' = <<>>
    /\ held' = {}
    /\ table' = IF Mutation = "close_keeps_table" THEN table ELSE <<>>
    /\ UNCHANGED <<phase, taken>>

Next ==
    \/ \E c \in CallIds : Ask(c) \/ Send(c) \/ Register(c) \/ Answer(c) \/ Drop(c) \/ Take(c) \/ GiveUp(c)
    \/ Receive \/ Deliver \/ Close

Spec == Init /\ [][Next]_vars

(* Each call ends with one result at most.                                 *)
OneResult == \A c \in CallIds : Len(taken[c]) <= 1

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
        \/ \E i \in 1..Len(toRenderer) : toRenderer[i].call = c
        \/ c \in held
        \/ \E i \in 1..Len(toBrowser) : toBrowser[i] = c

(* The table holds only calls that wait (or are being sent).               *)
TableHoldsOnlyWaiting == \A n \in DOMAIN table :
    \E c \in CallIds : Number(c) = n /\ phase[c] \in {"sending", "waiting"}

(* Once the channel is over, nothing is kept.                              *)
EmptyWhenClosed == closed => DOMAIN table = {}

=============================================================================
