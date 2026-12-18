#!/usr/bin/env python3
"""Model-check protocol's requests with TLC: Requests.tla (a call that waits
for its answer across the channel, either way, the tables of the calls
that wait, and the responder of the side that answers, which answers once
or says the request failed), Bodies.tla (the body of a load the renderer
takes whole: through a data pipe the renderer's IO thread collects) and
Ports.tla (a message port's ends moving between renderers through the
browser's router, and closed when the message they go in goes nowhere;
what is posted through them arriving in order, its contents let go of
once)
and Fanout.tla (one renderer's messages to several, their contents pulled
after them, a few at once for each, one receiver stuck, the sender
ending).
It is checked as it is, and with each part of it taken out (its
`Mutation`): the first must hold, and each mutation must give the
counterexample listed below.

TLC comes from the TLA+ tools' release (pinned, checked against its
SHA-256, kept in target/tla/); Java is the machine's (`java` on PATH,
$JAVA_HOME, or Homebrew's openjdk; --java to name one). The model names
the Rust it describes with their SHA-256: `python3 scripts/sanity.py tla`
checks them.
"""

import argparse
import hashlib
import os
import re
import shutil
import subprocess
import sys
import time
import urllib.request
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
OUT = ROOT / "target" / "tla"

TLC_VERSION = "1.7.4"
TLC_URL = f"https://github.com/tlaplus/tlaplus/releases/download/v{TLC_VERSION}/tla2tools.jar"
TLC_SHA256 = "936a262061c914694dfd669a543be24573c45d5aa0ff20a8b96b23d01e050e88"

REQUESTS = ["TypeOK", "OneResult", "EndsWithResult", "OwnResult", "NoWaitForNothing",
            "TableHoldsOnlyWaiting", "EmptyWhenClosed"]

BODIES = ["TypeOK", "OneResult", "NoStray", "WholeBody", "WithinLimit", "NoWaitForNothing",
          "EntryNotLeft", "WriteNotStuck", "EmptyWhenClosed"]

RETIREMENT = ["TypeOK", "NoFalseBadMessage", "ForgedAlwaysRejected",
              "AckBounded", "ReclaimedWhenQuiescent"]

FRAMES = ["TypeOK", "NoFalseBadMessage", "ConvergesWhenQuiescent"]

PORTS = ["TypeOK", "PipesWholeOrClosed", "NothingToClosedPort", "NoFalseBadMessage",
         "ReclaimedWhenQuiescent", "ContentsLeaveOnce", "NothingHeldWhenQuiescent", "InOrderOnce"]

FANOUT = ["TypeOK", "WithinBudget", "WithinPair", "ReleasedOnceAfterPull", "PostNeverWaits",
          "InOrder", "ErrOnlyIfForced", "DeliveredWhenSettled"]

