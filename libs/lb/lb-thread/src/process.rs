use std::process::Stdio;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::task::JoinHandle;

const TERM_GRACE: Duration = Duration::from_secs(2);

pub(crate) struct Process {
    child: Child,
    stderr: JoinHandle<String>,
    #[cfg(unix)]
    watchdog: Option<Child>,
    #[cfg(windows)]
    job: Option<crate::job::Job>,
}

#[cfg(unix)]
const WATCHDOG: &str = "trap '' INT TERM HUP; read -r _; kill -TERM -\"$0\" 2>/dev/null; \
                        sleep 5; kill -KILL -\"$0\" 2>/dev/null";

pub(crate) fn hidden(command: &mut std::process::Command) -> &mut std::process::Command {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

impl Process {
    pub(crate) fn spawn(
        mut command: Command,
    ) -> std::io::Result<(Process, ChildStdin, ChildStdout)> {
        #[cfg(unix)]
        command.process_group(0);
        hidden(command.as_std_mut());
        let mut child = command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()?;
        let stdin = child.stdin.take().expect("stdin is piped");
        let stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let stderr = tokio::spawn(async move {
            let mut text = String::new();
            let _ = stderr.read_to_string(&mut text).await;
            text
        });
        let process = Process {
            #[cfg(unix)]
            watchdog: watch(&child),
            #[cfg(windows)]
            job: child.raw_handle().and_then(crate::job::Job::holding),
            child,
            stderr,
        };
        Ok((process, stdin, stdout))
    }

    pub(crate) fn pid(&self) -> Option<u32> {
        self.child.id()
    }

    pub(crate) async fn finish(mut self, grace: Duration) -> String {
        let mut status = match tokio::time::timeout(grace, self.child.wait()).await {
            Ok(status) => status.ok(),
            Err(_) => None,
        };
        if status.is_none() && !grace.is_zero() {
            self.signal_group(Signal::Terminate);
            status = match tokio::time::timeout(TERM_GRACE, self.child.wait()).await {
                Ok(status) => status.ok(),
                Err(_) => None,
            };
        }
        if status.is_none() {
            self.signal_group(Signal::Kill);
            let _ = self.child.kill().await;
        }
        self.unwatch().await;
        match tokio::time::timeout(Duration::from_secs(1), &mut self.stderr).await {
            Ok(text) => text.unwrap_or_default(),
            Err(_) => {
                self.stderr.abort();
                String::new()
            }
        }
    }

    fn signal_group(&self, signal: Signal) {
        #[cfg(unix)]
        if let Some(pid) = self.child.id() {
            let signal = match signal {
                Signal::Terminate => libc::SIGTERM,
                Signal::Kill => libc::SIGKILL,
            };
            // SAFETY: signals the group of a child this process started and hasn't waited for,
            // so the id is still that child's
            unsafe { libc::kill(-(pid as libc::pid_t), signal) };
        }
        #[cfg(windows)]
        if let (Signal::Kill, Some(job)) = (signal, &self.job) {
            job.end();
        }
    }

    async fn unwatch(&mut self) {
        #[cfg(unix)]
        if let Some(mut watchdog) = self.watchdog.take() {
            let _ = watchdog.kill().await;
        }
        #[cfg(windows)]
        if let Some(job) = self.job.take() {
            job.release();
        }
    }
}

#[cfg(unix)]
fn watch(child: &Child) -> Option<Child> {
    let pid = child.id()?;
    Command::new("/bin/sh")
        .args(["-c", WATCHDOG, &pid.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .process_group(0)
        .kill_on_drop(true)
        .spawn()
        .ok()
}

enum Signal {
    Terminate,
    Kill,
}
