use crate::{Answer, Error, Me, append, push, read};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::thread::{Body, Buffer, Line, Outcome, TaskStatus};
use std::fs::{File, OpenOptions, TryLockError};
use std::path::Path;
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
    /// Interrupt the active turn and deliver queued messages immediately.
    /// `Some(turn)` delivers all queued messages up through `turn`; `None` delivers all queued.
    SendNow(Option<Uuid>),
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
    let lines = lost(&read(lb, thread).await?, &me);
    for line in &lines {
        append(lb, thread, line).await?;
    }
    drop(lease);
    if !lines.is_empty() {
        let _ = push(lb, thread).await;
    }
    Ok(lines)
}

pub fn active_turn(buffer: &Buffer) -> Option<(Uuid, String, String)> {
    buffer
        .turns()
        .into_iter()
        .find(|turn| turn.is_open())
        .map(|turn| (turn.id, turn.start.by.clone(), turn.start.device.clone()))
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
    pub async fn take<S: Server, D: LocalDocuments>(
        lb: &Lb<S, D>, thread: Uuid,
    ) -> Result<Self, Error> {
        let dir = match lb.config.writeable_path.as_str() {
            "" => std::env::temp_dir().join("lockbook-threads"),
            path => Path::new(path).join("threads"),
        };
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