# Each model's sizes (its constants but `Mutation`), and its checks:
# (mutation, extra constants, invariants checked, the invariant TLC must
# find violated or None when all must hold, why). A check is run once with
# each set of constants its extra ones and the sizes make.
MODELS = {
    "Requests": {
        "sizes": [{"Calls": "2", "Async": "FALSE", "Tables": "1"},
                  {"Calls": "3", "Async": "FALSE", "Tables": "2"},
                  {"Calls": "2", "Async": "TRUE", "Tables": "2"}],
        "checks": [
            ("none", {}, REQUESTS, None, "requests and their answers"),
            ("register_after_send", {}, ["NoWaitForNothing"], "NoWaitForNothing",
             "a call registered after it was sent: the answer that came first was dropped, and it waits"),
            ("not_sent_waits", {}, ["NoWaitForNothing"], "NoWaitForNothing",
             "a call the channel refused waits for an answer to a request never sent"),
            ("no_drop_failure", {}, ["NoWaitForNothing"], "NoWaitForNothing",
             "a request the side that answers let go of, unanswered and unsaid: its call waits"),
            ("no_refused_failure", {}, ["NoWaitForNothing"], "NoWaitForNothing",
             "an answer the channel refused, and nothing in its place: its call waits"),
            ("keep_late_answers", {}, ["TableHoldsOnlyWaiting"], "TableHoldsOnlyWaiting",
             "an answer to a call that gave up kept for good"),
            ("give_up_keeps_call", {}, ["TableHoldsOnlyWaiting"], "TableHoldsOnlyWaiting",
             "a call that gave up left in the table"),
            ("close_keeps_table", {}, ["EmptyWhenClosed"], "EmptyWhenClosed",
             "calls left in the table of a side whose channel is over"),
            ("reused_number", {}, ["OwnResult"], "OwnResult",
             "a number used again: the next call takes the answer to one that gave up"),
            ("no_refused_part_failure", {}, ["NoWaitForNothing"], "NoWaitForNothing",
             "a part the channel refused, and nothing in its place: its call waits"),
            ("part_ends_call", {}, ["EndsWithResult"], "EndsWithResult",
             "a part taken as the answer: the call ends before its answer"),
            ("forget_while_waiting", {}, ["NoWaitForNothing"], "NoWaitForNothing",
             "a request the side that answers let go of saying nothing while its call waits"),
            ("failure_to_another_table", {"Tables": "2"}, ["NoWaitForNothing"], "NoWaitForNothing",
             "a failure handed to the tables not of its call's kind: none waits for it, and the call waits"),
            ("end_told_to_one_table", {"Tables": "2"}, ["NoWaitForNothing"], "NoWaitForNothing",
             "the channel's end told to one table (the tabs a renderer has frames in): another's call waits"),
        ],
    },
    "Bodies": {
        "sizes": [{"Calls": "1", "MaxBody": "4", "Capacity": "1", "Limit": "2"},
                  {"Calls": "2", "MaxBody": "3", "Capacity": "1", "Limit": "2"}],
        "checks": [
            ("none", {}, BODIES, None, "a body through a pipe the IO thread collects"),
            ("hand_over_at_pipe_end", {}, ["WholeBody"], "WholeBody",
             "the body handed on at the pipe's end, before the answer: one that failed on the way goes as if whole"),
            ("failure_not_looked_up", {}, ["EntryNotLeft"], "EntryNotLeft",
             "a failure of a load the IO thread collects passed on: its entry waits for an answer that went by"),
            ("answer_not_looked_up", {}, ["NoStray"], "NoStray",
             "an answer of a load the IO thread collects passed on: the waiting side takes the load's end for its body"),
            ("forget_started", {}, ["EntryNotLeft"], "EntryNotLeft",
             "a load whose part went cancelled saying nothing: its pipe ends, and the IO thread waits for an answer"),
            ("no_limit", {}, ["WithinLimit"], "WithinLimit",
             "the IO thread collects a body past its limit"),
            ("limit_keeps_pipe", {"MaxBody": "4"}, ["WriteNotStuck"], "WriteNotStuck",
             "a body past the limit failed, its pipe kept unread: the browser's write waits for good"),
            ("limit_waits_for_answer", {}, ["EntryNotLeft"], "EntryNotLeft",
             "a body past the limit after its good answer came: its entry waits for the answer again"),
            ("close_keeps_table", {}, ["EmptyWhenClosed"], "EmptyWhenClosed",
             "the IO thread's table kept once the channel is over"),
        ],
    },
    "Retirement": {
        "sizes": [{"Objects": "2", "MaxUses": "2"},
                  {"Objects": "3", "MaxUses": "1"}],
        "checks": [
            ("none", {}, RETIREMENT, None, "monotonic epoch retirement barrier"),
            ("forget_retire", {}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "retiring an ID without recording it in RetiredSet kills in-flight messages"),
            ("single_frame_prune", {}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "pruning a retired ID before the peer acks kills a later message sent before the peer saw retirement"),
            ("fifo_evict", {}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "evicting the oldest unacked retired ID from a fixed FIFO kills its in-flight message"),
            ("early_ack", {}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "acknowledging the barrier before stopping local uses lets the browser reclaim while uses follow"),
            ("no_reclaim", {}, ["ReclaimedWhenQuiescent"], "ReclaimedWhenQuiescent",
             "ignoring acks leaks retired entries after channels drain"),
            ("accept_unknown", {}, ["ForgedAlwaysRejected"], "ForgedAlwaysRejected",
             "silently accepting unknown IDs defeats bad-message detection for forged IDs"),
        ],
    },
    "Frames": {
        "sizes": [{"MaxOps": "2"}],
        "checks": [
            ("none", {}, FRAMES, None, "frame swap, speculative, detach, and child-creation interleavings"),
            ("race_a_remote_unretired", {}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "Race A: forgetting to retire the old RemoteFrameToken on SwapRemoteToLocal kills in-flight parent ops"),
            ("race_b_speculative_unknown", {}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "Race B: rejecting a same-parent Speculative LocalFrameToken before DidCommitNavigation kills parent ops"),
            ("race_c_descendant_unretired", {}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "Race C: failing to retire detached descendant tokens kills racing child frame messages"),
            ("race_c_child_under_retired_unretired", {}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "Race C: absorbing DidCreateChildFrame under a retired/speculative parent without retiring the new child kills its follow-ups"),
            ("early_ack", {}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "acknowledging frame retirement before applying the swap lets the browser reclaim while old tokens remain in use"),
            ("no_reclaim", {}, ["ConvergesWhenQuiescent"], "ConvergesWhenQuiescent",
             "ignoring AckFrameLifecycleEpoch leaks retired frame tokens after quiescence"),
        ],
    },
    "Ports": {
        "sizes": [{"MaxPosts": "1"}, {"MaxPosts": "2"}],
        "checks": [
            ("none", {"Carrier": '"port"'}, PORTS, None,
             "a port shipped through a port, its pipe's ends posting, closing and given back"),
            ("none", {"Carrier": '"window"'}, PORTS, None,
             "a port shipped in a window's message the UI thread delivers"),
            ("arrive_unsent", {"Carrier": '"port"'}, ["PipesWholeOrClosed"], "PipesWholeOrClosed",
             "the ports of a message not sent taken as arrived: the renderer never has them, and the other end is never told"),
            ("arrive_unsent", {"Carrier": '"window"'}, ["PipesWholeOrClosed"], "PipesWholeOrClosed",
             "the ports of a window's message not sent taken as arrived"),
            ("arrive_before_send", {"Carrier": '"port"'}, ["NothingToClosedPort"], "NothingToClosedPort",
             "ports taken as arrived as their message is emitted, then dropped as it isn't sent: what waited for them goes to a renderer that never had them"),
            ("arrive_before_send", {"Carrier": '"window"'}, ["NothingToClosedPort"], "NothingToClosedPort",
             "a window message's ports taken as arrived, then dropped as it isn't sent"),
            ("arrive_at_gone", {"Carrier": '"window"'}, ["PipesWholeOrClosed"], "PipesWholeOrClosed",
             "a window's message delivered to a renderer seen gone: its ports are left with it, the other end never told"),
            ("drop_untold", {"Carrier": '"port"'}, ["PipesWholeOrClosed"], "PipesWholeOrClosed",
             "a port whose message went nowhere forgotten, its other end not told"),
            ("close_unretired", {"Carrier": '"port"'}, ["NoFalseBadMessage"], "NoFalseBadMessage",
             "an end told closed unretired: what its renderer sent through it before it heard is taken for its fault"),
            ("returned_last", {"MaxPosts": "2", "Carrier": '"port"'}, ["InOrderOnce"], "InOrderOnce",
             "what reached a renderer for an end it gives back put after what came for the end meanwhile: it arrives out of order (two through an end, to be out of order)"),
            ("returned_dropped", {"Carrier": '"port"'}, ["InOrderOnce"], "InOrderOnce",
             "what reached a renderer for an end it gives back dropped: the pipe stays whole, and it never arrives"),
            ("close_keeps", {"Carrier": '"port"'}, ["NothingHeldWhenQuiescent"], "NothingHeldWhenQuiescent",
             "what waited for an end that closed dropped with its contents kept: the router holds them for good"),
            ("unsent_kept", {"Carrier": '"port"'}, ["NothingHeldWhenQuiescent"], "NothingHeldWhenQuiescent",
             "a message not sent dropped with its contents kept"),
            ("flush_kept", {"Carrier": '"port"'}, ["ContentsLeaveOnce"], "ContentsLeaveOnce",
             "what waited for an end sent as it arrives and left waiting too: its contents are let go of twice"),
        ],
    },
    "Fanout": {
        "sizes": [{"Budget": "3", "PerPair": "2"}],
        "checks": [
            ("none", {"StuckR2": "FALSE"}, FANOUT, None,
             "contents pulled after their messages, every receiver running, the sender ending"),
            ("none", {"StuckR2": "TRUE"}, FANOUT, None,
             "one receiver stuck with its pulls"),
            ("no_pair_limit", {"StuckR2": "TRUE"}, ["DeliveredWhenSettled"], "DeliveredWhenSettled",
             "no limit for a pair: a stuck receiver holds every pull the sender has room for, and the others wait"),
            ("release_at_start", {"StuckR2": "FALSE"}, ["ReleasedOnceAfterPull"], "ReleasedOnceAfterPull",
             "a getter let go of as its pipe is sent, not once it is read"),
            ("release_at_start", {"StuckR2": "FALSE"}, ["ErrOnlyIfForced"], "ErrOnlyIfForced",
             "a getter let go of as its pipe is sent: the sender, done waiting, goes before it wrote it, and it comes short"),
            ("exit_at_once", {"StuckR2": "FALSE"}, ["ErrOnlyIfForced"], "ErrOnlyIfForced",
             "a sender that ends without waiting for its getters: what it posted last never comes"),
            ("no_fail_on_gone", {"StuckR2": "FALSE"}, ["DeliveredWhenSettled"], "DeliveredWhenSettled",
             "what was queued of a sender that went kept: it can't be pulled, and its message waits"),
            ("no_answer_on_fail", {"StuckR2": "FALSE"}, ["DeliveredWhenSettled"], "DeliveredWhenSettled",
             "a content that won't come let go of unsaid: its message waits at the receiver"),
            ("out_of_order", {"StuckR2": "FALSE"}, ["InOrder"], "InOrder",
             "a message handed on as its content came, not after those before it"),
            ("post_waits", {"StuckR2": "TRUE"}, ["PostNeverWaits"], "PostNeverWaits",
             "a post that waits for room to pull in: a stuck receiver holds its sender up"),
        ],
    },
}


