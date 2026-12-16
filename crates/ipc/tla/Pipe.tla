-------------------------------- MODULE Pipe --------------------------------
(***************************************************************************)
(* One data pipe across a channel (ipc's core::pipe): a writer's end that  *)
(* writes the pipe's bytes into a ring of shared memory and tells the      *)
(* reader's end how many, a reader's end that copies them out and holds    *)
(* them until they are read, and the two streams of messages between      *)
(* them, each in order. Either end may be cut off at any time.             *)
(*                                                                         *)
(* The writer sends no more than the pipe's capacity (the ring's length)   *)
(* past what the reader said it read. The reader says so once what it     *)
(* hasn't said reaches a threshold (half the capacity). The writer ends    *)
(* the pipe; the reader closes it, once: when its user wants no more, or   *)
(* has read to the end. A message for a pipe that is over is let go: a    *)
(* report can cross the pipe's end, bytes can cross a close.               *)
(*                                                                         *)
(* The ring is the pipe's until neither end has a use for it. `Owner`    *)
(* says whose it is. The writer's (the end that makes regions opens a pipe *)
(* to its peer) is free once the close reaches the writer: then the writer *)
(* may write it for another pipe or let it go. Only then: until the close, *)
(* the reader may still copy bytes out of it. The reader's (it pulls a     *)
(* getter of its peer's, which writes into a ring the reader made) is free *)
(* once the reader has closed and heard the end, which the writer sends    *)
(* when the close reaches it if it hadn't: then the writer writes no more  *)
(* there, and the reader reads no more. The reader names it to the writer  *)
(* again (for another pull, or to let it go) after its close, which the    *)
(* writer must have heard first: it frees the ring when it does.           *)
(*                                                                         *)
(* Bytes are counted, not told apart: the channel keeps their order        *)
(* (core::frame's sequence numbers).                                       *)
(*                                                                         *)
(* `Hostile` is the end that is not ours, if one is: the reader's, which   *)
(* sends any report and closes at any time, as often as it likes, as a     *)
(* renderer that is not ours would; or the writer's, which says it wrote   *)
(* any count of bytes and ends at any time. The end the ring is of is      *)
(* ours. `Mutation` takes one part out; check.py lists the counterexample  *)
(* each must give.                                                         *)
(***************************************************************************)
EXTENDS Integers, Sequences

CONSTANTS
    Capacity,   \* the most the reader holds unread: the ring's length
    Total,      \* the bytes the writer has to send
    Owner,      \* "writer" or "reader": whose the ring is
    Hostile,    \* "none", "reader" or "writer": the end that is not ours
    Mutation    \* "none", or the part of the protocol taken out

Mutations == {"none", "no_window", "threshold_over_capacity", "no_report_reset",
              "no_overread_check", "stale_report_is_bad", "stale_data_is_bad",
              "close_keeps_writing", "give_back_at_end", "no_close_at_end",
              "withdraw_before_close", "free_at_close", "free_at_end",
              "no_end_after_close", "no_overrun_check", "close_after_free"}

ASSUME Capacity \in Nat \ {0} /\ Total \in Nat
ASSUME Owner \in {"writer", "reader"} /\ Hostile \in {"none", "reader", "writer"}
ASSUME Hostile # Owner /\ Mutation \in Mutations

VARIABLES
    alive,       \* the channel is up
    toSend,      \* the writer: bytes not yet sent
    unread,      \* the writer: sent and not reported read (an integer: a
                 \* missing check lets it go under zero)
    writer,      \* "open", "ended" or "closed" (it heard the close)
    ring,        \* "pipe" (this pipe's), "pool" (free again), "reused"
                 \* (written for another pipe) or "withdrawn" (let go)
    toReader,    \* messages on their way to the reader, in order
    toWriter,    \* messages on their way to the writer, in order
    held,        \* the reader: received and not read
    unreported,  \* the reader: read and not yet reported
    reader,      \* "open", "ended" (the end came) or "closed" (let go)
    delivered,   \* bytes the reader's user read
    strayRead,   \* the reader copied bytes out of a ring not the pipe's
    strayWrite,  \* the writer wrote the pipe's bytes into a ring not its
    writerBad,   \* the writer took a message for a bad one
    readerBad,   \* the reader did
    owed         \* the reader closed and has yet to say so

vars == <<alive, toSend, unread, writer, ring, toReader, toWriter, held, unreported,
          reader, delivered, strayRead, strayWrite, writerBad, readerBad, owed>>

Threshold == IF Mutation = "threshold_over_capacity" THEN Capacity + 1
             ELSE IF Capacity >= 2 THEN Capacity \div 2 ELSE 1

Min(a, b) == IF a < b THEN a ELSE b

Room == IF Mutation = "no_window" THEN Capacity ELSE Capacity - unread

Init ==
    /\ alive = TRUE
    /\ toSend = Total
    /\ unread = 0
    /\ writer = "open"
    /\ ring = "pipe"
    /\ toReader = <<>>
    /\ toWriter = <<>>
    /\ held = 0
    /\ unreported = 0
    /\ reader = "open"
    /\ delivered = 0
    /\ strayRead = FALSE
    /\ strayWrite = FALSE
    /\ writerBad = FALSE
    /\ readerBad = FALSE
    /\ owed = FALSE

Close_ == [type |-> "close", n |-> 0]
End_ == [type |-> "end", n |-> 0]

(* The writer writes a piece into the ring and tells of it: as much as     *)
(* there is room for, at most.                                             *)
Send ==
    /\ alive /\ writer = "open" /\ Hostile # "writer"
    /\ \E n \in 1..Min(toSend, Room) :
        /\ toSend' = toSend - n
        /\ unread' = unread + n
        /\ toReader' = Append(toReader, [type |-> "data", n |-> n])
    /\ strayWrite' = (strayWrite \/ ring # "pipe")
    /\ UNCHANGED <<alive, writer, ring, toWriter, held, unreported, reader, delivered,
                   strayRead, writerBad, readerBad, owed>>

(* The writer has sent everything: the end. The ring stays the pipe's.     *)
End ==
    /\ alive /\ writer = "open" /\ toSend = 0 /\ Hostile # "writer"
    /\ writer' = "ended"
    /\ ring' = IF Mutation = "give_back_at_end" THEN "pool" ELSE ring
    /\ toReader' = Append(toReader, End_)
    /\ UNCHANGED <<alive, toSend, unread, toWriter, held, unreported, reader,
                   delivered, strayRead, strayWrite, writerBad, readerBad, owed>>

(* The writer takes the next message from the reader.                      *)
WriterReceive ==
    /\ alive /\ toWriter # <<>>
    /\ LET m == Head(toWriter) IN
        /\ toWriter' = Tail(toWriter)
        /\ IF Hostile = "writer" THEN
               \* A writer's end that is not ours makes of it what it likes.
               UNCHANGED <<unread, writer, ring, toReader, writerBad>>
           ELSE IF m.type = "read" THEN
               IF writer # "open" THEN
                   \* A report that crossed the pipe's end: let go.
                   /\ writerBad' = (writerBad \/ Mutation = "stale_report_is_bad")
                   /\ UNCHANGED <<unread, writer, ring, toReader>>
               ELSE IF m.n > unread /\ Mutation # "no_overread_check" THEN
                   /\ writerBad' = TRUE
                   /\ UNCHANGED <<unread, writer, ring, toReader>>
               ELSE
                   /\ unread' = unread - m.n
                   /\ UNCHANGED <<writer, ring, toReader, writerBad>>
           ELSE IF m.type = "freed" THEN
               \* The reader names its ring again: free here only once this
               \* pipe's close came, which was before.
               /\ writerBad' = (writerBad \/ writer # "closed")
               /\ UNCHANGED <<unread, writer, ring, toReader>>
           ELSE IF writer = "closed" THEN
               \* Closed twice.
               /\ writerBad' = TRUE
               /\ UNCHANGED <<unread, writer, ring, toReader>>
           ELSE
               \* The close: the writer stops. Its ring is free; the reader's
               \* is once the reader has the end, which the writer sends now
               \* if it hadn't.
               /\ writer' = IF writer = "open" /\ Mutation = "close_keeps_writing"
                            THEN "open" ELSE "closed"
               /\ ring' = IF Owner = "writer" /\ ring = "pipe" THEN "pool" ELSE ring
               /\ toReader' = IF /\ Owner = "reader" /\ writer = "open"
                                 /\ Mutation # "no_end_after_close"
                              THEN Append(toReader, End_) ELSE toReader
               /\ UNCHANGED <<unread, writerBad>>
    /\ alive' = ~writerBad'
    /\ UNCHANGED <<toSend, held, unreported, reader, delivered, strayRead, strayWrite,
                   readerBad, owed>>

(* A free ring is written for another pipe, or let go (the free ones past  *)
(* the spare amount are). The reader's it names to the writer either way.  *)
Freed(state) ==
    /\ ring' = state
    /\ toWriter' = IF Owner = "reader" THEN Append(toWriter, [type |-> "freed", n |-> 0])
                   ELSE toWriter
    /\ UNCHANGED <<alive, toSend, unread, writer, toReader, held, unreported, reader,
                   delivered, strayRead, strayWrite, writerBad, readerBad, owed>>

Reuse == alive /\ ring = "pool" /\ Freed("reused")

Withdraw ==
    /\ alive
    /\ \/ ring = "pool"
       \/ Mutation = "withdraw_before_close" /\ ring = "pipe" /\ writer = "ended"
    /\ Freed("withdrawn")

(* The reader's end takes the next message from the writer: bytes that are *)
(* in the ring for it to read, or the end.                                 *)
ReaderReceive ==
    /\ alive /\ toReader # <<>>
    /\ LET m == Head(toReader) IN
        /\ toReader' = Tail(toReader)
        /\ IF m.type = "data" THEN
               IF reader # "open" THEN
                   \* Bytes that crossed the close, or (from a writer that is
                   \* not ours) came after the end: let go, not read.
                   /\ readerBad' = (readerBad \/ (reader = "closed" /\ Mutation = "stale_data_is_bad"))
                   /\ UNCHANGED <<held, reader, ring>>
               ELSE IF held + m.n > Capacity /\ Mutation # "no_overrun_check" THEN
                   \* More than the pipe holds: the writer's mistake.
                   /\ readerBad' = TRUE
                   /\ UNCHANGED <<held, reader, ring>>
               ELSE
                   /\ held' = held + m.n
                   /\ UNCHANGED <<reader, ring, readerBad>>
           ELSE
               /\ reader' = IF reader = "open" THEN "ended" ELSE reader
               \* The reader's ring: free once it closed too.
               /\ ring' = IF /\ Owner = "reader" /\ ring = "pipe"
                             /\ (reader = "closed" \/ Mutation = "free_at_end")
                          THEN "pool" ELSE ring
               /\ UNCHANGED <<held, readerBad>>
    /\ alive' = ~readerBad'
    /\ UNCHANGED <<toSend, unread, writer, toWriter, unreported, delivered, strayRead,
                   strayWrite, writerBad, owed>>

(* The reader's user reads some of what is held, copied out of the ring;   *)
(* past the threshold, the reader says how much it read since it last said.*)
Read ==
    /\ alive /\ reader # "closed" /\ Hostile # "reader"
    /\ \E n \in 1..held :
        /\ held' = held - n
        /\ delivered' = delivered + n
        /\ IF unreported + n >= Threshold THEN
               /\ toWriter' = Append(toWriter, [type |-> "read", n |-> unreported + n])
               /\ unreported' = IF Mutation = "no_report_reset" THEN unreported + n ELSE 0
           ELSE
               /\ unreported' = unreported + n
               /\ UNCHANGED toWriter
    /\ strayRead' = (strayRead \/ ring # "pipe")
    /\ UNCHANGED <<alive, toSend, unread, writer, ring, toReader, reader, strayWrite,
                   writerBad, readerBad, owed>>

(* The reader's user lets the pipe go, whether it wants no more or read to *)
(* the end: what is held is let go, and the writer is told, once. The      *)
(* reader's ring is free if the end came.                                  *)
Close ==
    /\ alive /\ reader # "closed" /\ Hostile # "reader"
    /\ reader' = "closed"
    /\ held' = 0
    /\ ring' = IF /\ Owner = "reader" /\ ring = "pipe"
                  /\ (reader = "ended" \/ Mutation = "free_at_close")
               THEN "pool" ELSE ring
    /\ IF Owner = "reader" /\ Mutation = "close_after_free" THEN
           \* Told after: what frees the ring comes first.
           /\ owed' = TRUE
           /\ UNCHANGED toWriter
       ELSE
           /\ toWriter' = IF Mutation = "no_close_at_end" /\ reader = "ended" THEN toWriter
                          ELSE Append(toWriter, Close_)
           /\ UNCHANGED owed
    /\ UNCHANGED <<alive, toSend, unread, writer, toReader, unreported, delivered,
                   strayRead, strayWrite, writerBad, readerBad>>

TellClose ==
    /\ alive /\ owed
    /\ owed' = FALSE
    /\ toWriter' = Append(toWriter, Close_)
    /\ UNCHANGED <<alive, toSend, unread, writer, ring, toReader, held, unreported,
                   reader, delivered, strayRead, strayWrite, writerBad, readerBad>>

(* A reader's end that is not ours: any report, a close, at any time (a    *)
(* few at once at most, to keep the model finite).                         *)
HostileSend ==
    /\ alive /\ Hostile = "reader" /\ Len(toWriter) < 2
    /\ \/ \E n \in 0..(Capacity + 1) :
              toWriter' = Append(toWriter, [type |-> "read", n |-> n])
       \/ toWriter' = Append(toWriter, Close_)
    /\ UNCHANGED <<alive, toSend, unread, writer, ring, toReader, held, unreported,
                   reader, delivered, strayRead, strayWrite, writerBad, readerBad, owed>>

(* A writer's end that is not ours: says it wrote any count of bytes, or   *)
(* ended, at any time (four messages in all, a few at once at most, to     *)
(* keep the model finite and small: one past the room is enough to        *)
(* overrun, and an end before, between or after bytes enough to free the   *)
(* ring at the wrong time).                                                *)
HostileWrite ==
    /\ alive /\ Hostile = "writer" /\ Total - toSend < Min(Total, 4) /\ Len(toReader) < 2
    /\ toSend' = toSend - 1
    /\ \/ \E n \in 0..(Capacity + 1) :
              toReader' = Append(toReader, [type |-> "data", n |-> n])
       \/ toReader' = Append(toReader, End_)
    /\ UNCHANGED <<alive, unread, writer, ring, toWriter, held, unreported, reader,
                   delivered, strayRead, strayWrite, writerBad, readerBad, owed>>

(* Either process goes, or the channel is closed.                          *)
Cut ==
    /\ alive
    /\ alive' = FALSE
    /\ UNCHANGED <<toSend, unread, writer, ring, toReader, toWriter, held, unreported,
                   reader, delivered, strayRead, strayWrite, writerBad, readerBad, owed>>

Next == Send \/ End \/ WriterReceive \/ Reuse \/ Withdraw \/ ReaderReceive \/ Read
        \/ Close \/ TellClose \/ HostileSend \/ HostileWrite \/ Cut

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------

Message == [type : {"data", "end", "read", "close", "freed"}, n : 0..(Capacity + Total + 1)]

TypeOK ==
    /\ alive \in BOOLEAN
    /\ toSend \in 0..Total
    /\ unread \in Int
    /\ writer \in {"open", "ended", "closed"}
    /\ ring \in {"pipe", "pool", "reused", "withdrawn"}
    /\ toReader \in Seq(Message)
    /\ toWriter \in Seq(Message)
    /\ held \in Nat
    /\ unreported \in Nat
    /\ reader \in {"open", "ended", "closed"}
    /\ delivered \in Nat
    /\ strayRead \in BOOLEAN
    /\ strayWrite \in BOOLEAN
    /\ writerBad \in BOOLEAN
    /\ readerBad \in BOOLEAN
    /\ owed \in BOOLEAN

(* The writer's count of what is sent and not reported read never leaves   *)
(* the pipe's capacity: holds whatever the reader's end sends.             *)
WindowBound == 0 <= unread /\ unread <= Capacity

(* What the reader holds to read never leaves the ring: holds whatever the *)
(* writer's end says it wrote.                                             *)
HeldBound == held <= Capacity

(* Ends of ours never take each other's messages for bad ones.             *)
NoFalseBad == Hostile = "none" => (~writerBad /\ ~readerBad)

(* The reader of ours copies bytes out of the ring only while it is the    *)
(* pipe's: never what another pipe wrote, nor a ring let go; whatever the  *)
(* writer's end sends, when the ring is the reader's.                      *)
NoStrayRead == Hostile # "reader" => ~strayRead

(* The writer of ours writes the pipe's bytes only into the pipe's ring,   *)
(* whatever the reader's end sends: never one that is free.                *)
NoStrayWrite == Hostile # "writer" => ~strayWrite

(* The bytes on their way to the reader.                                   *)
RECURSIVE Bytes(_)
Bytes(s) == IF s = <<>> THEN 0
            ELSE (IF Head(s).type = "data" THEN Head(s).n ELSE 0) + Bytes(Tail(s))

(* What the writer counts as unread is what the reader hasn't reported:    *)
(* on its way, held, read and not yet said, or said and on its way back.   *)
RECURSIVE Reports(_)
Reports(s) == IF s = <<>> THEN 0
              ELSE (IF Head(s).type = "read" THEN Head(s).n ELSE 0) + Reports(Tail(s))

Accounted ==
    (Hostile = "none" /\ alive /\ writer = "open" /\ reader # "closed")
        => unread = Bytes(toReader) + held + unreported + Reports(toWriter)

(* No byte is lost or made up: while nothing is closed, what the user      *)
(* read, what is held, what is on its way and what is yet to send are all  *)
(* of them.                                                                *)
Conserved ==
    (Hostile = "none" /\ alive /\ writer # "closed" /\ reader # "closed")
        => delivered + held + Bytes(toReader) + toSend = Total

(* A writer with bytes to send is never out of room with nothing on its    *)
(* way in either direction and nothing held: it would wait for ever.       *)
NotStuck ==
    ~(/\ Hostile = "none" /\ alive /\ writer = "open" /\ reader = "open"
      /\ toSend > 0 /\ Capacity - unread = 0
      /\ toReader = <<>> /\ toWriter = <<>> /\ held = 0)

(* Once a close has reached the writer, the writer has stopped.            *)
CloseHeard ==
    (Hostile = "none" /\ alive /\ reader = "closed" /\ ~owed /\ toWriter = <<>>)
        => writer # "open"

(* Once the reader of ours let the pipe go and that reached the writer     *)
(* (and, for the reader's ring, the writer's answer reached the reader),   *)
(* the ring is the pipe's no more: none is kept for a pipe that is over.   *)
RingReturned ==
    (/\ Hostile = "none" /\ alive /\ reader = "closed" /\ ~owed /\ toWriter = <<>>
     /\ (Owner = "writer" \/ toReader = <<>>))
        => ring # "pipe"

=============================================================================
