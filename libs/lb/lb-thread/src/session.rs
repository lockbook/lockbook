use crate::{Answer, Error, Me, append, push, read};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::thread::{Body, Buffer, Line, Outcome, TaskStatus};
use std::fs::{File, OpenOptions, TryLockError};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;
use uuid::Uuid;

const LEASE_TRIES: usize = 20;
const LEASE_WAIT: Duration = Duration::from_millis(25);

#[derive(Clone, PartialEq, Debug)]
pub enum Command {
    Send {
        prompt: String,
        model: Option<String>,
        effort: Option<String>,
        /// Codex speed for a new turn. Steering leaves the running turn unchanged.
        service_tier: Option<String>,
        permission_mode: Option<String>,
    },
    Stop,
    SendNow,
    Unsend(Uuid),
    Rewind(Uuid),
    Grant {
        path: String,
        write: bool,
    },
    StopTask(String),
    Approve {
        approval: String,
        answer: Answer,
    },
    Settle,
    Close,
}

pub async fn recover<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, device: &str,
) -> Result<Vec<Line>, Error> {
    let me = Me { by: lb.get_account()?.username.clone(), device: device.to_string() };
    let Ok(lease) = Lease::take(lb, thread).await else { return Ok(Vec::new()) };
    let buffer = if lb.is_v3(thread).await? {
        let buffer = lb.verified_thread(thread).await?;
        if !crate::remote::local(&lb.config.writeable_path, thread, &buffer) {
            return Ok(Vec::new());
        }
        buffer
    } else {
        read(lb, thread).await?
    };
    let lines = lost(&buffer, &me);
    for line in &lines {
        append(lb, thread, line).await?;
    }
    drop(lease);
    if !lines.is_empty() {
        let _ = push(lb, thread).await;
    }
    Ok(lines)
}

pub fn lost(buffer: &Buffer, me: &Me) -> Vec<Line> {
    let mine = |by: &str, device: &str| by == me.by && device == me.device;
    let turns = buffer.turns();
    let ends = turns
        .iter()
        .filter(|turn| turn.is_open() && mine(&turn.start.by, &turn.start.device))
        .map(|turn| Body::End { turn: turn.id, outcome: Outcome::Lost, detail: None });
    let tasks = buffer.tasks();
    let tasks = tasks
        .iter()
        .filter(|task| task.status == TaskStatus::Running && mine(task.by, task.device))
        .map(|task| Body::Task {
            task: task.id.to_string(),
            turn: task.turn,
            call: task.call.map(str::to_string),
            runs: task.runs,
            title: task.title.to_string(),
            status: TaskStatus::Lost,
            summary: None,
        });
    ends.chain(tasks).map(|body| me.line(body)).collect()
}

pub struct Lease(#[allow(dead_code)] File);

impl Lease {
    fn dir(path: &str) -> PathBuf {
        match path {
            "" => std::env::temp_dir().join("lockbook-threads"),
            path => Path::new(path).join("threads"),
        }
    }

    fn host(path: &str, thread: Uuid) -> PathBuf {
        Self::dir(path).join(format!("{thread}.host"))
    }

    pub fn hosted(path: &str) -> Vec<Uuid> {
        let Ok(files) = std::fs::read_dir(Self::dir(path)) else { return Vec::new() };
        files
            .flatten()
            .filter_map(|file| {
                let name = file.file_name();
                name.to_str()?.strip_suffix(".host")?.parse().ok()
            })
            .collect()
    }

    pub fn session(path: &str, thread: Uuid) -> Option<Uuid> {
        let bytes = std::fs::read(Self::host(path, thread)).ok()?;
        Uuid::from_slice(&bytes).ok()
    }

    pub(crate) fn register(path: &str, thread: Uuid, session: Uuid) -> Result<(), Error> {
        if Self::session(path, thread).is_none() {
            let mut file = File::create(Self::host(path, thread))?;
            file.write_all(session.as_bytes())?;
            file.sync_data()?;
        }
        Ok(())
    }

    pub async fn take<S: Server, D: LocalDocuments>(
        lb: &Lb<S, D>, thread: Uuid,
    ) -> Result<Self, Error> {
        let dir = Self::dir(&lb.config.writeable_path);
        std::fs::create_dir_all(&dir)?;
        let file = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(dir.join(format!("{thread}.lock")))?;
        for _ in 0..LEASE_TRIES {
            match file.try_lock() {
                Ok(()) => return Ok(Self(file)),
                Err(TryLockError::WouldBlock) => tokio::time::sleep(LEASE_WAIT).await,
                Err(TryLockError::Error(err)) => return Err(err.into()),
            }
        }
        Err(Error::Thread(
            "This thread's session is already running on this device, in another window or a \
             terminal."
                .into(),
        ))
    }
}
