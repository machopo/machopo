------------------------------- MODULE Bodies -------------------------------
(***************************************************************************)
(* The body of a load a renderer takes whole (a script's, an image's),     *)
(* from the browser's network service to the thread that waits for it.    *)
(* The browser reads the body until it ends or goes past `Threshold` (a    *)
(* data pipe's capacity). One that ended goes whole, in the answer. A      *)
(* longer one goes as a part of the answer (the response's head, the       *)
(* body's first `Threshold` bytes and a data pipe for the rest), then the  *)
(* rest through the pipe, then the answer: how it ended.                   *)
(*                                                                         *)
(* The renderer's IO thread, where both come, collects it: it keeps each   *)
(* load whose part came in a table of its own, reads its pipe, and hands   *)
(* the waiting side the whole body once the pipe's end and a good answer   *)
(* have both come; or a failure, as a failure or a bad answer comes, or as *)
(* the body goes past `Limit` (it drops the pipe). An answer or a failure  *)
(* for a load in its table stops there (one for a load it handed on goes   *)
(* with the load's entry); any other goes to the waiting side as it is.    *)
(*                                                                         *)
(* The browser answers through a responder, as Requests.tla has it: a part *)
(* or an answer the channel refuses is told as a failure, and a responder  *)
(* let go of (the load's task lost) tells a failure. A load the waiting    *)
(* side gave up on (its local root went) is cancelled; its responder is    *)
(* let go of saying nothing, unless its part went: the IO thread collects  *)
(* that one, so a failure tells it to stop. A pipe ends the same whether   *)
(* its body is all there, failed or was cancelled: only the answer tells   *)
(* them apart. The pipe and the channel each keep their order, but not     *)
(* with each other: the answer may come before the pipe's last bytes.      *)
(*                                                                         *)
(* The pipe is a queue of bytes the browser writes no more than `Capacity` *)
(* ahead of the reader, which ends, and which the reader may drop (the     *)
(* writer's next write then fails): what ipc's Pipe.tla shows of a pipe    *)
(* across the channel. Bytes are counted, not told apart.                  *)
(*                                                                         *)
(* What must hold: a call takes one result, never the end of a load meant  *)
(* for the IO thread; a body it takes is all of the body the browser read; *)
(* the browser keeps no more than `Threshold` of a body before it tells,   *)
(* the IO thread no more than `Limit`; no call waits for a result nothing  *)
(* will send, no entry of the IO thread's table for an answer nothing will *)
(* send, and no browser's write for a reader nothing will be; once the     *)
(* channel is over the table is empty. `Mutation` takes one part out;      *)
(* check.py lists the counterexample each must give.                       *)
(*                                                                         *)
(* The browser's responders (`HeldLoad`, in the browser's                  *)
(* render_process_host.rs, a file that changes for much else) are not      *)
(* named below: that file's tests hold them to the model.                  *)
(*                                                                         *)
(* The Rust it describes, and its SHA-256 when the model was last read     *)
(* against it (`python3 scripts/sanity.py tla` checks them; after reading  *)
(* the model again, `python3 scripts/sanity.py tla --update` writes them): *)
(***************************************************************************)
\* describes crates/net/src/buffered.rs sha256:59af49f69bdb823b63fe0caa532f814e2bc0230fed7ff6871dc753d9d758086e
\* describes crates/renderer/src/body_collector.rs sha256:efea961f51eb313b3d64203bff5dc915c890a05ed8332353dea48cbd2e823615
EXTENDS Naturals, Sequences

CONSTANTS
    Calls,      \* how many loads the waiting side starts
    Threshold,  \* the most the browser keeps before it tells
    MaxBody,    \* the longest body
    Capacity,   \* the most of a body the pipe holds unread
    Limit,      \* the most the IO thread collects of one body
    Mutation

Mutations == {"none", "hand_over_at_pipe_end", "failure_not_looked_up",
              "answer_not_looked_up", "forget_started", "no_limit",
              "keep_past_threshold", "limit_keeps_pipe", "limit_waits_for_answer",
              "close_keeps_table"}

ASSUME Mutation \in Mutations /\ Calls \in Nat
ASSUME Threshold \in Nat \ {0} /\ MaxBody \in Nat /\ Capacity \in Nat \ {0}
ASSUME Limit \in Nat /\ Limit >= Threshold

CallIds == 1..Calls

VARIABLES
    phase,      \* each call's, on the waiting side: idle, waiting, over
    taken,      \* what each call ended with: a sequence of results
    toBrowser,  \* requests and cancels on their way, in order
    load,       \* each load's, in the browser: none, reading, pumping, over
    size,       \* each body's length, as the browser came to read it
    kept,       \* what the browser holds of each body before it tells
    written,    \* what of each body the browser told or wrote into its pipe
    pipe,       \* each pipe's bytes and end on their way and unread, in order
    dropped,    \* each pipe's reader dropped it
    toRenderer, \* the answers, parts and failures on their way, in order
    entry,      \* each load's in the IO thread's table: none, collecting,
                \* handed (on, a failure: its answer yet to come)
    got,        \* what of each body the IO thread collected
    ended,      \* each pipe's end came to the IO thread
    answered,   \* each load's good answer came to the IO thread
    closed      \* the channel is over

vars == <<phase, taken, toBrowser, load, size, kept, written, pipe, dropped,
          toRenderer, entry, got, ended, answered, closed>>

Results == [kind: {"body"}, len: 0..MaxBody] \cup [kind: {"failed", "gone", "stray"}, len: {0}]
Messages == [kind: {"whole", "part", "answer", "failed"}, call: CallIds, ok: BOOLEAN,
             len: 0..(MaxBody + 1)]

TypeOK ==
    /\ phase \in [CallIds -> {"idle", "waiting", "over"}]
    /\ taken \in [CallIds -> Seq(Results)]
    /\ \A i \in 1..Len(toBrowser) : toBrowser[i] \in [kind: {"request", "cancel"}, call: CallIds]
    /\ load \in [CallIds -> {"none", "reading", "pumping", "over"}]
    /\ size \in [CallIds -> 0..MaxBody]
    /\ kept \in [CallIds -> 0..(MaxBody + 1)]
    /\ written \in [CallIds -> 0..(MaxBody + 1)]
    /\ \A c \in CallIds : \A i \in 1..Len(pipe[c]) : pipe[c][i] \in {"byte", "end"}
    /\ dropped \in [CallIds -> BOOLEAN]
    /\ \A i \in 1..Len(toRenderer) : toRenderer[i] \in Messages
    /\ entry \in [CallIds -> {"none", "collecting", "handed"}]
    /\ got \in [CallIds -> 0..(MaxBody + 1)]
    /\ ended \in [CallIds -> BOOLEAN]
    /\ answered \in [CallIds -> BOOLEAN]
    /\ closed \in BOOLEAN

Init ==
    /\ phase = [c \in CallIds |-> "idle"]
    /\ taken = [c \in CallIds |-> <<>>]
    /\ toBrowser = <<>>
    /\ load = [c \in CallIds |-> "none"]
    /\ size = [c \in CallIds |-> 0]
    /\ kept = [c \in CallIds |-> 0]
    /\ written = [c \in CallIds |-> 0]
    /\ pipe = [c \in CallIds |-> <<>>]
    /\ dropped = [c \in CallIds |-> FALSE]
    /\ toRenderer = <<>>
    /\ entry = [c \in CallIds |-> "none"]
    /\ got = [c \in CallIds |-> 0]
    /\ ended = [c \in CallIds |-> FALSE]
    /\ answered = [c \in CallIds |-> FALSE]
    /\ closed = FALSE

(* The bytes in a pipe.                                                    *)
RECURSIVE Bytes(_)
Bytes(s) == IF s = <<>> THEN 0 ELSE (IF Head(s) = "byte" THEN 1 ELSE 0) + Bytes(Tail(s))

Msg(kind, c, ok, len) == [kind |-> kind, call |-> c, ok |-> ok, len |-> len]

-----------------------------------------------------------------------------
(* The waiting side.                                                       *)

Ask(c) ==
    /\ phase[c] = "idle" /\ ~closed
    /\ phase' = [phase EXCEPT ![c] = "waiting"]
    /\ toBrowser' = Append(toBrowser, [kind |-> "request", call |-> c])
    /\ UNCHANGED <<taken, load, size, kept, written, pipe, dropped, toRenderer, entry,
                   got, ended, answered, closed>>

(* It gives up on a call (its local root went, or the channel is over),    *)
(* telling the browser to cancel the load.                                 *)
GiveUp(c) ==
    /\ phase[c] = "waiting"
    /\ phase' = [phase EXCEPT ![c] = "over"]
    /\ taken' = [taken EXCEPT ![c] = Append(@, [kind |-> "gone", len |-> 0])]
    /\ toBrowser' = IF closed THEN toBrowser
                    ELSE Append(toBrowser, [kind |-> "cancel", call |-> c])
    /\ UNCHANGED <<load, size, kept, written, pipe, dropped, toRenderer, entry, got,
                   ended, answered, closed>>

(* A result handed to the waiting side: taken by its call if it waits,     *)
(* else let go.                                                            *)
HandTo(c, result) ==
    IF phase[c] = "waiting"
    THEN /\ phase' = [phase EXCEPT ![c] = "over"]
         /\ taken' = [taken EXCEPT ![c] = Append(@, result)]
    ELSE UNCHANGED <<phase, taken>>

Failed == [kind |-> "failed", len |-> 0]

-----------------------------------------------------------------------------
(* The browser.                                                            *)

(* What its responder sends.                                               *)
Reply(msg) == toRenderer' = Append(toRenderer, msg)
(* An answer, or a failure in its place if the channel refuses it.         *)
Answer(msg) == Reply(msg) \/ Reply(Msg("failed", msg.call, FALSE, 0))

(* It takes the next request (and comes to read the body's length), or    *)
(* cancel. A cancelled load still reading lets its responder go saying     *)
(* nothing; one whose part went fails, so the IO thread lets it go. Either *)
(* way its task goes, and its pipe with it: the pipe ends.                 *)
Receive ==
    /\ ~closed /\ toBrowser # <<>>
    /\ LET m == Head(toBrowser)
           c == m.call
       IN IF m.kind = "request"
          THEN /\ load' = [load EXCEPT ![c] = "reading"]
               /\ \E n \in 0..MaxBody : size' = [size EXCEPT ![c] = n]
               /\ UNCHANGED <<toRenderer, pipe>>
          ELSE IF load[c] = "reading"
          THEN /\ load' = [load EXCEPT ![c] = "over"]
               /\ UNCHANGED <<toRenderer, size, pipe>>
          ELSE IF load[c] = "pumping"
          THEN /\ load' = [load EXCEPT ![c] = "over"]
               /\ pipe' = [pipe EXCEPT ![c] = IF dropped[c] THEN @ ELSE Append(@, "end")]
               /\ IF Mutation = "forget_started" THEN UNCHANGED toRenderer
                  ELSE Reply(Msg("failed", c, FALSE, 0))
               /\ UNCHANGED size
          ELSE UNCHANGED <<load, toRenderer, size, pipe>>
    /\ toBrowser' = Tail(toBrowser)
    /\ UNCHANGED <<phase, taken, kept, written, dropped, entry, got, ended, answered, closed>>

(* It reads the body on, while it keeps no more than `Threshold`; with     *)
(* more to come past that, it tells the part (the first `Threshold`, the   *)
(* head and the pipe). A part the channel refuses goes with its pipe: the  *)
(* load fails, and stops.                                                  *)
Read(c) ==
    /\ ~closed /\ load[c] = "reading" /\ kept[c] < size[c]
    /\ IF kept[c] < Threshold \/ (Mutation = "keep_past_threshold" /\ kept[c] = Threshold)
       THEN /\ kept' = [kept EXCEPT ![c] = @ + 1]
            /\ UNCHANGED <<load, written, toRenderer>>
       ELSE /\ kept' = [kept EXCEPT ![c] = 0]
            /\ \/ /\ Reply(Msg("part", c, TRUE, kept[c]))
                  /\ load' = [load EXCEPT ![c] = "pumping"]
                  /\ written' = [written EXCEPT ![c] = kept[c]]
               \/ /\ Reply(Msg("failed", c, FALSE, 0))
                  /\ load' = [load EXCEPT ![c] = "over"]
                  /\ UNCHANGED written
    /\ UNCHANGED <<phase, taken, toBrowser, size, pipe, dropped, entry, got, ended,
                   answered, closed>>

(* The body ended within `Threshold`: the whole of it, in the answer.      *)
ReadEnd(c) ==
    /\ ~closed /\ load[c] = "reading" /\ kept[c] = size[c]
    /\ Answer(Msg("whole", c, TRUE, kept[c]))
    /\ load' = [load EXCEPT ![c] = "over"]
    /\ kept' = [kept EXCEPT ![c] = 0]
    /\ UNCHANGED <<phase, taken, toBrowser, size, written, pipe, dropped, entry, got,
                   ended, answered, closed>>

(* It writes the next of the rest into the pipe, while the pipe has room.  *)
Pump(c) ==
    /\ ~closed /\ load[c] = "pumping" /\ ~dropped[c]
    /\ written[c] < size[c] /\ Bytes(pipe[c]) < Capacity
    /\ pipe' = [pipe EXCEPT ![c] = Append(@, "byte")]
    /\ written' = [written EXCEPT ![c] = @ + 1]
    /\ UNCHANGED <<phase, taken, toBrowser, load, size, kept, dropped, toRenderer, entry,
                   got, ended, answered, closed>>

(* All of it is written: the pipe ends, then the answer says it is good.   *)
PumpEnd(c) ==
    /\ ~closed /\ load[c] = "pumping" /\ written[c] = size[c]
    /\ pipe' = [pipe EXCEPT ![c] = IF dropped[c] THEN @ ELSE Append(@, "end")]
    /\ Answer(Msg("answer", c, TRUE, 0))
    /\ load' = [load EXCEPT ![c] = "over"]
    /\ UNCHANGED <<phase, taken, toBrowser, size, kept, written, dropped, entry, got,
                   ended, answered, closed>>

(* Its reader dropped the pipe: the next write fails, and the load.        *)
PumpFails(c) ==
    /\ ~closed /\ load[c] = "pumping" /\ dropped[c] /\ written[c] < size[c]
    /\ Answer(Msg("answer", c, FALSE, 0))
    /\ load' = [load EXCEPT ![c] = "over"]
    /\ UNCHANGED <<phase, taken, toBrowser, size, kept, written, pipe, dropped, entry,
                   got, ended, answered, closed>>

(* The body fails as it comes (it doesn't decode, the connection went, it  *)
(* is past the renderer's budget): whole, as a bad answer; or after the    *)
(* part, the pipe ends and the answer says it is bad.                      *)
Fail(c) ==
    /\ ~closed /\ load[c] \in {"reading", "pumping"}
    /\ IF load[c] = "reading"
       THEN /\ Answer(Msg("whole", c, FALSE, 0))
            /\ UNCHANGED pipe
       ELSE /\ pipe' = [pipe EXCEPT ![c] = IF dropped[c] THEN @ ELSE Append(@, "end")]
            /\ Answer(Msg("answer", c, FALSE, 0))
    /\ load' = [load EXCEPT ![c] = "over"]
    /\ kept' = [kept EXCEPT ![c] = 0]
    /\ UNCHANGED <<phase, taken, toBrowser, size, written, dropped, entry, got, ended,
                   answered, closed>>

(* Its task is lost (its service went): the responder, let go of, tells a  *)
(* failure; the pipe ends.                                                 *)
Lose(c) ==
    /\ ~closed /\ load[c] \in {"reading", "pumping"}
    /\ Reply(Msg("failed", c, FALSE, 0))
    /\ pipe' = [pipe EXCEPT ![c] = IF load[c] = "pumping" /\ ~dropped[c] THEN Append(@, "end")
                                   ELSE @]
    /\ load' = [load EXCEPT ![c] = "over"]
    /\ kept' = [kept EXCEPT ![c] = 0]
    /\ UNCHANGED <<phase, taken, toBrowser, size, written, dropped, entry, got, ended,
                   answered, closed>>

-----------------------------------------------------------------------------
(* The renderer's IO thread.                                               *)

(* It hands the waiting side a failure, drops the pipe, and lets the load  *)
(* go from its table.                                                      *)
FailEntry(c) ==
    /\ HandTo(c, Failed)
    /\ dropped' = [dropped EXCEPT ![c] = TRUE]
    /\ pipe' = [pipe EXCEPT ![c] = <<>>]
    /\ entry' = [entry EXCEPT ![c] = "none"]

(* The next message: a whole answer goes to the waiting side; a part makes *)
(* an entry; an answer or a failure for a load in the table stops there,   *)
(* any other goes on as it is.                                             *)
Deliver ==
    /\ ~closed /\ toRenderer # <<>>
    /\ LET m == Head(toRenderer)
           c == m.call
           \* An answer or a failure the IO thread looks for in its table.
           ends == m.kind \in {"answer", "failed"}
                   /\ ~(m.kind = "failed" /\ Mutation = "failure_not_looked_up")
                   /\ ~(m.kind = "answer" /\ Mutation = "answer_not_looked_up")
           good == m.kind = "answer" /\ m.ok
       IN CASE m.kind = "whole" ->
                 /\ HandTo(c, IF m.ok THEN [kind |-> "body", len |-> m.len] ELSE Failed)
                 /\ UNCHANGED <<entry, got, ended, answered, dropped, pipe>>
            [] m.kind = "part" ->
                 /\ entry' = [entry EXCEPT ![c] = "collecting"]
                 /\ got' = [got EXCEPT ![c] = m.len]
                 /\ UNCHANGED <<phase, taken, ended, answered, dropped, pipe>>
            [] ends /\ entry[c] = "handed" ->
                 /\ entry' = [entry EXCEPT ![c] = "none"]
                 /\ UNCHANGED <<phase, taken, got, ended, answered, dropped, pipe>>
            [] ends /\ entry[c] = "collecting" /\ good /\ ended[c] ->
                 /\ HandTo(c, [kind |-> "body", len |-> got[c]])
                 /\ entry' = [entry EXCEPT ![c] = "none"]
                 /\ UNCHANGED <<got, ended, answered, dropped, pipe>>
            [] ends /\ entry[c] = "collecting" /\ good /\ ~ended[c] ->
                 /\ answered' = [answered EXCEPT ![c] = TRUE]
                 /\ UNCHANGED <<phase, taken, entry, got, ended, dropped, pipe>>
            [] ends /\ entry[c] = "collecting" /\ ~good ->
                 /\ FailEntry(c)
                 /\ UNCHANGED <<got, ended, answered>>
            [] ~(ends /\ entry[c] # "none") /\ m.kind \in {"answer", "failed"} ->
                 /\ HandTo(c, IF m.kind = "failed" THEN Failed ELSE [kind |-> "stray", len |-> 0])
                 /\ UNCHANGED <<entry, got, ended, answered, dropped, pipe>>
    /\ toRenderer' = Tail(toRenderer)
    /\ UNCHANGED <<toBrowser, load, size, kept, written, closed>>

(* It reads the next of a pipe it collects. Past `Limit`, it fails the     *)
(* load and drops the pipe; the entry waits for the load's answer, unless  *)
(* that came. At the pipe's end, with the good answer come, it hands the   *)
(* body on.                                                                *)
Collect(c) ==
    /\ ~closed /\ entry[c] = "collecting" /\ pipe[c] # <<>>
    /\ IF Head(pipe[c]) = "byte"
       THEN IF got[c] + 1 > Limit /\ Mutation # "no_limit"
            THEN /\ HandTo(c, Failed)
                 /\ IF Mutation = "limit_keeps_pipe"
                    THEN UNCHANGED <<dropped, pipe>>
                    ELSE /\ dropped' = [dropped EXCEPT ![c] = TRUE]
                         /\ pipe' = [pipe EXCEPT ![c] = <<>>]
                 /\ entry' = [entry EXCEPT ![c] =
                        IF answered[c] /\ Mutation # "limit_waits_for_answer" THEN "none"
                        ELSE "handed"]
                 /\ UNCHANGED <<got, ended>>
            ELSE /\ got' = [got EXCEPT ![c] = @ + 1]
                 /\ pipe' = [pipe EXCEPT ![c] = Tail(@)]
                 /\ UNCHANGED <<phase, taken, entry, ended, dropped>>
       ELSE /\ ended' = [ended EXCEPT ![c] = TRUE]
            /\ pipe' = [pipe EXCEPT ![c] = Tail(@)]
            /\ IF answered[c] \/ Mutation = "hand_over_at_pipe_end"
               THEN /\ HandTo(c, [kind |-> "body", len |-> got[c]])
                    /\ entry' = [entry EXCEPT ![c] = IF answered[c] THEN "none" ELSE "handed"]
               ELSE UNCHANGED <<phase, taken, entry>>
            /\ UNCHANGED <<got, dropped>>
    /\ UNCHANGED <<toBrowser, load, size, kept, written, toRenderer, answered, closed>>

-----------------------------------------------------------------------------

(* The channel is over (the renderer went, or the browser let it go): what *)
(* is on its way goes, the browser's loads stop, and the IO thread lets    *)
(* its table go.                                                           *)
Close ==
    /\ ~closed
    /\ closed' = TRUE
    /\ toBrowser' = <<>>
    /\ toRenderer' = <<>>
    /\ load' = [c \in CallIds |-> IF load[c] \in {"reading", "pumping"} THEN "over" ELSE load[c]]
    /\ entry' = IF Mutation = "close_keeps_table" THEN entry ELSE [c \in CallIds |-> "none"]
    /\ UNCHANGED <<phase, taken, size, kept, written, pipe, dropped, got, ended, answered>>

Next ==
    \/ \E c \in CallIds :
          \/ Ask(c) \/ GiveUp(c)
          \/ Read(c) \/ ReadEnd(c) \/ Pump(c) \/ PumpEnd(c) \/ PumpFails(c) \/ Fail(c) \/ Lose(c)
          \/ Collect(c)
    \/ Receive \/ Deliver \/ Close

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------

(* Each call ends with one result at most.                                 *)
OneResult == \A c \in CallIds : Len(taken[c]) <= 1

(* No call takes the end of a load meant for the IO thread.                *)
NoStray == \A c \in CallIds : \A i \in 1..Len(taken[c]) : taken[c][i].kind # "stray"

(* A body a call takes is all of the body the browser read.                *)
WholeBody == \A c \in CallIds : \A i \in 1..Len(taken[c]) :
    taken[c][i].kind = "body" => taken[c][i].len = size[c]

(* The browser keeps no more than `Threshold` of a body before it tells.   *)
BrowserWithinThreshold == \A c \in CallIds : kept[c] <= Threshold

(* The IO thread collects no more than `Limit` of a body.                  *)
WithinLimit == \A c \in CallIds : got[c] <= Limit

(* Something will end every call that waits: the request on its way, the  *)
(* browser's load, a result on its way, the IO thread's entry, or the      *)
(* channel's end (the call gives up).                                      *)
NoWaitForNothing == \A c \in CallIds :
    phase[c] = "waiting" =>
        \/ closed
        \/ \E i \in 1..Len(toBrowser) : toBrowser[i] = [kind |-> "request", call |-> c]
        \/ load[c] \in {"reading", "pumping"}
        \/ \E i \in 1..Len(toRenderer) : toRenderer[i].call = c /\ toRenderer[i].kind # "part"
        \/ entry[c] = "collecting"

(* Something will let every entry of the IO thread's table go: the load's  *)
(* answer or failure on its way, or its load writing on; or, for one whose *)
(* good answer came, the pipe's end yet to read.                           *)
EntryNotLeft == \A c \in CallIds :
    entry[c] # "none" =>
        \/ closed
        \/ load[c] = "pumping"
        \/ \E i \in 1..Len(toRenderer) :
              toRenderer[i].call = c /\ toRenderer[i].kind \in {"answer", "failed"}
        \/ entry[c] = "collecting" /\ answered[c] /\ \E i \in 1..Len(pipe[c]) : pipe[c][i] = "end"

(* A browser's write that waits for room has a reader that will make it:   *)
(* the IO thread collecting the pipe, or its part on the way there; or the *)
(* pipe was dropped (the write fails).                                     *)
WriteNotStuck == \A c \in CallIds :
    (load[c] = "pumping" /\ ~dropped[c] /\ written[c] < size[c] /\ Bytes(pipe[c]) >= Capacity) =>
        \/ closed
        \/ entry[c] = "collecting"
        \/ \E i \in 1..Len(toRenderer) : toRenderer[i] = Msg("part", c, TRUE, toRenderer[i].len)

(* Once the channel is over, the IO thread's table is empty.               *)
EmptyWhenClosed == closed => \A c \in CallIds : entry[c] = "none"

=============================================================================
