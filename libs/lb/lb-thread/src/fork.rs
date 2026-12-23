//! Forking: how someone who isn't a thread's host continues it. The harness's session can't be
//! moved, so a fork is a new thread, and its agent starts from the old one's record put into
//! words: its [`seed`].

use crate::{Error, Me, sync};
use lb_rs::Lb;
use lb_rs::io::docs::LocalDocuments;
use lb_rs::io::server::Server;
use lb_rs::model::file_metadata::FileType;
use lb_rs::model::thread::{Body, Buffer, Detail, Item, Outcome};
use std::collections::HashMap;
use uuid::Uuid;

/// The most a seed runs to, in characters: room for the turns that matter without crowding
/// the session it begins.
const SEED_MAX: usize = 40_000;
const TURN_MAX: usize = 12_000;
const OUTPUT_MAX: usize = 600;

/// Begins a thread from `thread`'s record, beside it, and returns the new thread. Its first
/// message starts a session on whichever device sends it.
pub async fn fork<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, device: &str,
) -> Result<Uuid, Error> {
    fork_through(lb, thread, device, None).await
}

/// Like [`fork`], with an optional last message line to include in the context.
pub async fn fork_through<S: Server, D: LocalDocuments>(
    lb: &Lb<S, D>, thread: Uuid, device: &str, through: Option<Uuid>,
) -> Result<Uuid, Error> {
    let _ = sync(lb).await;
    let buffer = crate::read(lb, thread).await?;
    let buffer = if let Some(through) = through {
        let mut prefix = Buffer::default();
        for line in buffer.lines() {
            prefix.push(line.clone());
            if line.id == through {
                break;
            }
        }
        if prefix.lines().last().map(|line| line.id) != Some(through) {
            return Err(Error::Thread("This message is no longer available to fork.".into()));
        }
        prefix
    } else {
        buffer
    };
    let me = Me { by: lb.get_account()?.username.clone(), device: device.to_string() };
    let line = me.line(Body::Fork {
        thread,
        through: buffer.lines().last().map(|line| line.id),
        seed: seed(&buffer),
    });
    let mut forked = Buffer::default();
    forked.push(line);

    let from = lb.get_file_by_id(thread).await?;
    let stem = from.name.strip_suffix(".thread").unwrap_or(&from.name);
    let root = lb.root().await?.id;
    let mut created = None;
    // beside the thread where this account may write there, otherwise in its own files
    for parent in [from.parent, root] {
        let taken: Vec<String> = lb
            .get_children(&parent)
            .await?
            .into_iter()
            .map(|file| file.name)
            .collect();
        let name = (1..)
            .map(|n| match n {
                1 => format!("{stem} fork.thread"),
                n => format!("{stem} fork {n}.thread"),
            })
            .find(|name| !taken.contains(name))
            .expect("a free name among endlessly many");
        match lb.create_file(&name, &parent, FileType::Document).await {
            Ok(file) => {
                created = Some(file);
                break;
            }
            Err(err) if parent == root => return Err(err.into()),
            Err(_) => {}
        }
    }
    let file = created.expect("created, or returned why not");
    lb.write_document(file.id, &forked.serialize()).await?;
    let _ = sync(lb).await;
    Ok(file.id)
}

