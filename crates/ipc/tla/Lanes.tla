------------------------------- MODULE Lanes -------------------------------
(***************************************************************************)
(* Regions one peer writes and another reads, with the maker of both (a    *)
(* Browser) between them and looking at neither's bytes: a lane. A lane is *)
(* a writer and a reader, fixed when its region is made; the Browser hands *)
(* the writer a mapping to write and the reader one to read, and nobody    *)
(* else ever maps it. A reader keeps its mapping for as long as it likes,  *)
(* so whatever the writer puts in a lane's region its reader can see, then *)
(* and after: the writer puts there only what is for that reader.          *)
(*                                                                         *)
(* The writer doesn't know its readers. It posts through a port whose      *)
(* other end is with some reader, or on its way; the Browser tells it      *)
(* which lane to use for that port, and takes the lane back before the     *)
(* port's other end leaves its reader: the end is only given up once the   *)
(* writer said it uses the lane no more. What the writer posted till then  *)
(* was posted to the reader that still had the port. Each telling of a     *)
(* lane has a number, which the writer's answer gives back: an answer to   *)
(* an earlier telling (one a reader's going made, which waits for none)    *)
(* is not the one the Browser waits for.                                   *)
(*                                                                         *)
(* A message whose bytes are in a lane's region goes to the port's reader  *)
(* by the region's number when that reader is the lane's (relayed), and is *)
(* copied for it otherwise (the port moved on, or was on its way). The     *)
(* writer writes a region again only once it was read, or copied.          *)
(*                                                                         *)
(* A hostile peer's messages are the fuzzer's and the unit tests': here    *)
(* the peers are ours. `Mutation` takes one part out; check.py lists the   *)
(* counterexample each must give.                                          *)
(***************************************************************************)
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    Readers,    \* the readers (renderers the port's other end may be with)
    Regions,    \* the regions that can be made
    MaxData,    \* how many pieces of data the writer posts in all
    MaxMoves,   \* how many times the port's other end arrives at a reader
    Mutation

Mutations == {"none", "write_any_region", "move_without_ack", "any_ack", "relay_to_other",
              "reuse_without_release", "release_on_relay", "regrant_after_reader_gone",
              "grant_to_two"}

ASSUME Mutation \in Mutations /\ MaxData \in Nat /\ MaxMoves \in Nat

None == "none"

VARIABLES
    lane,       \* region -> the reader it was made for, or None
    everLane,   \* region -> every reader it was ever made for
    wLane,      \* region -> the lane the writer was told it is of
    mapped,     \* reader -> the regions it was handed (it keeps them)
    out,        \* region -> the writer may not write it yet
    content,    \* region -> the piece of data in it (0: none yet)
    wrote,      \* region -> every piece ever written in it
    era,        \* piece -> the reader the writer took the port to be with
    nextData,
    home,       \* the reader the port's other end is with, or None
    wTold,      \* the lane the writer was told to use for the port
    told,       \* how many times the Browser told the writer a lane
    waits,      \* the telling the Browser waits for the writer to answer (0: none)
    moves,
    queue,      \* messages for the end while it is with no reader
    toBrowser,  \* the writer's messages to the Browser, in order
    toWriter,   \* the Browser's to the writer
    toReader,   \* reader -> the Browser's to it
    fromReader, \* reader -> its messages to the Browser
    pending,    \* reader -> messages arrived and not yet got to
    up,         \* reader -> its channel is up
    wrongRead, readerBad, browserBad

browser == <<lane, everLane, home, told, waits, moves, queue>>
writer == <<wLane, out, content, wrote, era, nextData, wTold>>
wires == <<toBrowser, toWriter, toReader, fromReader>>
readers == <<mapped, pending, up>>
flags == <<wrongRead, readerBad, browserBad>>
vars == <<browser, writer, wires, readers, flags>>

Init ==
    /\ lane = [r \in Regions |-> None]
    /\ everLane = [r \in Regions |-> {}]
    /\ wLane = [r \in Regions |-> None]
    /\ mapped = [p \in Readers |-> {}]
    /\ out = [r \in Regions |-> FALSE]
    /\ content = [r \in Regions |-> 0]
    /\ wrote = [r \in Regions |-> {}]
    /\ era = [d \in 1..MaxData |-> None]
    /\ nextData = 1
    /\ home = None /\ wTold = None /\ told = 0 /\ waits = 0 /\ moves = 0
    /\ queue = <<>> /\ toBrowser = <<>> /\ toWriter = <<>>
    /\ toReader = [p \in Readers |-> <<>>]
    /\ fromReader = [p \in Readers |-> <<>>]
    /\ pending = [p \in Readers |-> <<>>]
    /\ up = [p \in Readers |-> TRUE]
    /\ wrongRead = FALSE /\ readerBad = FALSE /\ browserBad = FALSE

Msg(t, r, d, p) == [type |-> t, r |-> r, d |-> d, p |-> p]

(* The Browser makes a region for the lane to reader p: the writer is told *)
(* of it and its lane, the reader of the region.                           *)
Grant(p, r) ==
    /\ up[p]
    /\ \/ lane[r] = None /\ everLane[r] = {}
       \/ lane[r] = None /\ Mutation = "regrant_after_reader_gone"
       \/ lane[r] # None /\ lane[r] # p /\ Mutation = "grant_to_two"
    /\ lane' = [lane EXCEPT ![r] = p]
    /\ everLane' = [everLane EXCEPT ![r] = @ \cup {p}]
    /\ toWriter' = Append(toWriter, Msg("grant", r, 0, p))
    /\ toReader' = [toReader EXCEPT ![p] = Append(@, Msg("grant", r, 0, p))]
    /\ UNCHANGED <<home, told, waits, moves, queue, writer, toBrowser, fromReader,
                   readers, flags>>

(* Whether a message goes to reader p by its region's number.              *)
Relayed(p, m) == m.r # None /\ (lane[m.r] = p \/ Mutation = "relay_to_other")

(* What reader p gets of a message for the end, and what the writer hears: *)
(* the region's number if p is the region's lane's reader, a copy          *)
(* otherwise (the region is then the writer's to write again).             *)
ToReader(p, m) == Msg("data", IF Relayed(p, m) THEN m.r ELSE None, m.d, p)
Copied(p, m) == m.r # None /\ (~Relayed(p, m) \/ Mutation = "release_on_relay")

(* The end arrives at a reader: the writer is told its lane, and what      *)
(* waited goes to the reader.                                              *)
Arrive(p) ==
    /\ home = None /\ waits = 0 /\ up[p] /\ moves < MaxMoves
    /\ home' = p /\ moves' = moves + 1 /\ told' = told + 1
    /\ LET copied == SelectSeq(queue, LAMBDA m : Copied(p, m))
       IN /\ toReader' = [toReader EXCEPT ![p] =
                 @ \o [i \in 1..Len(queue) |-> ToReader(p, queue[i])]]
          /\ toWriter' = Append(toWriter, Msg("lane", None, told + 1, p))
                 \o [i \in 1..Len(copied) |-> Msg("released", copied[i].r, 0, None)]
    /\ queue' = <<>>
    /\ UNCHANGED <<lane, everLane, waits, writer, toBrowser, fromReader, readers, flags>>

(* The reader gives the end up: the writer is told to use its lane no      *)
(* more. The end stays the reader's till the writer answers that telling.  *)
StartMove(p) ==
    /\ home = p /\ waits = 0 /\ up[p]
    /\ told' = told + 1 /\ waits' = told + 1
    /\ toWriter' = Append(toWriter, Msg("lane", None, told + 1, None))
    /\ home' = IF Mutation = "move_without_ack" THEN None ELSE home
    /\ UNCHANGED <<lane, everLane, moves, queue, writer, toBrowser, toReader,
                   fromReader, readers, flags>>

(* The writer hears from the Browser: a region of a lane, the lane to use  *)
(* for the port (none: it answers that it uses none), a region read.       *)
WriterReceive ==
    /\ toWriter # <<>>
    /\ LET m == Head(toWriter) IN
        /\ toWriter' = Tail(toWriter)
        /\ CASE m.type = "grant" ->
                    /\ wLane' = [wLane EXCEPT ![m.r] = m.p]
                    /\ UNCHANGED <<wTold, out, toBrowser>>
             [] m.type = "lane" ->
                    /\ wTold' = m.p
                    /\ toBrowser' = IF m.p = None
                                    THEN Append(toBrowser, Msg("left", None, m.d, None))
                                    ELSE toBrowser
                    /\ UNCHANGED <<wLane, out>>
             [] m.type = "released" ->
                    /\ out' = [out EXCEPT ![m.r] = FALSE]
                    /\ UNCHANGED <<wLane, wTold, toBrowser>>
    /\ UNCHANGED <<browser, content, wrote, era, nextData, toReader, fromReader,
                   readers, flags>>

(* The writer posts a piece through the port: in a free region of the lane *)
(* it was told to use, or in the message itself.                           *)
Post(r) ==
    /\ nextData <= MaxData
    /\ \/ r = None
       \/ /\ r # None
          /\ \/ wTold # None /\ wLane[r] = wTold
             \/ Mutation = "write_any_region" /\ wLane[r] # None
          /\ ~out[r] \/ Mutation = "reuse_without_release"
    /\ IF r = None THEN UNCHANGED <<content, wrote, out>>
       ELSE /\ content' = [content EXCEPT ![r] = nextData]
            /\ wrote' = [wrote EXCEPT ![r] = @ \cup {nextData}]
            /\ out' = [out EXCEPT ![r] = TRUE]
    /\ era' = [era EXCEPT ![nextData] = wTold]
    /\ toBrowser' = Append(toBrowser, Msg("data", r, nextData, None))
    /\ nextData' = nextData + 1
    /\ UNCHANGED <<browser, wLane, wTold, toWriter, toReader, fromReader, readers, flags>>

(* The Browser hears from the writer: a message for the end, or its answer *)
(* to a telling. Only the answer to the telling the Browser waits for      *)
(* gives the end up; one to an earlier telling is nothing now.             *)
BrowserFromWriter ==
    /\ toBrowser # <<>>
    /\ LET m == Head(toBrowser) IN
        /\ toBrowser' = Tail(toBrowser)
        /\ IF m.type = "left" THEN
               /\ IF (waits # 0 /\ m.d = waits) \/ Mutation = "any_ack"
                  THEN home' = None /\ waits' = 0
                  ELSE UNCHANGED <<home, waits>>
               /\ UNCHANGED <<queue, toReader, toWriter>>
           ELSE IF home = None THEN
               /\ queue' = Append(queue, m)
               /\ UNCHANGED <<home, waits, toReader, toWriter>>
           ELSE
               /\ toReader' = [toReader EXCEPT ![home] = Append(@, ToReader(home, m))]
               /\ toWriter' = IF Copied(home, m)
                              THEN Append(toWriter, Msg("released", m.r, 0, None))
                              ELSE toWriter
               /\ UNCHANGED <<home, waits, queue>>
    /\ UNCHANGED <<lane, everLane, told, moves, writer, fromReader, readers, flags>>

(* A reader's channel hands it the next message: a region it maps, or a    *)
(* message it will get to.                                                 *)
ReaderReceive(p) ==
    /\ up[p] /\ toReader[p] # <<>>
    /\ LET m == Head(toReader[p]) IN
        /\ toReader' = [toReader EXCEPT ![p] = Tail(@)]
        /\ IF m.type = "grant" THEN
               /\ mapped' = [mapped EXCEPT ![p] = @ \cup {m.r}]
               /\ UNCHANGED <<pending, readerBad>>
           ELSE
               /\ pending' = [pending EXCEPT ![p] = Append(@, m)]
               /\ readerBad' = (readerBad \/ (m.r # None /\ m.r \notin mapped[p]))
               /\ UNCHANGED mapped
    /\ UNCHANGED <<browser, writer, toBrowser, toWriter, fromReader, up, wrongRead,
                   browserBad>>

(* A reader gets to a message: it reads the region the message names, then *)
(* says it has.                                                            *)
ReaderRead(p) ==
    /\ up[p] /\ pending[p] # <<>>
    /\ LET m == Head(pending[p]) IN
        /\ pending' = [pending EXCEPT ![p] = Tail(@)]
        /\ IF m.r = None THEN UNCHANGED <<wrongRead, fromReader>>
           ELSE /\ wrongRead' = (wrongRead \/ content[m.r] # m.d)
                /\ fromReader' = [fromReader EXCEPT ![p] = Append(@, m.r)]
    /\ UNCHANGED <<browser, writer, toBrowser, toWriter, toReader, mapped, up,
                   readerBad, browserBad>>

(* The Browser hears a reader read a region: the writer is told. One that  *)
(* isn't of that reader's lane is a bad message.                           *)
BrowserFromReader(p) ==
    /\ up[p] /\ fromReader[p] # <<>>
    /\ LET r == Head(fromReader[p]) IN
        /\ fromReader' = [fromReader EXCEPT ![p] = Tail(@)]
        /\ IF lane[r] # p THEN
               /\ browserBad' = TRUE
               /\ UNCHANGED toWriter
           ELSE
               /\ toWriter' = Append(toWriter, Msg("released", r, 0, None))
               /\ UNCHANGED browserBad
    /\ UNCHANGED <<browser, writer, toBrowser, toReader, readers, wrongRead, readerBad>>

(* A reader goes: its lanes' regions are nobody's from then on (it may     *)
(* keep its mappings as long as its process lasts), and the end it had is  *)
(* with no reader: the writer is told, and no answer is waited for (nor    *)
(* any it owed counts). What the reader hadn't read is read by nobody.     *)
ReaderGone(p) ==
    /\ up[p]
    /\ up' = [up EXCEPT ![p] = FALSE]
    /\ lane' = [r \in Regions |-> IF lane[r] = p THEN None ELSE lane[r]]
    /\ IF home = p
       THEN /\ home' = None /\ waits' = 0 /\ told' = told + 1
            /\ toWriter' = Append(toWriter, Msg("lane", None, told + 1, None))
       ELSE UNCHANGED <<home, waits, told, toWriter>>
    /\ toReader' = [toReader EXCEPT ![p] = <<>>]
    /\ fromReader' = [fromReader EXCEPT ![p] = <<>>]
    /\ pending' = [pending EXCEPT ![p] = <<>>]
    /\ UNCHANGED <<everLane, moves, queue, writer, toBrowser, mapped, flags>>

Next ==
    \/ \E p \in Readers, r \in Regions : Grant(p, r)
    \/ \E p \in Readers : Arrive(p) \/ StartMove(p) \/ ReaderReceive(p) \/ ReaderRead(p)
                          \/ BrowserFromReader(p) \/ ReaderGone(p)
    \/ \E r \in Regions \cup {None} : Post(r)
    \/ WriterReceive \/ BrowserFromWriter

Spec == Init /\ [][Next]_vars

-----------------------------------------------------------------------------

TypeOK ==
    /\ lane \in [Regions -> Readers \cup {None}]
    /\ everLane \in [Regions -> SUBSET Readers]
    /\ mapped \in [Readers -> SUBSET Regions]
    /\ out \in [Regions -> BOOLEAN]
    /\ content \in [Regions -> 0..MaxData]
    /\ home \in Readers \cup {None} /\ wTold \in Readers \cup {None}
    /\ told \in Nat /\ waits \in 0..told
    /\ up \in [Readers -> BOOLEAN]

(* A reader reads the piece the message it got to was sent with.           *)
ReadsWhatWasSent == ~wrongRead

(* A message never names a region its reader wasn't handed first.          *)
ToldBeforeNamed == ~readerBad

(* Readers of ours never give back what the Browser takes for bad.         *)
NoFalseBad == ~browserBad

(* A region is only ever one reader's, and only that reader maps it.       *)
OneReaderEver ==
    /\ \A r \in Regions : Cardinality(everLane[r]) <= 1
    /\ \A p \in Readers : \A r \in mapped[p] : everLane[r] = {p}

(* Whatever a reader can see, in any region it maps, then or later, the    *)
(* writer posted while it took the port to be with that reader.            *)
SeesOnlyItsOwn ==
    \A p \in Readers : \A r \in mapped[p] : \A d \in wrote[r] : era[d] = p

(* And the writer takes the port to be with a reader only while the port's *)
(* end is that reader's to the Browser (or the reader is gone, which it    *)
(* hasn't heard yet): so what a reader can see was posted to the port      *)
(* while it had it.                                                        *)
ToldWhileThere == wTold # None => (home = wTold \/ ~up[wTold])

=============================================================================
