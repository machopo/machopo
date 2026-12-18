------------------------------- MODULE Fanout -------------------------------
(***************************************************************************)
(* One renderer's messages to several others whose contents the browser    *)
(* had no region free for: each stays with its sender (a getter) and is    *)
(* pulled later (`RelayContents`, in the browser's relay_contents.rs),     *)
(* and the receiver's IO thread holds the message till its content came    *)
(* (`RelayCollector`, in the renderer's relay_collector.rs).               *)
(*                                                                         *)
(* The sender posts `Posts` (each the receiver it is for: two to R1 and    *)
(* three to R2, between them) without waiting for anything. The browser    *)
(* hands each on to its receiver at once, its content to come under a      *)
(* number, and queues the content. It pulls a queued content when the      *)
(* sender's channel has room (`Budget` pulls at once: its pulled rings)    *)
(* and the pair has (`PerPair` at once), and sends the receiver the pipe   *)
(* after the message; the pull is done once the receiver has read the      *)
(* pipe, which holds the content till then, and its getter is let go of.   *)
(* With `StuckR2`, R2 never runs (a hung process): it reads nothing, and   *)
(* holds its pulls. The sender may be told to end: it then waits for its   *)
(* getters to be let go of, or gives up (its wait, or the browser's, runs  *)
(* out) and goes; the browser hears it gone and has what it queued of it   *)
(* come as none, and a pull it hadn't written all of comes short. Each of  *)
(* those is `messageerror` at the receiver, which hands its messages on in *)
(* order.                                                                  *)
(*                                                                         *)
(* Left out: contents in regions (which come though their sender went), a  *)
(* receiver's channel refusing a pipe, the retries (a content waits as     *)
(* long as it can't start here; the sender's ring is free again a little   *)
(* before the receiver's pipe is read), messages of several contents, a    *)
(* content several receivers pull (a `BroadcastChannel`'s: its getter is   *)
(* counted, and let go of as the last pull is done), other destinations    *)
(* than one window per receiver, and receivers ending.                     *)
(* The sender's ending (in the renderer's child_process.rs and the         *)
(* browser's render_process_host.rs, files that change for much else) is   *)
(* not named below: their tests hold it to the model.                      *)
(*                                                                         *)
(* What must hold:                                                         *)
(*   - `WithinBudget`, `WithinPair`: no more pulls at once than the        *)
(*     sender's channel has room for, nor than a pair's.                   *)
(*   - `ReleasedOnceAfterPull`: a getter is let go of once, not while it   *)
(*     is pulled, and never pulled after.                                  *)
(*   - `PostNeverWaits`: a sender that runs can always post.               *)
(*   - `InOrder`: each receiver hands its messages on in the order they    *)
(*     were posted.                                                        *)
(*   - `ErrOnlyIfForced`: a message is `messageerror` only if its sender   *)
(*     went with getters held (it gave up waiting, or was ended).          *)
(*   - `DeliveredWhenSettled`: once nothing but the sender's ending can    *)
(*     happen, each receiver that runs has had every message posted to it, *)
(*     however stuck the others.                                           *)
(*                                                                         *)
(* The Rust it describes, and its SHA-256 when the model was last read     *)
(* against it (`python3 scripts/sanity.py tla` checks them; after reading  *)
(* the model again, `python3 scripts/sanity.py tla --update` writes them): *)
(***************************************************************************)
\* describes crates/browser/src/relay_contents.rs sha256:04ee6c065c538068313d877016b507460f515c010bdd80c0a97b08ef63db77ec
\* describes crates/renderer/src/relay_collector.rs sha256:9c66d94ded27188a62ee7e67f2693203a091aa4042fd32515cecf46b684d0cbd
EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
    StuckR2,    \* R2 never runs
    Budget,     \* the pulls the sender's channel has room for at once
    PerPair,    \* the pulls for one receiver at once
    Mutation

\* The receiver of each post, in the order the sender posts.
Posts == <<"R1", "R2", "R2", "R2", "R1">>
\* The receivers that never run.
Stuck == IF StuckR2 THEN {"R2"} ELSE {}

Mutations == {"none", "no_pair_limit", "release_at_start", "exit_at_once",
              "no_fail_on_gone", "no_answer_on_fail", "out_of_order", "post_waits"}

N == Len(Posts)
Is == 1..N
Rs == {Posts[i] : i \in Is}

ASSUME Mutation \in Mutations /\ StuckR2 \in BOOLEAN /\ Budget \in Nat /\ PerPair \in Nat

VARIABLES
    posted,     \* how many posts the sender made
    sender,     \* "running", "ending", "gone"
    forced,     \* it went with getters held
    getter,     \* [i -> "none", "held", "released", "gone"]: post i's at the sender
    toB,        \* the posts on their way to the browser
    seenGone,   \* the browser heard the sender gone (`renderer_gone`)
    entry,      \* [i -> "none", "queued", "pulling", "done"]: the browser's
    failed,     \* [i -> BOOLEAN]: post i's content comes as none
    fed,        \* [i -> BOOLEAN]: the sender wrote all of post i's pull
    toR,        \* [r -> Seq]: the browser's channel to each receiver
    rstate,     \* [i -> "none", "waiting", "reading", "ok", "err"]: at its receiver
    held,       \* [r -> Seq]: the messages each receiver holds, in order
    delivered,  \* [r -> Seq]: what each handed on: [i |-> post, ok |-> its content came]
    badRelease  \* a getter let go of twice, or pulled after it was

vars == <<posted, sender, forced, getter, toB, seenGone, entry, failed, fed, toR,
          rstate, held, delivered, badRelease>>

Pulling == {i \in Is : entry[i] = "pulling"}
PairPulls(r) == Cardinality({i \in Pulling : Posts[i] = r})

Init ==
    /\ posted = 0
    /\ sender = "running"
    /\ forced = FALSE
    /\ getter = [i \in Is |-> "none"]
    /\ toB = <<>>
    /\ seenGone = FALSE
    /\ entry = [i \in Is |-> "none"]
    /\ failed = [i \in Is |-> FALSE]
    /\ fed = [i \in Is |-> FALSE]
    /\ toR = [r \in Rs |-> <<>>]
    /\ rstate = [i \in Is |-> "none"]
    /\ held = [r \in Rs |-> <<>>]
    /\ delivered = [r \in Rs |-> <<>>]
    /\ badRelease = FALSE

\* The getter of post `i` let go of by the browser: its sender is told,
\* unless it is gone.
Release(i) ==
    /\ getter' = [getter EXCEPT ![i] = IF @ = "held" THEN "released" ELSE @]
    /\ badRelease' = (badRelease \/ getter[i] \in {"none", "released"})

(***************************************************************************)
(* The sender. With the mutation "post_waits" a post waits for room to     *)
(* pull in.                                                                *)
(***************************************************************************)
CanPost ==
    /\ sender = "running" /\ posted < N
    /\ Mutation = "post_waits" => Cardinality(Pulling) < Budget

Post ==
    /\ CanPost
    /\ posted' = posted + 1
    /\ getter' = [getter EXCEPT ![posted + 1] = "held"]
    /\ toB' = Append(toB, posted + 1)
    /\ UNCHANGED <<sender, forced, seenGone, entry, failed, fed, toR, rstate, held,
                   delivered, badRelease>>

\* The sender writes a pull's bytes (its IO thread, which serves pulls
\* till the process goes).
Feed(i) ==
    /\ entry[i] = "pulling" /\ ~fed[i] /\ sender # "gone"
    /\ fed' = [fed EXCEPT ![i] = TRUE]
    /\ UNCHANGED <<posted, sender, forced, getter, toB, seenGone, entry, failed, toR,
                   rstate, held, delivered, badRelease>>

SenderEnds ==
    /\ sender = "running"
    /\ sender' = "ending"
    /\ UNCHANGED <<posted, forced, getter, toB, seenGone, entry, failed, fed, toR,
                   rstate, held, delivered, badRelease>>

Gone(isForced) ==
    /\ sender' = "gone"
    /\ forced' = isForced
    /\ getter' = [i \in Is |-> IF getter[i] = "held" THEN "gone" ELSE getter[i]]
    /\ UNCHANGED <<posted, toB, seenGone, entry, failed, fed, toR, rstate, held,
                   delivered, badRelease>>

\* Every getter let go of: it goes. With the mutation "exit_at_once" it
\* goes without waiting.
SenderExits ==
    /\ sender = "ending"
    /\ Mutation = "exit_at_once" \/ \A i \in Is : getter[i] # "held"
    /\ Gone(FALSE)

\* Its wait, or the browser's, ran out.
SenderGivesUp ==
    /\ sender = "ending"
    /\ \E i \in Is : getter[i] = "held"
    /\ Mutation # "exit_at_once"
    /\ Gone(TRUE)

(***************************************************************************)
(* The browser.                                                            *)
(***************************************************************************)
\* A post handed on: its message now, its content under a number.
Route ==
    /\ toB # <<>>
    /\ LET i == Head(toB) IN
       /\ toB' = Tail(toB)
       /\ entry' = [entry EXCEPT ![i] = "queued"]
       \* Its sender gone already: it comes as none.
       /\ failed' = [failed EXCEPT ![i] = seenGone /\ Mutation # "no_fail_on_gone"]
       /\ toR' = [toR EXCEPT ![Posts[i]] = Append(@, [k |-> "msg", i |-> i])]
    /\ UNCHANGED <<posted, sender, forced, getter, seenGone, fed, rstate, held,
                   delivered, badRelease>>

\* A queued content pulled, its pipe sent after its message. A sender that
\* went refuses it. With the mutation "release_at_start" its getter is let
\* go of as its pipe is sent.
StartPull(i) ==
    /\ entry[i] = "queued" /\ ~failed[i] /\ getter[i] # "gone"
    /\ Cardinality(Pulling) < Budget
    /\ Mutation = "no_pair_limit" \/ PairPulls(Posts[i]) < PerPair
    /\ entry' = [entry EXCEPT ![i] = "pulling"]
    /\ toR' = [toR EXCEPT ![Posts[i]] = Append(@, [k |-> "content", i |-> i])]
    /\ IF Mutation = "release_at_start" THEN Release(i)
       ELSE /\ badRelease' = (badRelease \/ getter[i] = "released")
            /\ UNCHANGED getter
    /\ UNCHANGED <<posted, sender, forced, toB, seenGone, failed, fed, rstate, held,
                   delivered>>

\* A content that won't come answered as none. With the mutation
\* "no_answer_on_fail" it is let go of, and nothing said.
Fail(i) ==
    /\ entry[i] = "queued" /\ failed[i]
    /\ entry' = [entry EXCEPT ![i] = "done"]
    /\ toR' = IF Mutation = "no_answer_on_fail" THEN toR
              ELSE [toR EXCEPT ![Posts[i]] = Append(@, [k |-> "none", i |-> i])]
    /\ Release(i)
    /\ UNCHANGED <<posted, sender, forced, toB, seenGone, failed, fed, rstate, held,
                   delivered>>

\* The browser hears the sender gone: what it queued comes as none. With
\* the mutation "no_fail_on_gone" it waits.
SeeGone ==
    /\ sender = "gone" /\ ~seenGone
    /\ seenGone' = TRUE
    /\ failed' = IF Mutation = "no_fail_on_gone" THEN failed
                 ELSE [i \in Is |-> failed[i] \/ entry[i] = "queued"]
    /\ UNCHANGED <<posted, sender, forced, getter, toB, entry, fed, toR, rstate, held,
                   delivered, badRelease>>

(***************************************************************************)
(* A receiver that runs: its IO thread.                                    *)
(***************************************************************************)
Receive(r) ==
    /\ r \notin Stuck /\ toR[r] # <<>>
    /\ LET m == Head(toR[r]) IN
       /\ toR' = [toR EXCEPT ![r] = Tail(@)]
       /\ CASE m.k = "msg" ->
                 /\ held' = [held EXCEPT ![r] = Append(@, m.i)]
                 /\ rstate' = [rstate EXCEPT ![m.i] = "waiting"]
            [] m.k = "content" ->
                 /\ rstate' = [rstate EXCEPT ![m.i] = "reading"]
                 /\ UNCHANGED held
            [] m.k = "none" ->
                 /\ rstate' = [rstate EXCEPT ![m.i] = "err"]
                 /\ UNCHANGED held
    /\ UNCHANGED <<posted, sender, forced, getter, toB, seenGone, entry, failed, fed,
                   delivered, badRelease>>

\* A pipe read to its end: all of it, or short (its sender went before it
\* wrote all of it). The pull is done: its getter is let go of.
ReadDone(i) ==
    /\ Posts[i] \notin Stuck /\ rstate[i] = "reading"
    /\ fed[i] \/ sender = "gone"
    /\ rstate' = [rstate EXCEPT ![i] = IF fed[i] THEN "ok" ELSE "err"]
    /\ entry' = [entry EXCEPT ![i] = "done"]
    /\ IF Mutation = "release_at_start" THEN UNCHANGED <<getter, badRelease>>
       ELSE Release(i)
    /\ UNCHANGED <<posted, sender, forced, toB, seenGone, failed, fed, toR, held,
                   delivered>>

\* The first message held, its content come (or not to come), handed on.
\* With the mutation "out_of_order", any whose content came.
Deliver(r) ==
    /\ r \notin Stuck
    /\ \E k \in DOMAIN held[r] :
         /\ k = 1 \/ Mutation = "out_of_order"
         /\ rstate[held[r][k]] \in {"ok", "err"}
         /\ delivered' = [delivered EXCEPT ![r] =
                            Append(@, [i |-> held[r][k], ok |-> rstate[held[r][k]] = "ok"])]
         /\ held' = [held EXCEPT ![r] =
                       [j \in 1..(Len(@) - 1) |-> IF j < k THEN @[j] ELSE @[j + 1]]]
    /\ UNCHANGED <<posted, sender, forced, getter, toB, seenGone, entry, failed, fed, toR,
                   rstate, badRelease>>

\* What may happen but the sender's ending.
Progress ==
    \/ Post
    \/ SenderExits
    \/ Route
    \/ SeeGone
    \/ \E i \in Is : Feed(i) \/ StartPull(i) \/ Fail(i) \/ ReadDone(i)
    \/ \E r \in Rs : Receive(r) \/ Deliver(r)

Next == Progress \/ SenderEnds \/ SenderGivesUp

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ posted \in 0..N
    /\ sender \in {"running", "ending", "gone"}
    /\ getter \in [Is -> {"none", "held", "released", "gone"}]
    /\ entry \in [Is -> {"none", "queued", "pulling", "done"}]
    /\ rstate \in [Is -> {"none", "waiting", "reading", "ok", "err"}]

WithinBudget == Cardinality(Pulling) <= Budget

WithinPair == \A r \in Rs : PairPulls(r) <= PerPair

ReleasedOnceAfterPull ==
    /\ ~badRelease
    /\ \A i \in Is : entry[i] = "pulling" => getter[i] # "released"

PostNeverWaits == (sender = "running" /\ posted < N) => CanPost

InOrder ==
    \A r \in Rs : \A a, b \in DOMAIN delivered[r] :
        a < b => delivered[r][a].i < delivered[r][b].i

ErrOnlyIfForced ==
    \A r \in Rs : \A k \in DOMAIN delivered[r] : delivered[r][k].ok \/ forced

\* The posts made to `r`, in order.
PostedTo(r) == SelectSeq([i \in 1..posted |-> i], LAMBDA i : Posts[i] = r)

DeliveredWhenSettled ==
    ~ENABLED Progress =>
        \A r \in Rs \ Stuck :
            [k \in DOMAIN delivered[r] |-> delivered[r][k].i] = PostedTo(r)

=============================================================================