def tlc_jar() -> Path:
    jar = OUT / f"tla2tools-{TLC_VERSION}.jar"
    if not jar.exists() or hashlib.sha256(jar.read_bytes()).hexdigest() != TLC_SHA256:
        OUT.mkdir(parents=True, exist_ok=True)
        print(f"downloading TLC {TLC_VERSION}", file=sys.stderr)
        with urllib.request.urlopen(TLC_URL) as response:
            data = response.read()
        digest = hashlib.sha256(data).hexdigest()
        if digest != TLC_SHA256:
            raise SystemExit(f"{TLC_URL}: SHA-256 {digest}, expected {TLC_SHA256}")
        jar.write_bytes(data)
    return jar


def java_binary(given: str | None) -> str:
    java_exe = "java.exe" if os.name == "nt" else "java"
    java_home = os.environ.get("JAVA_HOME")
    candidates = [given] if given else [
        shutil.which("java"),
        os.path.join(java_home, "bin", java_exe) if java_home else None,
        os.path.join(java_home, "bin", "java") if java_home else None,
        os.path.expanduser(r"~\scoop\apps\temurin21-jdk\current\bin\java.exe") if os.name == "nt" else None,
        "/opt/homebrew/opt/openjdk/bin/java",
        "/usr/local/opt/openjdk/bin/java",
    ]
    for java in filter(None, candidates):
        # macOS has a /usr/bin/java that only says there is no Java.
        if os.path.exists(java) and subprocess.run([java, "-version"], capture_output=True).returncode == 0:
            return java
    raise SystemExit("no Java: install a JDK (for example `brew install openjdk`) or pass --java")


