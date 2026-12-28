use std::process::Command;

fn spock() -> Command {
    Command::new(env!("CARGO_BIN_EXE_spock"))
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir =
        std::env::temp_dir().join(format!("spock_cli_generics_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("mkdir");
    dir
}

#[test]
fn cli_checks_cross_module_generic_trait_symbolic_and_fmt() {
    let dir = temp_dir("cross_mod");
    let net_path = dir.join("net.spock");
    let app_path = dir.join("app.spock");

    let net_src = r#"
trait Net<N, M> {
    action init() -> Self;
    action send(self, to: N, m: M) -> Self;
    spec fn count(&self) -> Int;
}

struct Good<N, M> {
    msgs: Set<(N, M)>,
}

impl<N, M> Net<N, M> for Good<N, M> {
    action init() -> Self { Good { msgs: {} } }
    action send(self, to: N, m: M) -> Self { Good { msgs: self.msgs | {(to, m)} } }
    spec fn count(&self) -> Int { self.msgs.len() }
}

struct Drop<N, M> {
    msgs: Set<(N, M)>,
}

impl<N, M> Net<N, M> for Drop<N, M> {
    action init() -> Self { Drop { msgs: {} } }
    action send(self, to: N, m: M) -> Self {
        any { Drop { msgs: self.msgs | {(to, m)} }, self }
    }
    spec fn count(&self) -> Int { self.msgs.len() }
}
"#;
    let app_src = r#"
use net;

type Node;
type Msg = | Ping

struct App {
    net: any net::Net<Node, Msg>,
}

impl App {
    action init() -> App {
        let net = net::Net::<Node, Msg>::init();
        App { net }
    }

    action next(self) -> App {
        any n: Node {
            let net = self.net.send(n, Ping);
            App { net }
        }
    }

    fn inv(self) -> Bool {
        self.net.count() >= 0
    }
}

model both {
    type Node = {a, b};
    init = App::init;
    next = App::next;
    invariants = App::inv;
    deadlock = false;
}
"#;
    std::fs::write(&net_path, net_src).expect("write net");
    std::fs::write(&app_path, app_src).expect("write app");

    // 1. `spock check` checks both generic trait impls automatically.
    let out = spock().arg("check").arg(&app_path).output().expect("run check");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert!(stdout.contains("both[net::Net<Node, Msg>=net::Good]"), "{stdout}");
    assert!(stdout.contains("both[net::Net<Node, Msg>=net::Drop]"), "{stdout}");

    // 2. `spock check --model both` selects both expanded models.
    let out = spock()
        .args(["check", "--model", "both"])
        .arg(&app_path)
        .output()
        .expect("run --model both");
    assert!(out.status.success(), "stderr: {}", String::from_utf8_lossy(&out.stderr));

    // 3. `spock check --symbolic` works with Z3 on generic traits.
    let out = spock()
        .args(["check", "--symbolic", "--depth", "3"])
        .arg(&app_path)
        .output()
        .expect("run --symbolic");
    let sym_out = String::from_utf8_lossy(&out.stdout);
    let sym_err = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout:\n{sym_out}\nstderr:\n{sym_err}");

    // 4. `spock fmt` formats both files cleanly and idempotently.
    for path in [&net_path, &app_path] {
        let out = spock().arg("fmt").arg(path).output().expect("run fmt");
        assert!(out.status.success(), "fmt stderr: {}", String::from_utf8_lossy(&out.stderr));
        let check = spock().args(["fmt", "--check"]).arg(path).output().expect("run fmt --check");
        assert!(
            check.status.success(),
            "fmt --check stderr: {}",
            String::from_utf8_lossy(&check.stderr)
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_checks_selective_imports_and_diamond_trait_impls() {
    let dir = temp_dir("selective_diamond");
    std::fs::create_dir_all(dir.join("base/net")).expect("mkdir");
    let net_path = dir.join("base/net.spock");
    let flaky_path = dir.join("base/net/flaky.spock");
    let app_path = dir.join("app.spock");

    std::fs::write(
        &net_path,
        r#"
trait Rpc<N, M> {
    action init() -> Self;
    action send(self, to: N, m: M) -> Self;
    spec fn count(&self) -> Int;
}

struct GoodRpc<N, M> { msgs: Set<(N, M)> }

impl<N, M> Rpc<N, M> for GoodRpc<N, M> {
    action init() -> Self { GoodRpc { msgs: {} } }
    action send(self, to: N, m: M) -> Self { GoodRpc { msgs: self.msgs | {(to, m)} } }
    spec fn count(&self) -> Int { self.msgs.len() }
}

struct BadRpc<N, M> { msgs: Set<(N, M)> }

impl<N, M> Rpc<N, M> for BadRpc<N, M> {
    action init() -> Self { BadRpc { msgs: {} } }
    action send(self, to: N, m: M) -> Self { BadRpc { msgs: self.msgs | {(to, m)} } }
    spec fn count(&self) -> Int { 999 }
}
"#,
    )
    .expect("write net");

    std::fs::write(
        &flaky_path,
        r#"
use base::net::Rpc;

struct FlakyRpc<N, M> { msgs: Set<(N, M)> }

impl<N, M> Rpc<N, M> for FlakyRpc<N, M> {
    action init() -> Self { FlakyRpc { msgs: {} } }
    action send(self, to: N, m: M) -> Self {
        any { FlakyRpc { msgs: self.msgs | {(to, m)} }, self }
    }
    spec fn count(&self) -> Int { self.msgs.len() }
}
"#,
    )
    .expect("write flaky");

    // Selectively import `Rpc`, `GoodRpc`, and `FlakyRpc` — deliberately excluding `BadRpc`!
    std::fs::write(
        &app_path,
        r#"
use base::net::{Rpc, GoodRpc};
use base::net::flaky::FlakyRpc;

type Node;
type Msg = | Ping

struct App {
    rpc: any Rpc<Node, Msg>,
}

impl App {
    action init() -> App {
        let rpc = Rpc::<Node, Msg>::init();
        App { rpc }
    }
    action next(self) -> App {
        any n: Node {
            let rpc = self.rpc.send(n, Ping);
            App { rpc }
        }
    }
    fn small(self) -> Bool {
        self.rpc.count() <= 2
    }
}

model m {
    type Node = {a, b};
    init = App::init;
    next = App::next;
    invariants = App::small;
}
"#,
    )
    .expect("write app");

    let out = spock().arg("check").arg(&app_path).output().expect("run check");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stdout:\n{stdout}\nstderr:\n{stderr}");
    assert!(stdout.contains("m[base::net::Rpc<Node, Msg>=base::net::GoodRpc]"), "{stdout}");
    assert!(stdout.contains("m[base::net::Rpc<Node, Msg>=base::net::flaky::FlakyRpc]"), "{stdout}");
    assert!(!stdout.contains("BadRpc"), "BadRpc must not be active:\n{stdout}");

    let _ = std::fs::remove_dir_all(&dir);
}
