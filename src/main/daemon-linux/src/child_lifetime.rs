use std::io;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command};
use std::sync::OnceLock;
use std::sync::mpsc::{Sender, SyncSender, channel, sync_channel};

type SpawnRequest = (Command, SyncSender<io::Result<Child>>);

static SPAWNER: OnceLock<Sender<SpawnRequest>> = OnceLock::new();

pub(crate) fn spawn_with_daemon_lifetime(mut command: Command) -> io::Result<Child> {
    let daemon = unsafe { libc::getpid() };
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM as libc::c_ulong) != 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() != daemon {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
    let (reply, spawned) = sync_channel(1);
    SPAWNER
        .get_or_init(start_spawner)
        .send((command, reply))
        .map_err(io::Error::other)?;
    spawned.recv().map_err(io::Error::other)?
}

fn start_spawner() -> Sender<SpawnRequest> {
    let (requests, incoming) = channel::<SpawnRequest>();
    std::thread::spawn(move || {
        for (mut command, reply) in incoming {
            let _ = reply.send(command.spawn());
        }
    });
    requests
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    const CRASHING_DAEMON: &str = "TEST_CRASHING_DAEMON";

    #[test]
    fn a_child_outlives_the_thread_that_requested_it() {
        let mut child = std::thread::spawn(|| {
            let mut command = Command::new("cat");
            command.stdin(Stdio::piped()).stdout(Stdio::piped());
            spawn_with_daemon_lifetime(command).expect("spawn")
        })
        .join()
        .expect("requesting thread");

        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(b"alive")
            .expect("write to a living child");
        let mut echoed = String::new();
        child
            .stdout
            .take()
            .expect("stdout")
            .read_to_string(&mut echoed)
            .expect("read");
        assert_eq!(echoed, "alive");
        assert!(child.wait().expect("wait").success());
    }

    #[test]
    fn a_child_ends_when_the_daemon_dies() {
        if std::env::var_os(CRASHING_DAEMON).is_some() {
            let mut command = Command::new("sleep");
            command.arg("60").stdin(Stdio::null());
            std::mem::forget(spawn_with_daemon_lifetime(command).expect("spawn"));
            unsafe { libc::_exit(0) };
        }
        let started = Instant::now();
        let mut daemon = Command::new(std::env::current_exe().expect("test binary"))
            .args([
                "--exact",
                "child_lifetime::tests::a_child_ends_when_the_daemon_dies",
                "--nocapture",
            ])
            .env(CRASHING_DAEMON, "1")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()
            .expect("daemon stand-in");
        let mut output = Vec::new();
        daemon
            .stdout
            .take()
            .expect("stdout")
            .read_to_end(&mut output)
            .expect("every holder of the pipe exits");
        assert!(daemon.wait().expect("wait").success());
        assert!(started.elapsed() < Duration::from_secs(30));
    }

    #[test]
    fn a_missing_program_reports_the_spawn_error() {
        let error = spawn_with_daemon_lifetime(Command::new("poratake-no-such-program"))
            .expect_err("missing program");
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }
}
