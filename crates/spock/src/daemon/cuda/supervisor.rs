//! Serializes CUDA requests independently of the daemon's CPU engine. Only
//! this thread owns the child and its pipes. A quiet daemon releases the GPU.

use std::{
    io::{self, BufRead as _, BufReader, Read as _, Write as _},
    process::{Child, Command, Stdio},
    sync::{Mutex, mpsc},
    thread,
    time::Duration,
};

use super::MAX_FRAME;

const IDLE: Duration = Duration::from_secs(300);

#[derive(Default)]
pub(super) struct Supervisor(Mutex<Option<Actor>>);

struct Actor {
    tx: mpsc::SyncSender<Job>,
    handle: thread::JoinHandle<()>,
}

struct Job {
    request: String,
    reply: mpsc::Sender<io::Result<String>>,
}

impl Supervisor {
    pub(super) fn exchange(&self, request: String) -> Result<String, String> {
        if request.len() >= MAX_FRAME || request.is_empty() || request.contains(['\r', '\n']) {
            return Err("invalid CUDA request frame".into());
        }
        let (reply, rx) = mpsc::channel();
        let mut slot = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_none() {
            let mut cmd = Command::new("/proc/self/exe");
            cmd.args(["daemon", "cuda-worker"]);
            *slot =
                Some(Actor::start(cmd, IDLE).map_err(|e| format!("start CUDA supervisor: {e}"))?);
        }
        let actor = slot.as_ref().expect("started");
        if actor.tx.send(Job { request, reply }).is_err() {
            *slot = None;
            return Err("CUDA supervisor stopped".into());
        }
        drop(slot);
        rx.recv()
            .map_err(|_| "CUDA supervisor dropped reply".to_owned())?
            .map_err(|e| format!("CUDA worker: {e}"))
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        if let Some(Actor { tx, handle }) =
            self.0.get_mut().unwrap_or_else(|e| e.into_inner()).take()
        {
            drop(tx);
            let _ = handle.join();
        }
    }
}

impl Actor {
    fn start(mut cmd: Command, idle: Duration) -> io::Result<Self> {
        cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
        let (tx, rx) = mpsc::sync_channel::<Job>(0);
        let handle = thread::Builder::new().name("spockd-cuda".into()).spawn(move || {
            while let Ok(mut job) = rx.recv() {
                let mut worker = None;
                loop {
                    let result = exchange(&mut cmd, &mut worker, &job.request);
                    let failed = result.is_err();
                    let _ = job.reply.send(result);
                    // Do not retain the last program throughout the idle timeout.
                    drop(job);
                    // Never resubmit a request that might have reached the device.
                    if failed {
                        break;
                    }
                    let Ok(next) = rx.recv_timeout(idle) else { break };
                    job = next;
                }
            }
        })?;
        Ok(Self { tx, handle })
    }
}

struct Worker(Child);

impl Worker {
    // The CUDA thread group can still be tearing down after its leader
    // becomes a zombie. Probe the pipe before submitting a real request so
    // we can safely replace a dying worker without repeating any GPU work.
    fn ready(&mut self) -> io::Result<bool> {
        let child = &mut self.0;
        if child.try_wait()?.is_some() {
            return Ok(false);
        }
        child.stdin.as_mut().expect("piped stdin").write_all(b"\n")?;
        let mut pong = [0];
        child.stdout.as_mut().expect("piped stdout").read_exact(&mut pong)?;
        Ok(pong == *b"\n")
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn exchange(cmd: &mut Command, worker: &mut Option<Worker>, request: &str) -> io::Result<String> {
    if let Some(existing) = worker
        && !existing.ready().unwrap_or(false)
    {
        *worker = None;
    }
    if worker.is_none() {
        *worker = Some(Worker(cmd.spawn()?));
    }
    let Worker(child) = worker.as_mut().expect("spawned");
    let stdin = child.stdin.as_mut().expect("piped stdin");
    stdin.write_all(request.as_bytes())?;
    stdin.write_all(b"\n")?;
    let stdout = child.stdout.as_mut().expect("piped stdout");
    let mut reply = String::new();
    BufReader::new(stdout.take(MAX_FRAME as u64)).read_line(&mut reply)?;
    if reply.pop() != Some('\n') || reply.is_empty() {
        return Err(io::Error::other("missing, truncated or oversized CUDA reply"));
    }
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reuse_a_worker_and_replace_it_after_a_partial_reply() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args([
            "-c",
            r#"while read -r line; do
            if [ -z "$line" ]; then echo; continue; fi
            if [ "$line" = partial ]; then printf x; exit; fi
            echo "$$"
        done"#,
        ]);
        let supervisor = Supervisor(Mutex::new(Some(Actor::start(cmd, IDLE).unwrap())));
        let first = supervisor.exchange("one".into()).unwrap();
        assert_eq!(first, supervisor.exchange("two".into()).unwrap());
        assert!(supervisor.exchange("two\nthree".into()).is_err());
        assert!(supervisor.exchange("partial".into()).is_err());
        assert_ne!(first, supervisor.exchange("three".into()).unwrap());
    }

    #[test]
    fn replace_a_worker_that_exits_during_the_probe() {
        let mut cmd = Command::new("/bin/sh");
        cmd.args(["-c", r#"read -r first && echo "$$" && read -r second && exit 1"#]);
        let supervisor = Supervisor(Mutex::new(Some(Actor::start(cmd, IDLE).unwrap())));
        let first = supervisor.exchange("one".into()).unwrap();
        assert_ne!(first, supervisor.exchange("two".into()).unwrap());
    }
}
