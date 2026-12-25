use crate::{Answer, Approval, Error, Harness, Lease, Me, append_lines, embeds, media};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::errors::LbErrKind;
use lb_rs::model::thread::{Body, Buffer, Control, Item, Line};
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

pub(crate) const FIRST_RETRY: Duration = Duration::from_secs(1);
pub(crate) const LAST_RETRY: Duration = Duration::from_secs(10);
pub(crate) const PATIENCE: Duration = Duration::from_secs(10);

#[derive(Clone)]
pub struct Permissions(Arc<dyn Fn() -> Option<String> + Send + Sync>);

impl Permissions {
    pub fn new(current: impl Fn() -> Option<String> + Send + Sync + 'static) -> Self {
        Self(Arc::new(current))
    }

    pub(crate) fn current(&self) -> Option<String> {
        (self.0)()
    }
}

impl std::fmt::Debug for Permissions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Permissions")
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Asking {
    pub path: String,
    pub reason: String,
    pub write: bool,
}

impl Asking {
    pub fn asks(&self) -> String {
        let how = if self.write { "read and write in" } else { "read" };
        format!("{how} {}", self.path)
    }
}

pub fn requested(buffer: &Buffer, me: &str) -> Option<(Uuid, Asking)> {
    let turns = buffer.turns();
    let last = turns.last().filter(|turn| turn.start.by == me)?;
    let mut asked = None;
    for line in buffer.lines() {
        match &line.body {
            Body::Item { turn, agent: None, item } if *turn == last.id => match item {
                Item::Call { call, name, args, .. } if name.ends_with("request_access") => {
                    asked = Some((line.id, call, args));
                }
                Item::Result { call, ok: false, .. } => {
                    asked = asked.filter(|(_, asked, _)| *asked != call);
                }
                _ => {}
            },
            Body::Grant { .. } => asked = None,
            _ => {}
        }
    }
    let (id, _, args) = asked?;
    let text = |key: &str| args.get(key)?.as_str().map(str::to_string);
    let write = args.get("write").and_then(|write| write.as_bool());
    Some((
        id,
        Asking { path: text("path")?, reason: text("reason")?, write: write.unwrap_or(false) },
    ))
}

pub fn local(path: &str, thread: Uuid, buffer: &Buffer) -> bool {
    let Some(id) = Lease::session(path, thread) else { return false };
    let first = buffer
        .lines()
        .find(|line| matches!(line.body, Body::Session { .. }));
    first.is_some_and(|line| line.id == id)
}

pub fn queued(buffer: &Buffer) -> Vec<&Line> {
    let mut taken: HashSet<Uuid> = buffer
        .lines()
        .filter_map(|line| match line.body {
            Body::Start { turn, .. }
            | Body::End { turn, .. }
            | Body::Control { action: Control::Stop { turn } } => Some(turn),
            _ => None,
        })
        .collect();
    buffer
        .lines()
        .filter(|line| {
            matches!(line.body, Body::Control { action: Control::Send { .. } })
                && taken.insert(line.id)
        })
        .collect()
}

pub fn settings(buffer: &Buffer) -> Option<&Line> {
    buffer
        .lines()
        .filter(|l| matches!(l.body, Body::Control { action: Control::Settings { .. } }))
        .last()
}

pub fn approvals(buffer: &Buffer) -> Vec<Approval> {
    let mut approvals = Vec::new();
    let mut active = None;
    for line in buffer.lines() {
        match &line.body {
            Body::Control { action: Control::Approvals { turn, pending } } => {
                active = *turn;
                approvals.clone_from(pending);
            }
            Body::Control { action: Control::Answer { approval, .. } } => {
                approvals.retain(|a| a.id != *approval);
            }
            Body::End { turn, .. } if active == Some(*turn) => approvals.clear(),
            _ => {}
        }
    }
    approvals
}

pub fn task_start(buffer: &Buffer, id: &str) -> Option<Uuid> {
    buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Task { task, .. } if task == id => Some(line.id),
            _ => None,
        })
        .last()
}