def model_values(constants: dict[str, str]) -> list[str]:
    """The names in a constant's set that aren't numbers: model values, each
    declared as itself."""
    names = []
    for value in constants.values():
        if value.startswith("{"):
            names += [name for name in re.findall(r"[A-Za-z_]\w*", value)]
    return names


def config(constants: dict[str, str], mutation: str, invariants: list[str]) -> str:
    return "\n".join([
        "SPECIFICATION Spec",
        "CONSTANTS",
        *[f"    {name} = {value}" for name, value in constants.items()],
        *[f"    {name} = {name}" for name in model_values(constants)],
        f'    Mutation = "{mutation}"',
        *[f"INVARIANT {name}" for name in invariants],
        "",
    ])


def run(java: str, jar: Path, model: str, constants: dict[str, str], mutation: str,
        invariants: list[str]) -> dict:
    size = "x".join(re.sub(r"\W+", "", value) for value in constants.values())
    name = f"{model}-{size}-{mutation}-{'-'.join(invariants)}"[:200]
    cfg = OUT / f"{name}.cfg"
    OUT.mkdir(parents=True, exist_ok=True)
    with open(cfg, "w", newline="\n") as f:
        f.write(config(constants, mutation, invariants))
    # TLC looks for the config next to the spec, so both go in OUT.
    shutil.copyfile(HERE / f"{model}.tla", OUT / f"{model}.tla")
    start = time.monotonic()
    done = subprocess.run(
        [java, "-XX:+UseParallelGC", "-cp", str(jar), "tlc2.TLC",
         "-workers", "auto", "-deadlock", "-cleanup",
         "-metadir", str(OUT / "states" / name),
         "-config", cfg.name, f"{model}.tla"],
        cwd=OUT, capture_output=True, text=True)
    seconds = time.monotonic() - start
    with open(OUT / f"{name}.out", "w", newline="\n") as f:
        f.write(done.stdout + done.stderr)
    violated = re.search(r"Invariant (\w+) is violated", done.stdout)
    # The last count is the total; the progress lines before it aren't.
    states = re.findall(r"([\d,]+) distinct states found", done.stdout)
    # TLC exits 0 when every invariant holds and 12 on a safety violation;
    # anything else is a broken model or setup.
    if done.returncode not in (0, 12) or (done.returncode == 12) != bool(violated):
        raise SystemExit(f"TLC failed on {name} (exit {done.returncode}): see {OUT / (name + '.out')}")
    return {
        "violated": violated.group(1) if violated else None,
        "states": states[-1] if states else "?",
        "seconds": seconds,
        "output": OUT / f"{name}.out",
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--java", help="the java binary to run TLC with")
    parser.add_argument("--model", choices=sorted(MODELS), help="only this model")
    parser.add_argument("--mutation", help="only this mutation's checks")
    args = parser.parse_args()

    java = java_binary(args.java)
    jar = tlc_jar()
    failed = []
    print("| Model | Size | Mutation | Checked | Expected | TLC | Distinct states | s |")
    print("| --- | --- | --- | --- | --- | --- | --- | --- |", flush=True)
    for model, spec in MODELS.items():
        if args.model and model != args.model:
            continue
        for mutation, extra, invariants, expected, why in spec["checks"]:
            if args.mutation and mutation != args.mutation:
                continue
            ran = []
            for size in spec["sizes"]:
                constants = {**size, **extra}
                if constants in ran:
                    continue
                ran.append(constants)
                label = ", ".join(f"{name} {value}" for name, value in constants.items())
                result = run(java, jar, model, constants, mutation, invariants)
                ok = result["violated"] == expected
                print(f"| {model} | {label} | {mutation} | {', '.join(invariants)} "
                      f"| {expected or 'holds'} | {result['violated'] or 'holds'}{'' if ok else ' (WRONG)'} "
                      f"| {result['states']} | {result['seconds']:.1f} |", flush=True)
                if not ok:
                    failed.append(f"{model} ({label}) {mutation}: expected {expected or 'holds'} ({why}), "
                                  f"TLC: {result['violated'] or 'holds'}; see {result['output']}")
    if failed:
        raise SystemExit("\n".join(failed))


if __name__ == "__main__":
    main()
