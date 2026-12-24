"""guard.py <clip.mp4> [<timeout in s> <program> [arguments...]]: runs one thing that uses the GPU's video decoder, alone. Afterwards
it reads the system's log and has the stock ffmpeg decode five pictures of the clip, whose bytes have to be the CPU's. Once something
was wrong it runs nothing more. With no program it only checks. Its files go where it is run, which should be outside the repo."""
import datetime, json, os, shutil, subprocess, sys, time
from pathlib import Path
HERE = Path.cwd()
BROKEN, LOCK, LOG = HERE / "BROKEN.txt", HERE / "guard.lock", HERE / "guard.log"
CLIP, RUN = sys.argv[1], sys.argv[2:]
FFMPEG = shutil.which("ffmpeg")
def say(text):
    print(text, flush=True)
    with open(LOG, "a", encoding="utf-8", newline="\n") as f: f.write(text + "\n")
def broken(why):
    BROKEN.write_text(f"{datetime.datetime.now():%H:%M:%S} {why}\n", encoding="utf-8", newline="\n")
    say(f"!!! {why}: nothing more is run"); sys.exit(9)
def events(since):
    script = f"""$s=[datetime]'{since:%Y-%m-%dT%H:%M:%S}'
foreach ($f in @(@{{LogName='Application'; ProviderName='Windows Error Reporting'; StartTime=$s}}, @{{LogName='System'; Level=1,2,3; StartTime=$s}})) {{
  try {{ Get-WinEvent -FilterHashtable $f -ErrorAction Stop | Where-Object {{ $_.ProviderName -ne 'Windows Error Reporting' -and $_.ProviderName -match 'Display|amd|dxg|WHEA' -or $_.Message -match 'LiveKernelEvent' }} | ForEach-Object {{ '{{0:HH:mm:ss}} {{1}} {{2}}' -f $_.TimeCreated, $_.ProviderName, $_.Id }} }}
  catch {{ if ($_.FullyQualifiedErrorId -notmatch 'NoMatchingEventsFound') {{ 'CANNOT READ THE LOG: ' + $_.FullyQualifiedErrorId }} }}
}}"""
    ps = os.path.join(os.environ["SystemRoot"], "System32", "WindowsPowerShell", "v1.0", "powershell.exe")
    r = subprocess.run([ps, "-NoProfile", "-NonInteractive", "-Command", script], capture_output=True, text=True, encoding="utf-8", errors="replace")
    return [l for l in (r.stdout + r.stderr).splitlines() if l.strip()]
def md5(*hw, after="format=yuv420p"):
    r = subprocess.run([FFMPEG, "-v", "error", *hw, "-i", CLIP, "-frames:v", "5", "-an", "-vf", after, "-f", "md5", "-"], capture_output=True, text=True, timeout=30)
    return r.stdout.strip() + (" " + r.stderr.strip()[:200] if r.stderr.strip() else "")
if BROKEN.exists(): print("refused, something was wrong before:", BROKEN.read_text(encoding="utf-8")); sys.exit(9)
try: os.close(os.open(LOCK, os.O_CREAT | os.O_EXCL))
except FileExistsError: print("refused: another one is running"); sys.exit(8)
try:
    since, code = datetime.datetime.now() - datetime.timedelta(seconds=1), 0
    if RUN:
        say(f"--- {datetime.datetime.now():%H:%M:%S} " + " ".join(os.path.basename(a) for a in RUN[1:]))
        child = subprocess.Popen(RUN[1:], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, encoding="utf-8", errors="replace")
        try: out = child.communicate(timeout=float(RUN[0]))[0]
        except subprocess.TimeoutExpired: child.kill(); say(child.communicate()[0]); broken("it never ended")
        say(out.rstrip()); code = child.returncode
        if code: say(f"  exit code {code:#x}")
        time.sleep(1.5)
    try: soft, hard = md5(), md5("-hwaccel", "d3d11va", "-hwaccel_output_format", "d3d11", after="hwdownload,format=nv12,format=yuv420p")
    except subprocess.TimeoutExpired: broken("the stock ffmpeg never ended")
    seen = events(since)
    if seen: broken(f"the system's log: {seen}")
    if soft != hard: broken(f"the stock ffmpeg: the CPU's {soft}, the GPU's {hard}")
    say(f"  the engine is well ({soft})")
    sys.exit(1 if code else 0)
finally: LOCK.unlink()
