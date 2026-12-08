//! Progress is observable on a real proof, not invented by a CLI timer or mixed into JSON.
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const SPEC: &str = r#"
struct State { n: Int }
impl State {
    action init() -> State { State { n: 0 } }
    action next(self) -> State { Self { n: self.n + 1 } }
    fn safe(self) -> Bool { self.n >= 0 }
}
model counter {
    init = State::init;
    next = State::next;
    invariants = [State::safe];
    deadlock = false;
}
"#;

fn prove(root: &Path, extra: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spock"))
        .current_dir(root)
        .env("SPOCK_WORKERS", "1")
        .env("NO_COLOR", "1")
        .args([
            "prove",
            "counter.spock",
            "--no-cache",
            "--workers",
            "1",
            "--timeout",
            "2",
            "--triage-depth",
            "0",
        ])
        .args(extra)
        .output()
        .unwrap()
}

#[test]
fn redirected_progress_is_plain_and_quiet_and_json_modes_are_silent() {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("counter.spock"), SPEC).unwrap();
    let full = prove(directory.path(), &[]);
    assert!(full.status.success(), "{full:?}");
    let stderr = String::from_utf8_lossy(&full.stderr);
    assert!(stderr.contains("proving counter.spock counter: preparing"), "{stderr}");
    assert!(!stderr.contains('\u{1b}'), "{stderr}");
    assert!(String::from_utf8_lossy(&full.stdout).contains("proved"));

    let quiet = prove(directory.path(), &["--quiet"]);
    assert!(quiet.status.success(), "{quiet:?}");
    assert!(quiet.stderr.is_empty(), "{quiet:?}");
    assert!(quiet.stdout.starts_with(b"."), "{quiet:?}");
    let json = prove(directory.path(), &["--json"]);
    assert!(json.status.success(), "{json:?}");
    assert!(json.stderr.is_empty(), "{json:?}");
    let report: serde_json::Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(report["outcome"]["kind"], "proved");
    assert_eq!(report["passed"], true);
    assert_eq!(report["unchecked"], serde_json::json!([]));
}

#[cfg(unix)]
#[test]
fn an_actual_terminal_draws_progress_and_clears_it_before_the_final_report() {
    let directory = tempfile::tempdir().unwrap();
    fs::write(directory.path().join("counter.spock"), SPEC).unwrap();
    // A pseudo-terminal tests is_terminal and the actual drawing backend. No fake solver,
    // progress events, terminal flags or model answers are injected.
    let script = r#"
import errno, fcntl, os, pty, select, struct, subprocess, sys, termios, time
master, slave = pty.openpty()
fcntl.ioctl(slave, termios.TIOCSWINSZ, struct.pack('HHHH', 24, 160, 0, 0))
env = dict(os.environ, TERM='xterm-256color', SPOCK_WORKERS='1', NO_COLOR='1')
command = [sys.argv[1], 'prove', 'counter.spock', '--no-cache', '--workers', '1', '--timeout', '2', '--triage-depth', '0']
p = subprocess.Popen(command, stdin=slave, stdout=slave, stderr=slave, cwd=sys.argv[2], env=env)
os.close(slave)
chunks = []
deadline = time.monotonic() + 20
try:
    while True:
        if time.monotonic() >= deadline:
            raise TimeoutError('proof terminal did not finish in 20 seconds')
        if not select.select([master], [], [], 0.1)[0]:
            if p.poll() is not None:
                break
            continue
        try:
            chunk = os.read(master, 65536)
        except OSError as error:
            if error.errno == errno.EIO:
                break
            raise
        if not chunk:
            break
        chunks.append(chunk)
    code = p.wait(timeout=5)
    sys.stdout.buffer.write(b''.join(chunks))
    sys.exit(code)
finally:
    os.close(master)
    if p.poll() is None:
        p.kill()
        p.wait()
"#;
    let output = Command::new("python3")
        .args(["-c", script, env!("CARGO_BIN_EXE_spock")])
        .arg(directory.path())
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let transcript = String::from_utf8_lossy(&output.stdout);
    assert!(transcript.contains("counter.spock counter"), "{transcript}");
    assert!(transcript.contains('\u{1b}'), "no terminal drawing: {transcript}");
    let report = transcript.rfind("counter: proved").unwrap_or_else(|| panic!("{transcript}"));
    assert!(
        !transcript[report..].contains('\u{1b}'),
        "progress drew over the final report: {transcript}"
    );
}