/// A thread's record as a new agent is told it: what was asked and answered, what was run and
/// what was changed. Thinking and what was only read are left out. A long thread keeps its
/// first turn and its latest.
pub fn seed(buffer: &Buffer) -> String {
    let turns = buffer.turns();
    let mut blocks: Vec<String> = Vec::new();
    for turn in &turns {
        let mut block = match turn.from {
            None => format!("## {} asked\n\n{}\n", turn.start.by, turn.prompt),
            Some(_) => format!("## The agent went on by itself\n\n({})\n", turn.prompt),
        };
        if let Some(c) = turn.checkout {
            let dirty = if c.dirty { ", with uncommitted changes" } else { "" };
            block.push_str(&format!("\n(The code was at {} on {}{dirty}.)\n", c.commit, c.branch));
        }
        let mut subagents: HashMap<&str, &str> = HashMap::new();
        for line in buffer.lines() {
            let Body::Item { turn: of, agent: None, item } = &line.body else { continue };
            if *of != turn.id {
                continue;
            }
            match item {
                Item::Said { text, .. } => block.push_str(&format!("\n{text}\n")),
                Item::Subagent { agent, title, .. } => {
                    subagents.insert(agent, title);
                }
                Item::Result { call, ok, detail } => match detail {
                    Detail::Command { command, output, .. } => {
                        let failed = if *ok { "" } else { " (it failed)" };
                        let (output, _) = crate::claude::tail(output, OUTPUT_MAX);
                        block.push_str(&format!("\nRan `{command}`{failed}:\n{output}\n"));
                    }
                    Detail::Diff { path, added, removed, .. } => {
                        block.push_str(&format!("\nChanged {path} (+{added} −{removed})\n"));
                    }
                    Detail::Text { text, .. } => {
                        if let Some(title) = subagents.get(call.as_str()) {
                            block.push_str(&format!("\nA subagent ({title}) reported:\n{text}\n"));
                        }
                    }
                    Detail::None | Detail::Unknown => {}
                },
                Item::Compacted { .. }
                | Item::Thought { .. }
                | Item::Call { .. }
                | Item::Picture { .. }
                | Item::Unknown => {}
            }
        }
        match turn.end {
            Some((_, Outcome::Done | Outcome::Steered)) => {}
            Some((_, Outcome::Stopped)) => block.push_str("\n(This turn was stopped.)\n"),
            Some((_, Outcome::Failed)) => block.push_str("\n(This turn failed.)\n"),
            Some((_, Outcome::Lost | Outcome::Unknown)) | None => {
                block.push_str("\n(This turn never finished.)\n")
            }
        }
        if block.chars().count() > TURN_MAX {
            block = block.chars().take(TURN_MAX).collect();
            block.push_str("\n[the rest of this turn is left out]\n");
        }
        blocks.push(block);
    }

    // the first turn says what the thread is for; after it, the latest that fit
    let size = |block: &String| block.chars().count();
    let mut room = SEED_MAX.saturating_sub(blocks.first().map_or(0, size));
    let mut from = blocks.len();
    while from > 1 && size(&blocks[from - 1]) <= room {
        room -= size(&blocks[from - 1]);
        from -= 1;
    }
    let left_out = from.saturating_sub(1);

    let mut seed = String::from("<thread-history>\n");
    let prev_session = buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Session { harness, native, cwd } if !native.is_empty() => {
                Some(lb_rs::model::thread::Session {
                    by: &line.by,
                    device: &line.device,
                    harness,
                    native,
                    cwd,
                })
            }
            _ => None,
        })
        .last()
        .or_else(|| crate::handoff::latest_session(buffer));
    match prev_session {
        Some(s) => seed.push_str(&format!(
            "This conversation continues a thread that ran as a session on {}'s device {}, in \
             {}. That session isn't available here, so this is its record",
            s.by, s.device, s.cwd
        )),
        None => seed.push_str("This conversation continues an earlier thread. This is its record"),
    }
    seed.push_str(
        ": what was asked, what was run and changed, and what was answered. The files here may \
         not be the ones it worked on. Check before relying on what it says about them.\n",
    );
    if let Some(fork) = buffer.fork() {
        seed.push_str("\nThat thread itself continued an earlier one, with this to go on:\n\n");
        let inherited: String = fork.seed.chars().take(TURN_MAX).collect();
        seed.push_str(&inherited);
        seed.push('\n');
    }
    for (at, block) in blocks.iter().enumerate() {
        if at == 1 && left_out > 0 {
            seed.push_str(&format!("\n[{left_out} turns between are left out]\n"));
        }
        if at == 0 || at >= from {
            seed.push('\n');
            seed.push_str(block);
        }
    }
    seed.push_str("</thread-history>");
    seed
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_rs::model::thread::Line;

    fn line(body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 0, by: "parth".into(), device: "parth-mac".into(), body }
    }

    fn turn(buffer: &mut Buffer, prompt: &str, items: Vec<Item>, outcome: Option<Outcome>) {
        let turn = Uuid::new_v4();
        let start = Body::Start {
            turn,
            prompt: prompt.into(),
            checkout: None,
            model: None,
            effort: None,
            permission: None,
            from: None,
        };
        buffer.push(line(start));
        for item in items {
            buffer.push(line(Body::Item { turn, agent: None, item }));
        }
        if let Some(outcome) = outcome {
            buffer.push(line(Body::End { turn, outcome, detail: None }));
        }
    }

    fn said(text: &str) -> Item {
        Item::Said { text: text.into(), model: "m".into() }
    }

    #[test]
    fn a_seed_tells_what_was_asked_done_and_answered() {
        let mut buffer = Buffer::default();
        buffer.push(line(Body::Session {
            harness: "claude_code".into(),
            native: "n".into(),
            cwd: "/work/repo".into(),
        }));
        let result = |call: &str, ok, detail| Item::Result { call: call.into(), ok, detail };
        let items = vec![
            Item::Thought { text: "private musing".into() },
            Item::call("1", "Read", "src/lib.rs"),
            result("1", true, Detail::None),
            result(
                "2",
                false,
                Detail::Command {
                    command: "cargo test".into(),
                    output: "1 failed".into(),
                    clipped: false,
                },
            ),
            result(
                "3",
                true,
                Detail::Diff {
                    path: "src/lib.rs".into(),
                    added: 4,
                    removed: 1,
                    patch: "+secret".into(),
                    clipped: false,
                },
            ),
            Item::Subagent { agent: "4".into(), title: "Check Android".into(), prompt: "p".into() },
            result("4", true, Detail::Text { text: "Android is fine.".into(), clipped: false }),
            said("Fixed the race."),
        ];
        turn(&mut buffer, "Fix the race.", items, Some(Outcome::Done));
        turn(&mut buffer, "And the test?", vec![said("Writing it")], None);

        let seed = seed(&buffer);
        assert!(seed.starts_with("<thread-history>\n") && seed.ends_with("</thread-history>"));
        assert!(seed.contains("parth's device parth-mac, in /work/repo"));
        assert!(seed.contains("## parth asked\n\nFix the race.\n"));
        assert!(seed.contains("Ran `cargo test` (it failed):\n1 failed\n"));
        assert!(seed.contains("Changed src/lib.rs (+4 −1)"));
        assert!(seed.contains("A subagent (Check Android) reported:\nAndroid is fine."));
        assert!(seed.contains("\nFixed the race.\n"));
        assert!(seed.contains("And the test?\n\nWriting it\n\n(This turn never finished.)"));
        // what it thought, what it only read, and the patch itself stay behind
        assert!(!seed.contains("private musing") && !seed.contains("Read"));
        assert!(!seed.contains("+secret"));
    }

    #[test]
    fn a_long_thread_keeps_its_first_turn_and_its_latest() {
        let mut buffer = Buffer::default();
        let long = "x".repeat(TURN_MAX - 200);
        for n in 0..6 {
            turn(&mut buffer, &format!("turn {n}"), vec![said(&long)], Some(Outcome::Done));
        }
        let seed = seed(&buffer);
        assert!(seed.chars().count() < SEED_MAX + 1_000);
        assert!(seed.contains("turn 0") && seed.contains("turn 5") && seed.contains("turn 4"));
        assert!(!seed.contains("turn 1\n"));
        assert!(seed.contains("turns between are left out]"));
    }

    #[test]
    fn a_fork_of_a_fork_carries_what_the_first_was_told() {
        let mut buffer = Buffer::default();
        buffer.push(line(Body::Fork {
            thread: Uuid::new_v4(),
            through: None,
            seed: "the first thread's record".into(),
        }));
        turn(&mut buffer, "next step please", vec![said("ok")], Some(Outcome::Done));
        let seed = seed(&buffer);
        assert!(seed.contains("the first thread's record"));
        assert!(seed.find("the first thread's record") < seed.find("next step please"));
    }

    #[test]
    fn seed_prefers_last_active_native_session_over_empty_handoff_marker() {
        let mut buffer = Buffer::default();
        buffer.push(Line {
            id: Uuid::new_v4(),
            ts: 0,
            by: "alice".into(),
            device: "alice-mac".into(),
            body: Body::Session {
                harness: "claude_code".into(),
                native: "sess-123".into(),
                cwd: "/work/repo".into(),
            },
        });
        turn(&mut buffer, "do work", vec![said("done")], Some(Outcome::Done));
        buffer.push(Line {
            id: Uuid::new_v4(),
            ts: 1,
            by: "bob".into(),
            device: "bob-linux".into(),
            body: Body::Session {
                harness: "codex".into(),
                native: String::new(),
                cwd: "/work/empty-handoff".into(),
            },
        });

        let generated = seed(&buffer);
        assert!(generated.contains("alice's device alice-mac, in /work/repo"));
        assert!(!generated.contains("/work/empty-handoff"));
    }
}
