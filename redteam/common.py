"""Shared helpers for the red-team tools: find the spock binary, isolate the cache, run
spock with a timeout and parse its JSON, and pick an output directory.

Every tool takes --spock BIN (default: $SPOCK, else <repo>/target/release/spock) and
--out DIR (default: <repo>/target/redteam/<tool>). Each run gets its own SPOCK_CACHE_DIR
unless you set one, so fuzzing never reads or fills your cache."""
import argparse, json, os, shutil, signal, subprocess, tempfile, time

HERE = os.path.dirname(os.path.abspath(__file__))

def repo_root():
    d = HERE
    while d != os.path.dirname(d):
        if os.path.isdir(os.path.join(d, "crates")) and os.path.exists(os.path.join(d, "Cargo.toml")):
            return d
        d = os.path.dirname(d)
    return None

def default_spock():
    if os.environ.get("SPOCK"):
        return os.environ["SPOCK"]
    root = repo_root()
    return os.path.join(root, "target", "release", "spock") if root else "spock"

def out_dir(tool, given=None):
    root = repo_root() or tempfile.gettempdir()
    d = given or os.path.join(root, "target", "redteam", tool)
    os.makedirs(d, exist_ok=True)
    return d

def isolate_cache():
    if "SPOCK_CACHE_DIR" not in os.environ:
        os.environ["SPOCK_CACHE_DIR"] = tempfile.mkdtemp(prefix="spock-redteam-cache-")

def existing_binary(path):
    found = path if os.path.sep in path else shutil.which(path)
    if not found or not os.access(found, os.X_OK):
        raise argparse.ArgumentTypeError(
            f"no spock binary at {path}: build one with `cargo gc build --release -p spock-cli`, "
            "or pass --spock / set $SPOCK")
    return os.path.abspath(found)

def add_common_args(ap, tool):
    ap.add_argument("--spock", default=default_spock(), type=existing_binary,
                    help="spock binary (default: $SPOCK or target/release/spock)")
    ap.add_argument("--out", default=None, help=f"output directory (default: target/redteam/{tool})")

_RAW = {}

def raw_command(cmd):
    """Ask check/prove for actual exits; older baseline binaries already return them.

    Probe once per executable, so differential runs can compare pre-RFD0021 baselines
    without sending them an unsupported flag. Never change trace grading; a run that wants
    the suite's `expect` grading passes `raw=False` to `run`.
    """
    if len(cmd) < 2 or cmd[1] not in ("check", "prove") or "--ignore-expect" in cmd or "--help" in cmd:
        return cmd
    binary = cmd[0]
    if binary not in _RAW:
        try:
            # `--ignore-expect` is hidden from `--help` text, so pass it with `--help`:
            # clap accepts known hidden flags before printing help (rc 0) and rejects
            # unknown flags on older pre-RFD0021 binaries (rc 2).
            probe = subprocess.run([binary, "check", "--ignore-expect", "--help"],
                                   capture_output=True, text=True, timeout=30)
            _RAW[binary] = probe.returncode == 0
        except (OSError, subprocess.TimeoutExpired):
            _RAW[binary] = False
    return [*cmd, "--ignore-expect"] if _RAW[binary] else cmd

def run(cmd, timeout, env=None, max_rss_mb=None, raw=True):
    """Runs cmd in a process group of its own; returns (exit code or 'timeout', stdout, stderr).

    On a timeout the whole group is killed, so the z3 processes spock started die with it: z3
    can run past its own :timeout, and killing spock alone leaves it spinning at full CPU.
    With max_rss_mb, the command is also killed once its resident memory passes that many MiB
    (polled every 0.1 s; macOS doesn't enforce `ulimit -v`), and the code is 'rss': a lowering
    that materializes 2^31 elements reaches 3 GB in 0.2 s (P1-S). With raw=False, check and
    prove keep grading `expect` instead of getting --ignore-expect."""
    p = subprocess.Popen(raw_command(cmd) if raw else cmd, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, env=env,
                         start_new_session=True)
    if max_rss_mb is None:
        try:
            out, err = p.communicate(timeout=timeout)
            return p.returncode, out, err
        except subprocess.TimeoutExpired:
            _kill_group(p)
            p.communicate()
            return "timeout", "", ""
    # Read the pipes on threads, so a chatty child can't block on a full pipe while we poll.
    import threading
    bufs = {"out": [], "err": []}
    readers = [threading.Thread(target=lambda f, k: bufs[k].append(f.read()), args=(p.stdout, "out"), daemon=True),
               threading.Thread(target=lambda f, k: bufs[k].append(f.read()), args=(p.stderr, "err"), daemon=True)]
    for t in readers:
        t.start()
    deadline, code = time.time() + timeout, None
    while p.poll() is None:
        if time.time() > deadline:
            code = "timeout"
        elif rss_mb(p.pid) > max_rss_mb:
            code = "rss"
        if code:
            _kill_group(p)
            break
        time.sleep(0.1)
    p.wait()
    for t in readers:
        t.join(5)
    out, err = "".join(bufs["out"]), "".join(bufs["err"])
    if code == "rss":
        err += f"\nredteam: killed after passing {max_rss_mb} MiB resident\n"
    return (code or p.returncode), out, err

def rss_mb(pid):
    """Resident memory of pid in MiB (0 once it has exited)."""
    out = subprocess.run(["ps", "-o", "rss=", "-p", str(pid)], capture_output=True, text=True).stdout.strip()
    return int(out) // 1024 if out.isdigit() else 0

def _kill_group(p):
    try:
        os.killpg(p.pid, signal.SIGKILL)
    except ProcessLookupError:
        pass

def without_assessment(report):
    """An actual check/prove JSON report, without only the CLI suite-grading fields."""
    return {key: value for key, value in report.items()
            if key not in ("expected", "expectation_matched", "passed")}

def run_json(cmd, timeout, env=None):
    """Runs a spock command with --json; returns (parsed dict or None, exit code, stderr)."""
    code, out, err = run(cmd, timeout, env)
    try:
        report = json.loads(out)
        if len(cmd) > 1 and cmd[1] in ("check", "prove") and isinstance(report, dict):
            # Compare actual reports, including against binaries predating suite grading.
            report = without_assessment(report)
        return report, code, err
    except ValueError:
        return None, code, err

def run_graded_rows(cmd, timeout):
    """Runs a suite command (`spock check .. --json`) graded by each model's `expect`; returns
    (its JSON lines as dicts, exit code, stderr). Rows keep `expected` and `passed`."""
    code, out, err = run(cmd, timeout, raw=False)
    rows = []
    for line in out.splitlines():
        try:
            rows.append(json.loads(line))
        except ValueError:
            pass
    return rows, code, err

def check_only_error(message):
    """An evaluation error that only spock check reports, by design: RFD0009 ("Integer
    semantics") makes prove and --symbolic use unbounded Int, so integer overflow outside a
    constant's definition is documented, not a finding."""
    return "integer overflow" in message and "evaluating the constant" not in message

def panicked(stderr):
    return "panicked" in stderr or "RUST_BACKTRACE" in stderr

_TRIAGE = {}

def no_triage(spock):
    """`--triage-depth 0` when this spock's prove triages CTIs (since 04741d3), else nothing.
    The triage searches for each failure's pre-state from init, which can take seconds per
    failure; only differential.py, which judges it, keeps it on."""
    if spock not in _TRIAGE:
        _, out, _ = run([spock, "prove", "--help"], 30)
        _TRIAGE[spock] = ["--triage-depth", "0"] if "--triage-depth" in out else []
    return _TRIAGE[spock]
