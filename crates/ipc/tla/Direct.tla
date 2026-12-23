------------------------------- MODULE Direct ------------------------------
(***************************************************************************)
(* The regions of a direct channel: one of two children writes them and    *)
(* the other reads, neither trusts the other, and their host makes them    *)
(* (endpoint/direct.rs, core/direct.rs). Three channels, and nothing       *)
(* orders what goes by one after what goes by another: the host's to the   *)
(* writer, the host's to the reader, and the one between the two.          *)
(*                                                                         *)
(* The host makes a region, of its own accord or asked, and gives it to    *)
(* the writer; the writer maps it and says so; then the host gives it to   *)
(* the reader (where reading only is the memory's, it is sealed first:     *)
(* nobody maps it to write after); the reader maps it and says on the      *)
(* channel between them that it may be written, as it does of any region   *)
(* it has read. To the writer it is one that is out till then. In each     *)
(* child, what comes over the host's channel waits for the thread that     *)
(* serves the other channel.                                               *)
(*                                                                         *)
(* A writer that has no region long enough asks and waits. The host makes  *)
(* none while too many it made are yet to be mapped, and says nothing of   *)
(* it: the writer asks again as one that is too short comes to be free.    *)
(*                                                                         *)
(* Either end goes when it likes, and the host hears of it in its own time.*)
(*                                                                         *)
(* A hostile peer's messages are the fuzzer's and the unit tests': here    *)
(* the peers are ours. `Mutation` takes one part out; check.py lists the   *)
(* counterexample each must give.                                          *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Regions,        \* the regions that can be made: as many as the writer may have
    MaxUnmapped,    \* how many the writer may not have said it mapped
    MaxData,        \* how many pieces of data the writer sends in all
    Mutation

Mutations == {"none", "free_from_the_start", "reader_told_at_once", "writer_end_first",
              "reuse_without_release", "release_on_arrival", "ask_once", "late_word_is_bad",
              "no_unmapped_limit"}

ASSUME Mutation \in Mutations /\ MaxUnmapped \in Nat /\ MaxData \in Nat

VARIABLES
    long,       \* the regions made long (the others are too short to be waited for)
    made,       \* the regions made
    open,       \* the host has an account of the channel
    unmapped,   \* the regions made that the writer hasn't said it mapped
    readOnly,   \* the regions given to the reader: nobody maps them to write after
    sentEnds,   \* the ends the host sent: "writer", "reader"
    toWriter,   \* the host's messages to the writer, in order
    toReader,   \* the host's to the reader
    toHost,     \* the writer's to the host
    toRight,    \* the writer's to the reader, on the channel between them
    toLeft,     \* the reader's to the writer, there
    hasEnd,     \* the children that have their end
    wComing,    \* regions the writer mapped, not yet taken by the thread it writes by
    rComing,    \* regions the reader mapped, not yet taken by the thread it reads by
    pool,       \* region -> "none", "out" or "free" to the writer
    table,      \* the regions the reader may be named
    content,    \* region -> the piece of data in it (0: none yet)
    nextData,
    pending,    \* messages arrived at the reader and not yet got to
    waits,      \* the writer waits for a long region
    wOver, rOver,
    wrongRead, readerBad, writerBad, hostBad, lateMap, lost

host == <<long, made, open, unmapped, readOnly, sentEnds>>
wires == <<toWriter, toReader, toHost, toRight, toLeft>>
writer == <<wComing, pool, content, nextData, waits, wOver>>
reader == <<rComing, table, pending, rOver>>
flags == <<wrongRead, readerBad, writerBad, hostBad, lateMap, lost>>
vars == <<host, wires, hasEnd, writer, reader, flags>>

Init ==
    /\ long = {} /\ made = {} /\ open = TRUE /\ unmapped = {} /\ readOnly = {} /\ sentEnds = {}
    /\ toWriter = <<>> /\ toReader = <<>> /\ toHost = <<>> /\ toRight = <<>> /\ toLeft = <<>>
    /\ hasEnd = {} /\ wComing = {} /\ rComing = {}
    /\ pool = [r \in Regions |-> "none"]
    /\ table = {} /\ content = [r \in Regions |-> 0] /\ nextData = 1 /\ pending = <<>>
    /\ waits = FALSE /\ wOver = FALSE /\ rOver = FALSE
    /\ wrongRead = FALSE /\ readerBad = FALSE /\ writerBad = FALSE /\ hostBad = FALSE
    /\ lateMap = FALSE /\ lost = FALSE

None == "none"
Msg(t, r) == [type |-> t, r |-> r]

(* The host sends each child its end, the reader's first.                  *)
SendEnd(who) ==
    /\ who \notin sentEnds
    /\ who = "writer" => ("reader" \in sentEnds \/ Mutation = "writer_end_first")
    /\ sentEnds' = sentEnds \cup {who}
    /\ IF who = "writer"
       THEN toWriter' = Append(toWriter, Msg("end", None)) /\ UNCHANGED toReader
       ELSE toReader' = Append(toReader, Msg("end", None)) /\ UNCHANGED toWriter
    /\ UNCHANGED <<long, made, open, unmapped, readOnly, toHost, toRight, toLeft, hasEnd,
                   writer, reader, flags>>

(* A region the host may make now.                                         *)
MayMake(r) ==
    /\ open /\ ~rOver /\ r \notin made
    /\ Cardinality(unmapped) < MaxUnmapped \/ Mutation = "no_unmapped_limit"

Make(r, isLong) ==
    /\ made' = made \cup {r}
    /\ unmapped' = unmapped \cup {r}
    /\ long' = IF isLong THEN long \cup {r} ELSE long
    /\ toWriter' = Append(toWriter, Msg("grant", r))
    /\ IF Mutation = "reader_told_at_once"
       THEN readOnly' = readOnly \cup {r} /\ toReader' = Append(toReader, Msg("grant", r))
       ELSE UNCHANGED <<readOnly, toReader>>

(* Of its own accord, a short one.                                         *)
Grant(r) ==
    /\ "writer" \in sentEnds /\ MayMake(r)
    /\ Make(r, FALSE)
    /\ UNCHANGED <<open, sentEnds, toHost, toRight, toLeft, hasEnd, writer, reader, flags>>

(* A child hears from the host over its channel to it: its end, or a       *)
(* region, which it maps. One for a channel it has no end of is let go.    *)
WriterFromHost ==
    /\ toWriter # <<>>
    /\ LET m == Head(toWriter) IN
        /\ toWriter' = Tail(toWriter)
        /\ IF m.type = "end" THEN
               hasEnd' = hasEnd \cup {"writer"} /\ UNCHANGED <<wComing, lateMap, lost>>
           ELSE
               /\ UNCHANGED hasEnd
               /\ IF wOver THEN UNCHANGED <<wComing, lateMap, lost>>
                  ELSE IF "writer" \notin hasEnd THEN lost' = TRUE /\ UNCHANGED <<wComing, lateMap>>
                  ELSE /\ wComing' = wComing \cup {m.r}
                       /\ lateMap' = (lateMap \/ m.r \in readOnly)
                       /\ UNCHANGED lost
    /\ UNCHANGED <<host, toReader, toHost, toRight, toLeft, pool, content, nextData, waits,
                   wOver, reader, wrongRead, readerBad, writerBad, hostBad>>

ReaderFromHost ==
    /\ toReader # <<>>
    /\ LET m == Head(toReader) IN
        /\ toReader' = Tail(toReader)
        /\ IF m.type = "end" THEN
               hasEnd' = hasEnd \cup {"reader"} /\ UNCHANGED <<rComing, lost>>
           ELSE
               /\ UNCHANGED hasEnd
               /\ IF rOver THEN UNCHANGED <<rComing, lost>>
                  ELSE IF "reader" \notin hasEnd THEN lost' = TRUE /\ UNCHANGED rComing
                  ELSE rComing' = rComing \cup {m.r} /\ UNCHANGED lost
    /\ UNCHANGED <<host, toWriter, toHost, toRight, toLeft, writer, table, pending, rOver,
                   wrongRead, readerBad, writerBad, hostBad, lateMap>>

(* The thread that serves the channel between them takes what came.        *)
WriterTakes(r) ==
    /\ r \in wComing /\ ~wOver
    /\ wComing' = wComing \ {r}
    /\ pool' = [pool EXCEPT ![r] = IF Mutation = "free_from_the_start" THEN "free" ELSE "out"]
    /\ toHost' = Append(toHost, Msg("mapped", r))
    /\ UNCHANGED <<host, toWriter, toReader, toRight, toLeft, hasEnd, content, nextData, waits,
                   wOver, reader, flags>>

ReaderTakes(r) ==
    /\ r \in rComing /\ ~rOver
    /\ rComing' = rComing \ {r}
    /\ table' = table \cup {r}
    /\ toLeft' = Append(toLeft, r)
    /\ UNCHANGED <<host, toWriter, toReader, toHost, toRight, hasEnd, writer, pending, rOver,
                   flags>>

(* The host hears from the writer. What it says of a channel the host has  *)
(* no account of any more it said before it heard.                         *)
HostFromWriter ==
    /\ toHost # <<>>
    /\ LET m == Head(toHost) IN
        /\ toHost' = Tail(toHost)
        /\ IF ~open THEN
               /\ hostBad' = (hostBad \/ Mutation = "late_word_is_bad")
               /\ UNCHANGED <<long, made, open, unmapped, readOnly, toWriter, toReader>>
           ELSE IF m.type = "closed" THEN
               /\ open' = FALSE /\ unmapped' = {}
               /\ UNCHANGED <<long, made, readOnly, toWriter, toReader, hostBad>>
           ELSE IF m.type = "mapped" THEN
               /\ hostBad' = (hostBad \/ m.r \notin unmapped)
               /\ unmapped' = unmapped \ {m.r}
               /\ IF Mutation = "reader_told_at_once" THEN UNCHANGED <<readOnly, toReader>>
                  ELSE /\ readOnly' = readOnly \cup {m.r}
                       /\ toReader' = Append(toReader, Msg("grant", m.r))
               /\ UNCHANGED <<long, made, open, toWriter>>
           ELSE
               /\ IF \E r \in Regions : MayMake(r)
                  THEN Make(CHOOSE r \in Regions : MayMake(r), TRUE)
                  ELSE UNCHANGED <<long, made, unmapped, readOnly, toWriter, toReader>>
               /\ UNCHANGED <<open, hostBad>>
    /\ UNCHANGED <<sentEnds, toRight, toLeft, hasEnd, writer, reader, wrongRead, readerBad,
                   writerBad, lateMap, lost>>

(* The writer sends a piece in a free region.                              *)
Send(r) ==
    /\ "writer" \in hasEnd /\ ~wOver /\ nextData <= MaxData
    /\ pool[r] = "free" \/ (Mutation = "reuse_without_release" /\ pool[r] = "out" /\ content[r] # 0)
    /\ content' = [content EXCEPT ![r] = nextData]
    /\ pool' = [pool EXCEPT ![r] = "out"]
    /\ toRight' = Append(toRight, [r |-> r, d |-> nextData])
    /\ nextData' = nextData + 1
    /\ UNCHANGED <<host, toWriter, toReader, toHost, toLeft, hasEnd, wComing, waits, wOver,
                   reader, flags>>

(* The writer waits for a long region, there being none that is free, and  *)
(* asks for one as it begins to.                                           *)
Wait ==
    /\ "writer" \in hasEnd /\ ~wOver /\ ~waits
    /\ \A r \in long : pool[r] # "free"
    /\ waits' = TRUE
    /\ toHost' = Append(toHost, Msg("wanted", None))
    /\ UNCHANGED <<host, toWriter, toReader, toRight, toLeft, hasEnd, wComing, pool, content,
                   nextData, wOver, reader, flags>>

(* The writer hears a region was read: whoever waits looks again, and asks *)
(* again if it has none that is long, free or not.                         *)
WriterFromReader ==
    /\ ~wOver /\ toLeft # <<>>
    /\ LET r == Head(toLeft) IN
        /\ toLeft' = Tail(toLeft)
        /\ writerBad' = (writerBad \/ pool[r] # "out")
        /\ pool' = [pool EXCEPT ![r] = "free"]
        /\ waits' = (waits /\ r \notin long)
        /\ toHost' = IF /\ waits /\ Mutation # "ask_once"
                        /\ \A s \in long : pool[s] = "none"
                        /\ r \notin long
                     THEN Append(toHost, Msg("wanted", None)) ELSE toHost
    /\ UNCHANGED <<host, toWriter, toReader, toRight, hasEnd, wComing, content, nextData, wOver,
                   reader, wrongRead, readerBad, hostBad, lateMap, lost>>

(* A message arrives at the reader, and it gets to it later: it reads the  *)
(* region it names, then says it has.                                      *)
ReaderReceive ==
    /\ "reader" \in hasEnd /\ ~rOver /\ toRight # <<>>
    /\ LET m == Head(toRight) IN
        /\ toRight' = Tail(toRight)
        /\ readerBad' = (readerBad \/ m.r \notin table)
        /\ pending' = Append(pending, m)
        /\ toLeft' = IF Mutation = "release_on_arrival" THEN Append(toLeft, m.r) ELSE toLeft
    /\ UNCHANGED <<host, toWriter, toReader, toHost, hasEnd, writer, rComing, table, rOver,
                   wrongRead, writerBad, hostBad, lateMap, lost>>

ReaderRead ==
    /\ ~rOver /\ pending # <<>>
    /\ LET m == Head(pending) IN
        /\ pending' = Tail(pending)
        /\ wrongRead' = (wrongRead \/ content[m.r] # m.d)
        /\ toLeft' = IF Mutation = "release_on_arrival" THEN toLeft ELSE Append(toLeft, m.r)
    /\ UNCHANGED <<host, toWriter, toReader, toHost, toRight, hasEnd, writer, rComing, table,
                   rOver, readerBad, writerBad, hostBad, lateMap, lost>>

(* The writer's end is over, of its own accord or as the reader's is: what *)
(* came for it is let go, whoever waits is told, and so is the host.       *)
WriterOver ==
    /\ "writer" \in hasEnd /\ ~wOver
    /\ wOver' = TRUE /\ wComing' = {} /\ waits' = FALSE
    /\ toHost' = Append(toHost, Msg("closed", None))
    /\ UNCHANGED <<host, toWriter, toReader, toRight, toLeft, hasEnd, pool, content, nextData,
                   reader, flags>>

ReaderOver ==
    /\ "reader" \in hasEnd /\ ~rOver
    /\ rOver' = TRUE /\ rComing' = {} /\ pending' = <<>>
    /\ UNCHANGED <<host, wires, hasEnd, writer, table, flags>>

(* The reader's process gone, the host finds it so before the writer does. *)
HostForgets ==
    /\ open /\ rOver
    /\ open' = FALSE /\ unmapped' = {}
    /\ UNCHANGED <<long, made, readOnly, sentEnds, wires, hasEnd, writer, reader, flags>>

Next ==
    \/ SendEnd("writer") \/ SendEnd("reader")
    \/ \E r \in Regions : Grant(r) \/ WriterTakes(r) \/ ReaderTakes(r) \/ Send(r)
    \/ WriterFromHost \/ ReaderFromHost \/ HostFromWriter \/ WriterFromReader
    \/ ReaderReceive \/ ReaderRead \/ Wait
    \/ WriterOver \/ ReaderOver \/ HostForgets

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------

TypeOK ==
    /\ long \subseteq made /\ made \subseteq Regions
    /\ unmapped \subseteq made /\ readOnly \subseteq made
    /\ sentEnds \subseteq {"writer", "reader"} /\ hasEnd \subseteq sentEnds
    /\ pool \in [Regions -> {"none", "out", "free"}]
    /\ table \subseteq Regions
    /\ content \in [Regions -> 0..MaxData]
    /\ nextData \in 1..(MaxData + 1)

(* The reader reads the piece the message it got to was sent with.         *)
ReadsWhatWasSent == ~wrongRead

(* No message names a region the reader hasn't, though the two go by       *)
(* different channels.                                                     *)
ToldBeforeNamed == ~readerBad

(* No end of ours says what another takes for a bad message.               *)
NoFalseBad == ~writerBad /\ ~hostBad

(* The writer maps a region before anything makes it read only.            *)
MappedBeforeReadOnly == ~lateMap

(* No region comes to a child that has yet to hear of the channel: it      *)
(* would be let go, and never be anybody's to use.                         *)
NothingLost == ~lost

(* What the host keeps for a writer that maps nothing is bounded.          *)
UnmappedBound == Cardinality(unmapped) <= MaxUnmapped

(* Nobody waits for ever: with both ends there, nothing on its way and     *)
(* nothing left to read, and regions left that may be made, whoever waits  *)
(* has been given one.                                                     *)
NotStuck ==
    ~( /\ waits /\ ~rOver /\ made # Regions
       /\ {"writer", "reader"} \subseteq hasEnd
       /\ toWriter = <<>> /\ toReader = <<>> /\ toHost = <<>>
       /\ toRight = <<>> /\ toLeft = <<>>
       /\ wComing = {} /\ rComing = {} /\ pending = <<>> )

=============================================================================
