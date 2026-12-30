use crate::host::{FIRST_RETRY, LAST_RETRY};
use crate::{Answer, Approval, Error, Harness, Lease, Me, embeds, media, push_lines};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::errors::LbErrKind;
use lb_rs::model::thread::{Body, Buffer, Control, Item, Line, Model};
use std::collections::HashSet;
use std::time::Duration;
use tokio::time::{sleep, timeout};
use uuid::Uuid;

pub(crate) const PATIENCE: Duration = Duration::from_secs(10);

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

pub fn models(buffer: &Buffer) -> Option<&Vec<Model>> {
    buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Control { action: Control::Models { models } } => Some(models),
            _ => None,
        })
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
        Control::Models { .. } if !local(&lb.config.writeable_path, thread, &buffer) => {
            return Err(Error::Thread("Only the host can list its models.".into()));
        }
        Control::Approvals { .. } | Control::Replacing { .. } => {
            return Err(Error::Thread("Only the host can write this event.".into()));
        }
        _ => {}
    }
    let line = me.line(Body::Control { action });
    lb.append_to_thread(thread, std::slice::from_ref(&line), Some(line.id))
        .await?;
    Ok(line)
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
            _ => push_lines(lb, thread).await,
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