pub async fn submit<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, device: &str, action: Control,
) -> Result<Line, Error> {
    let buffer = lb.verified_thread(thread).await?;
    let me = Me { by: lb.get_account()?.username.clone(), device: device.into() };
    let session = buffer
        .session()
        .filter(|s| s.by == me.by && Harness::named(s.harness).is_some());
    let Some(session) = session else {
        return Err(Error::Thread("This thread has no session on your account.".into()));
    };
    match &action {
        Control::Send { session: asked, .. } if session.id != *asked => {
            return Err(Error::Thread(
                "The session changed. Review the thread and try again.".into(),
            ));
        }
        Control::Send { grant: Some(id), .. }
            if !requested(&buffer, &me.by).is_some_and(|(call, _)| call == *id) =>
        {
            return Err(Error::Thread("This access request is no longer pending.".into()));
        }
        Control::Answer { approval, answer } => {
            let pending = approvals(&buffer);
            if !pending
                .iter()
                .any(|a| a.id == *approval && (*answer != Answer::AllowWider || a.wider.is_some()))
            {
                return Err(Error::Thread(
                    "This request is no longer waiting for an answer.".into(),
                ));
            }
        }
        Control::Settings { .. } if !local(&lb.config.writeable_path, thread, &buffer) => {
            return Err(Error::Thread("Only the host can publish settings.".into()));
        }
        Control::Approvals { .. } | Control::Replacing { .. } => {
            return Err(Error::Thread("Only the host can write this event.".into()));
        }
        _ => {}
    }
    let line = me.line(Body::Control { action });
    append_lines(lb, thread, std::slice::from_ref(&line), Some(line.id)).await?;
    Ok(line)
}

pub async fn push<S: Server, D: LocalDocuments>(lb: &Lb<S, D>, thread: Uuid) -> Result<(), Error> {
    match lb.push_doc_v3(thread).await {
        Err(err) if err.kind == LbErrKind::ReReadRequired => Ok(lb.sync_doc_v3(thread).await?),
        pushed => Ok(pushed?),
    }
}

pub async fn deliver<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, line: &Line,
) -> Result<(), Error> {
    let patience = match &line.body {
        Body::Control { action: Control::Send { prompt, .. } } => {
            let pictured = embeds(prompt).into_iter().any(|link| media(link).is_some());
            Some(if pictured { Duration::MAX } else { PATIENCE })
        }
        _ => None,
    };
    let mut wait = FIRST_RETRY;
    loop {
        let synced = match patience {
            Some(patience)
                if !lb.local_changes().await.is_empty()
                    && timeout(patience, lb.syncer.lock()).await.is_ok() =>
            {
                lb.sync().await.map_err(Error::from)
            }
            _ => Ok(()),
        };
        let sent = match synced {
            Err(err) if unreachable(&err) => Err(err),
            _ => push(lb, thread).await,
        };
        match sent {
            Err(err) if unreachable(&err) => sleep(wait).await,
            sent => return sent,
        }
        wait = (wait * 2).min(LAST_RETRY);
    }
}

fn unreachable(err: &Error) -> bool {
    let Error::Lb(err) = err else { return false };
    matches!(err.kind, LbErrKind::ServerUnreachable | LbErrKind::AlreadySyncing)
}

#[derive(Default)]
pub(crate) struct Published {
    sent: Vec<(Approval, String)>,
    changed: bool,
}

impl Published {
    pub fn resolved(&mut self, id: &str) {
        let n = self.sent.len();
        self.sent.retain(|(a, _)| a.id != id);
        self.changed |= self.sent.len() != n;
    }

    pub fn update(&mut self, approvals: &[Approval], turn: Option<Uuid>) -> Option<Body> {
        if !std::mem::take(&mut self.changed) && self.sent.iter().map(|(a, _)| a).eq(approvals) {
            return None;
        }
        self.sent = approvals
            .iter()
            .map(|a| {
                let id = self
                    .sent
                    .iter()
                    .find(|(old, _)| old == a)
                    .map(|(_, id)| id.clone());
                (a.clone(), id.unwrap_or_else(|| Uuid::new_v4().to_string()))
            })
            .collect();
        let pending = self
            .sent
            .iter()
            .map(|(a, id)| Approval { id: id.clone(), ..a.clone() })
            .collect();
        Some(Body::Control { action: Control::Approvals { turn, pending } })
    }

    pub fn answer(&self, id: &str, answer: Answer) -> Option<String> {
        let (asked, _) = self.sent.iter().find(|(_, token)| token == id)?;
        (answer != Answer::AllowWider || asked.wider.is_some()).then(|| asked.id.clone())
    }
}
