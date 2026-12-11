//! Lockbook's own agent, as a thread's harness: a model of the sender's choosing, run in the app
//! by [`lb_chat`]'s driver, working on the notes around the thread with the vault's own tools.
//!
//! It keeps no session of its own. Each turn reads the thread as it stands, and goes on from
//! that: what was asked and answered, and what its own calls returned, each as the line that
//! recorded it. So the thread has no host. Whoever it's shared with sends from whichever device
//! they're at, a phone as well as any, and two can have turns running at once; each one's model
//! is told what the others and their agents said, by name, and keeps its own calls to itself.
//!
//! The driver knows nothing of threads. [`Lines`] is the thread as the driver's store: read, it
//! is the thread put as a chat ([`chat`]); appended to, each of the driver's entries becomes the
//! thread's lines for it.

use crate::harness::{PATCH_MAX, TEXT_MAX, head, one_line};
use crate::{Error, Event, Harness, Me, Options, Writing, read, sync};
use lb_chat::driver::Config;
use lb_chat::{Cmd, Driver, Provider, Store, VaultTools};
use lb_rs::blocking::Lb;
use lb_rs::model::chat::{self, Chat, Entry, Settings};
use lb_rs::model::file_metadata::DocumentHmac;
use lb_rs::model::thread::{Body, Buffer, Detail, Item, Line, Outcome};
use serde_json::{Map, Value, json};
use std::collections::HashMap;
use std::future::Future;
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::Notify;
use uuid::Uuid;

/// Sends `prompt` to a thread whose session is Lockbook's own, or that has none yet, and runs
/// the turn here, returning how it ended. `stop` resolving ends it early. `opts` gives the
/// device's name and the model and effort asked for; a model is `provider/model` as the vault's
/// `/.agent` names them, and the vault's default where none is asked for.
///
/// Anyone who can write to the thread may send. A thread whose session is another harness's
/// gets [`Error::Thread`].
pub async fn send(
    lb: &Lb, thread: Uuid, prompt: &str, opts: &Options, mut on_event: impl FnMut(Event),
    stop: impl Future<Output = ()>,
) -> Result<Outcome, Error> {
    let core = lb.async_lb();
    let me = Me { by: core.get_account()?.username.clone(), device: opts.device.clone() };
    let mut stop = pin!(stop);

    let _ = sync(core).await;
    let buffer = read(core, thread).await?;
    let session = buffer.session();
    if let Some(s) = &session
        && s.harness != Harness::Lockbook.name()
    {
        let theirs = Harness::named(s.harness).map_or(s.harness, |known| known.label());
        return Err(Error::Thread(format!(
            "This thread's session is run by {theirs}, on the device that began it. Fork it to \
             continue here."
        )));
    }
    let path = core.get_path_by_id(thread).await?;
    let working_dir = path[..path.rfind('/').map_or(0, |at| at + 1)].to_string();

    let turn = Uuid::new_v4();
    let written = Written::default();
    let lines = Lines {
        lb: lb.clone(),
        thread,
        turn: Turn {
            id: turn,
            me: Me { by: me.by.clone(), device: me.device.clone() },
            model: opts.model.clone(),
            effort: opts.effort.clone(),
            // the first to send says whose the session is, which is what keeps another
            // harness's turns out of it
            begins: session.is_none().then(|| working_dir.clone()),
            written: written.clone(),
        },
    };
    let settings =
        Settings { model: opts.model.clone(), effort: opts.effort.clone(), ..Default::default() };
    let resolver = lb.clone();
    let config = Config {
        user: me.by.clone(),
        working_dir,
        provider: Box::new(move || Provider::resolve(&resolver, &settings)),
        window: |provider| Some(lb_chat::window(provider)),
    };
    let woken = Arc::new(Notify::new());
    let wake = Arc::clone(&woken);
    let driver = Driver::spawn(lines, VaultTools::new(lb.clone(), thread), config, move || {
        wake.notify_one()
    });
    driver.send(Cmd::Say { text: prompt.to_string(), mentions: Vec::new() });

    // lines are saved as the driver settles them; pushing them happens alongside, so a slow
    // network holds up neither the turn nor the save
    let (dirty, finished) = (Notify::new(), AtomicBool::new(false));
    let pushing = async {
        loop {
            // a failed push is retried by the next one, and by the last one below
            let _ = core.sync().await;
            dirty.notified().await;
            if finished.load(Ordering::SeqCst) {
                break;
            }
        }
    };
    let turning = async {
        let mut writing: Option<Writing> = None;
        let mut stopped = false;
        'turn: loop {
            tokio::select! {
                _ = &mut stop, if !stopped => {
                    stopped = true;
                    driver.send(Cmd::Stop);
                    continue;
                }
                _ = woken.notified() => {}
            }
            for event in driver.poll() {
                match event {
                    lb_chat::Event::Delta(more) => {
                        on_event(Event::Writing(write(&mut writing, turn, false, &more)));
                    }
                    lb_chat::Event::Thinking(more) => {
                        on_event(Event::Writing(write(&mut writing, turn, true, &more)));
                    }
                    lb_chat::Event::Written(entry) => {
                        // the lines that hold what was being written end the writing of it
                        if let Some(whole) = writing.take() {
                            on_event(Event::Writing(Writing { done: true, ..whole }));
                        }
                        for line in written.take(entry.id) {
                            on_event(Event::Line(line));
                        }
                        dirty.notify_one();
                    }
                    lb_chat::Event::Lost { error, .. } => written.fail(error),
                    lb_chat::Event::RunEnded => break 'turn,
                    lb_chat::Event::RunStarted | lb_chat::Event::ToolStarted(_) => {}
                }
            }
        }
        finished.store(true, Ordering::SeqCst);
        dirty.notify_one();
        stopped
    };
    let (stopped, ()) = tokio::join!(turning, pushing);
    drop(driver);

    let (outcome, detail) = match written.failed() {
        Some(why) => (Outcome::Failed, Some(why)),
        None if stopped => (Outcome::Stopped, None),
        None => (Outcome::Done, None),
    };
    // a message that never made it into the thread began no turn there to end
    if !written.began() {
        return Err(Error::Thread(detail.unwrap_or_else(|| "the message wasn't sent".into())));
    }
    let line = me.line(Body::End { turn, outcome, detail, reason: None });
    crate::append(core, thread, &line).await?;
    on_event(Event::Line(line));
    // the ending is saved; it reaches the others with the next sync if this one can't
    let _ = crate::push(core, thread).await;
    Ok(outcome)
}

/// Adds `more` to what's being written, beginning anew where the kind of it changes.
fn write(writing: &mut Option<Writing>, turn: Uuid, thinking: bool, more: &str) -> Writing {
    let same = writing.as_ref().is_some_and(|w| w.thinking == thinking);
    if !same {
        *writing = Some(Writing { turn, thinking, text: String::new(), done: false });
    }
    let writing = writing.as_mut().expect("begun above");
    writing.text.push_str(more);
    writing.clone()
}

/// What the store wrote for the driver's entries, for the turn's runner to pick up in the
/// order the driver reports them; and why the turn failed, where it did.
#[derive(Clone, Default)]
struct Written(Arc<Mutex<Wrote>>);

#[derive(Default)]
struct Wrote {
    lines: HashMap<Uuid, Vec<Line>>,
    began: bool,
    failed: Option<String>,
}

impl Written {
    fn put(&self, entry: Uuid, lines: Vec<Line>) {
        let mut wrote = self.0.lock().unwrap();
        wrote.began |= lines
            .iter()
            .any(|line| matches!(line.body, Body::Start { .. }));
        wrote.lines.insert(entry, lines);
    }

    fn take(&self, entry: Uuid) -> Vec<Line> {
        self.0
            .lock()
            .unwrap()
            .lines
            .remove(&entry)
            .unwrap_or_default()
    }

    /// The first reason stands.
    fn fail(&self, why: String) {
        self.0.lock().unwrap().failed.get_or_insert(why);
    }

    fn failed(&self) -> Option<String> {
        self.0.lock().unwrap().failed.clone()
    }

    fn began(&self) -> bool {
        self.0.lock().unwrap().began
    }
}

/// A thread as the driver's store, for one turn.
struct Lines {
    lb: Lb,
    thread: Uuid,
    turn: Turn,
}

/// The turn a store writes the lines of.
struct Turn {
    id: Uuid,
    me: Me,
    model: Option<String>,
    effort: Option<String>,
    /// The folder the session works in, where this turn is the one to begin it.
    begins: Option<String>,
    written: Written,
}

impl Turn {
    /// The thread's lines for an entry of the driver's.
    fn lines(&self, entry: &Entry) -> Vec<Line> {
        let turn = self.id;
        let item = |item, whole: Map<String, Value>| Body::Item {
            turn,
            agent: None,
            item,
            whole: (!whole.is_empty()).then(|| Box::new(Value::Object(whole))),
        };
        let bodies = match &entry.body {
            chat::Body::User { text, .. } => {
                let session = self.begins.as_ref().map(|cwd| Body::Session {
                    harness: Harness::Lockbook.name().into(),
                    native: String::new(),
                    cwd: cwd.clone(),
                });
                let start = Body::Start {
                    turn,
                    prompt: text.clone(),
                    checkout: None,
                    model: self.model.clone(),
                    effort: self.effort.clone(),
                    permission: None,
                    from: None,
                };
                session.into_iter().chain([start]).collect()
            }
            chat::Body::Assistant { text, thinking, model, usage, .. } => {
                let thought = (!thinking.is_empty())
                    .then(|| item(Item::Thought { text: thinking.clone() }, Map::new()));
                let said = (!text.is_empty()).then(|| {
                    let mut whole = Map::new();
                    whole.insert("usage".into(), json!(usage));
                    item(Item::Said { text: text.clone(), model: model.clone() }, whole)
                });
                thought.into_iter().chain(said).collect()
            }
            chat::Body::Tool { name, args, result, ok, server } => {
                let call = entry.id.to_string();
                let mut asked = Map::new();
                asked.insert("args".into(), args.clone());
                if *server {
                    asked.insert("server".into(), json!(true));
                }
                if let Some(echo) = entry.extra.get("echo") {
                    asked.insert("echo".into(), echo.clone());
                }
                let detail = detail(name, args, result, *ok);
                let mut answered = Map::new();
                // what the detail leaves out, the model still goes on from
                if !matches!(&detail, Detail::Text { text, clipped: false } if text == result) {
                    answered.insert("text".into(), json!(result));
                }
                if let Some(file) = entry.extra.get("file") {
                    answered.insert("file".into(), file.clone());
                }
                vec![
                    item(
                        Item::Call { call: call.clone(), name: name.clone(), title: title(args) },
                        asked,
                    ),
                    item(Item::Result { call, ok: *ok, detail }, answered),
                ]
            }
            // why the turn failed is its ending's to say
            chat::Body::Error { text } => {
                self.written.fail(text.clone());
                vec![]
            }
            chat::Body::Other(_) => vec![],
        };
        bodies.into_iter().map(|body| self.me.line(body)).collect()
    }
}

impl Store for Lines {
    fn load(&self) -> Result<(Option<DocumentHmac>, Vec<u8>), String> {
        let bytes = self
            .lb
            .read_document(self.thread)
            .map_err(|err| err.to_string())?;
        Ok((None, chat(&Buffer::new(&bytes)).serialize()))
    }

    /// A thread is only ever appended to, a line at a time.
    fn save(
        &self, _hmac: Option<DocumentHmac>, _bytes: Vec<u8>,
    ) -> Result<DocumentHmac, Option<String>> {
        Err(Some("a thread's lines can't be rewritten".into()))
    }

    fn update(&self, _edit: &mut dyn FnMut(&mut Chat)) -> Result<Chat, String> {
        Err("a thread's lines can't be rewritten".into())
    }

    fn append(&self, entry: Entry) -> Result<Entry, String> {
        let lines = self.turn.lines(&entry);
        if !lines.is_empty() {
            // a sync landing between the read and the write is merged with, not overwritten
            let base = self
                .lb
                .read_document(self.thread)
                .map_err(|err| err.to_string())?;
            let mut buffer = Buffer::new(&base);
            for line in &lines {
                buffer.push(line.clone());
            }
            self.lb
                .write_from_base(self.thread, &base, buffer.serialize(), None)
                .map_err(|err| err.to_string())?;
        }
        self.turn.written.put(entry.id, lines);
        Ok(entry)
    }
}

/// A thread run by Lockbook's own agent, as the chat its driver goes on from: who asked what,
/// what each one's agent answered, and the calls it made with what they returned in full.
/// Whatever a fork began from is the first thing said. A call cut short, with no result, is
/// left out, as is what subagents did and what was only thought.
pub fn chat(buffer: &Buffer) -> Chat {
    let mut entries: Vec<Entry> = Vec::new();
    // calls wait here for their results: the line that began each, and what was asked
    let mut calls: HashMap<&str, (&Line, &str, Option<&Value>)> = HashMap::new();
    for line in buffer.lines() {
        let whole = match &line.body {
            Body::Item { whole, .. } => whole.as_deref(),
            _ => None,
        };
        let body = match &line.body {
            Body::Fork { seed, .. } => {
                chat::Body::User { text: seed.clone(), mentions: Vec::new() }
            }
            Body::Start { prompt, .. } => {
                chat::Body::User { text: prompt.clone(), mentions: Vec::new() }
            }
            Body::Item { agent: None, item, .. } => match item {
                Item::Said { text, model } => chat::Body::Assistant {
                    text: text.clone(),
                    thinking: String::new(),
                    model: model.clone(),
                    usage: kept(whole, "usage").unwrap_or_default(),
                    interrupted: false,
                },
                Item::Call { call, name, .. } => {
                    calls.insert(call, (line, name, whole));
                    continue;
                }
                Item::Result { call, ok, detail } => {
                    let Some((asked, name, asking)) = calls.remove(call.as_str()) else {
                        continue;
                    };
                    let result = kept::<String>(whole, "text").unwrap_or_else(|| match detail {
                        Detail::Text { text, .. } => text.clone(),
                        Detail::Command { output, .. } => output.clone(),
                        Detail::Diff { patch, .. } => patch.clone(),
                        Detail::None | Detail::Unknown => String::new(),
                    });
                    let mut extra = Map::new();
                    if let Some(echo) = asking.and_then(|asking| asking.get("echo")) {
                        extra.insert("echo".into(), echo.clone());
                    }
                    if let Some(file) = whole.and_then(|whole| whole.get("file")) {
                        extra.insert("file".into(), file.clone());
                    }
                    // the call's line names the entry, as its id is the call's on the wire
                    entries.push(Entry {
                        id: asked.id,
                        ts: 0,
                        from: asked.by.clone(),
                        body: chat::Body::Tool {
                            name: name.to_string(),
                            args: asking
                                .and_then(|asking| asking.get("args"))
                                .cloned()
                                .unwrap_or_else(|| json!({})),
                            result,
                            ok: *ok,
                            server: kept(asking, "server").unwrap_or(false),
                        },
                        extra,
                    });
                    continue;
                }
                Item::Thought { .. }
                | Item::Subagent { .. }
                | Item::Compacted { .. }
                | Item::Picture { .. }
                | Item::Unknown => continue,
            },
            Body::Item { agent: Some(_), .. }
            | Body::Session { .. }
            | Body::End { .. }
            | Body::Delivered { .. }
            | Body::Rewind { .. }
            | Body::Task { .. }
            | Body::Anchor { .. }
            | Body::Message { .. }
            | Body::Resolved { .. } => continue,
        };
        entries.push(Entry { id: line.id, ts: 0, from: line.by.clone(), body, extra: Map::new() });
    }
    // a chat is read back in the order of its times, and a thread's order is its lines'
    for (at, entry) in entries.iter_mut().enumerate() {
        entry.ts = at as i64 + 1;
    }
    Chat { entries, ..Default::default() }
}

/// Something an item's `whole` kept.
fn kept<T: serde::de::DeserializeOwned>(whole: Option<&Value>, key: &str) -> Option<T> {
    let value = whole?.get(key)?;
    serde_json::from_value(value.clone()).ok()
}

/// What a call was about, on a line: where it looked, or what for.
fn title(args: &Value) -> String {
    let arg = |key: &str| args.get(key).and_then(Value::as_str);
    match (arg("path"), arg("to")) {
        (Some(path), Some(to)) => one_line(&format!("{path} → {to}")),
        _ => {
            let about = ["path", "query", "url", "prompt"].into_iter().find_map(arg);
            one_line(about.unwrap_or_default())
        }
    }
}

/// What's shown of a result: an edit as the lines it changed, and anything else as the start
/// of what it said.
fn detail(name: &str, args: &Value, result: &str, ok: bool) -> Detail {
    let arg = |key: &str| args.get(key).and_then(Value::as_str);
    if let ("edit", true, Some(path), Some(old), Some(new)) =
        (name, ok, arg("path"), arg("old"), arg("new"))
    {
        // from the text it replaced to the text it put there, which is all the call says of
        // the note: the patch's line numbers are within that, and not the note's
        let (patch, added, removed) = crate::antigravity::patch(old, new);
        let (patch, clipped) = head(&patch, PATCH_MAX);
        return Detail::Diff { path: path.to_string(), added, removed, patch, clipped };
    }
    if result.trim().is_empty() {
        return Detail::None;
    }
    let (text, clipped) = head(result, TEXT_MAX);
    Detail::Text { text, clipped }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lb_rs::model::chat::Usage;

    fn line(by: &str, body: Body) -> Line {
        Line { id: Uuid::new_v4(), ts: 9, by: by.into(), device: format!("{by}-phone"), body }
    }

    fn start(by: &str, turn: Uuid, prompt: &str) -> Line {
        let prompt = prompt.to_string();
        line(
            by,
            Body::Start {
                turn,
                prompt,
                checkout: None,
                model: None,
                effort: None,
                permission: None,
                from: None,
            },
        )
    }

    fn store(by: &str, turn: Uuid) -> Turn {
        Turn {
            id: turn,
            me: Me { by: by.into(), device: format!("{by}-phone") },
            model: Some("house/small".into()),
            effort: None,
            begins: None,
            written: Written::default(),
        }
    }

    /// A thread of the lines the store writes for `entries`, each as `by`'s turn.
    fn thread(turns: &[(&str, Vec<Entry>)]) -> Buffer {
        let mut buffer = Buffer::default();
        for (by, entries) in turns {
            let store = store(by, Uuid::new_v4());
            for entry in entries {
                for line in store.lines(entry) {
                    buffer.push(line);
                }
            }
        }
        buffer
    }

    fn bodies(chat: &Chat) -> Vec<(&str, &chat::Body)> {
        chat.entries
            .iter()
            .map(|entry| (entry.from.as_str(), &entry.body))
            .collect()
    }

    #[test]
    fn a_turn_reads_back_as_the_chat_that_wrote_it() {
        let usage = Usage { input: 7, output: 3, ..Default::default() };
        let long = "x".repeat(TEXT_MAX * 3);
        let mut read = Entry::tool("ann", "read", json!({ "path": "/a.md" }), long.clone(), true);
        read.extra.insert("file".into(), json!(Uuid::nil()));
        read.extra
            .insert("echo".into(), json!({ "provider": "g", "content": "signed" }));
        let mut searched = Entry::tool("ann", "web_search", json!({ "query": "q" }), "", true);
        if let chat::Body::Tool { server, .. } = &mut searched.body {
            *server = true;
        }
        let entries = vec![
            Entry::user("ann", "what's in a?"),
            searched,
            Entry::assistant("ann", "", "house/small", usage),
            read,
            Entry::tool("ann", "read", json!({ "path": "/b.md" }), "/b.md does not exist", false),
            Entry::assistant("ann", "x, mostly", "house/small", usage),
        ];
        let buffer = thread(&[("ann", entries.clone())]);

        let back = chat(&buffer);
        // a reply with nothing said leaves no line, and so no entry
        let silent = |entry: &&Entry| matches!(&entry.body, chat::Body::Assistant { text, .. } if text.is_empty());
        let wrote: Vec<&Entry> = entries.iter().filter(|entry| !silent(entry)).collect();
        assert_eq!(back.entries.len(), wrote.len());
        for (back, wrote) in back.entries.iter().zip(wrote) {
            assert_eq!(
                (&back.from, &back.body, &back.extra),
                (&wrote.from, &wrote.body, &wrote.extra)
            );
        }
        // and survives the trip through the driver's own reading of it
        assert_eq!(Chat::parse(&back.serialize()), back);
    }

    #[test]
    fn a_long_result_is_shown_cut_and_kept_whole() {
        let long = "y".repeat(TEXT_MAX + 1);
        let read = Entry::tool("ann", "read", json!({ "path": "/a.md" }), long.clone(), true);
        let buffer = thread(&[("ann", vec![read])]);
        let results: Vec<_> = buffer
            .lines()
            .filter_map(|line| match &line.body {
                Body::Item { item: Item::Result { detail, .. }, whole, .. } => {
                    Some((detail, whole))
                }
                _ => None,
            })
            .collect();
        let [(Detail::Text { text, clipped: true }, Some(whole))] = results[..] else {
            panic!("{results:?}")
        };
        assert_eq!(text.len(), TEXT_MAX);
        assert_eq!(whole["text"], json!(long));
    }

    #[test]
    fn an_edit_is_shown_as_the_lines_it_changed() {
        let args = json!({ "path": "/todo.md", "old": "- milk\n- eggs", "new": "- milk\n- tea" });
        let edit = Entry::tool("ann", "edit", args, "edited /todo.md", true);
        let buffer = thread(&[("ann", vec![edit])]);
        let diff = buffer.lines().find_map(|line| match &line.body {
            Body::Item { item: Item::Result { detail: Detail::Diff { .. }, .. }, .. } => {
                Some(&line.body)
            }
            _ => None,
        });
        let Some(Body::Item { item: Item::Result { detail, .. }, whole, .. }) = diff else {
            panic!("no diff")
        };
        assert_eq!(
            detail,
            &Detail::Diff {
                path: "/todo.md".into(),
                added: 1,
                removed: 1,
                patch: "@@ -1,2 +1,2 @@\n - milk\n-- eggs\n\\ No newline at end of file\n+- tea\n\\ No newline at end of file".into(),
                clipped: false,
            }
        );
        // the model goes on from what the tool answered, not from the patch
        assert_eq!(whole.as_ref().unwrap()["text"], json!("edited /todo.md"));
        let chat = chat(&buffer);
        let Some((_, chat::Body::Tool { result, .. })) = bodies(&chat).pop() else {
            panic!("no call")
        };
        assert_eq!(result, "edited /todo.md");
    }

    #[test]
    fn everyone_who_sent_is_in_the_chat_under_their_own_name() {
        let ann = vec![
            Entry::user("ann", "plan the trip"),
            Entry::tool("ann", "list", json!({ "path": "/trip/" }), "/trip/plan.md", true),
            Entry::assistant("ann", "there's a plan already", "house/small", Usage::default()),
        ];
        let bob = vec![
            Entry::user("bob", "add the ferry"),
            Entry::assistant("bob", "added", "other/big", Usage::default()),
        ];
        let chat = chat(&thread(&[("ann", ann), ("bob", bob)]));
        let from: Vec<&str> = chat
            .entries
            .iter()
            .map(|entry| entry.from.as_str())
            .collect();
        assert_eq!(from, ["ann", "ann", "ann", "bob", "bob"]);

        // which is what lets each one's model be told the others by name, and keep to its
        // own calls
        let turns = lb_chat::context::turns(&chat, "bob", None, &mut |_, _| None);
        let lb_chat::wire::Turn::User(heard) = &turns[0] else { panic!("{turns:?}") };
        assert_eq!(
            heard,
            "**ann**: plan the trip\n\n**ann's assistant**: there's a plan already\n\nadd the \
             ferry"
        );
        assert_eq!(turns.len(), 2);
    }

    #[test]
    fn turns_running_at_once_keep_each_ones_calls_with_their_results() {
        let (a, b) = (Uuid::new_v4(), Uuid::new_v4());
        let (ann, bob) = (store("ann", a), store("bob", b));
        let asked = ann.lines(&Entry::user("ann", "one"));
        let theirs = bob.lines(&Entry::user("bob", "two"));
        let call = ann.lines(&Entry::tool("ann", "list", json!({}), "/a.md", true));
        let said = bob.lines(&Entry::assistant("bob", "two it is", "m", Usage::default()));
        // bob's lines landed between ann's call and its result
        let mut buffer = Buffer::default();
        for line in [&asked[0], &theirs[0], &call[0], &said[0], &call[1]] {
            buffer.push(line.clone());
        }
        let chat = chat(&buffer);
        let turns = lb_chat::context::turns(&chat, "ann", None, &mut |_, _| None);
        use lb_chat::wire::Turn;
        let [Turn::User(heard), Turn::Assistant { calls, .. }, Turn::ToolResults(results)] =
            &turns[..]
        else {
            panic!("{turns:?}")
        };
        assert_eq!(heard, "one\n\n**bob**: two\n\n**bob's assistant**: two it is");
        assert_eq!((calls.len(), results.len()), (1, 1));
        assert_eq!(calls[0].id, results[0].id);
    }

    #[test]
    fn a_call_cut_short_and_another_harnesss_lines_are_left_out() {
        let turn = Uuid::new_v4();
        let ann = store("ann", turn);
        let mut buffer = Buffer::default();
        let fork = Body::Fork { thread: Uuid::new_v4(), through: None, seed: "before".into() };
        buffer.push(line("ann", fork));
        buffer.push(start("ann", turn, "go on"));
        let call = ann.lines(&Entry::tool("ann", "read", json!({ "path": "/a.md" }), "a", true));
        buffer.push(call[0].clone());
        let item = Item::Thought { text: "hm".into() };
        buffer.push(line("ann", Body::Item { turn, agent: None, item, whole: None }));
        let item = Item::Said { text: "a subagent's".into(), model: "m".into() };
        buffer.push(line("ann", Body::Item { turn, agent: Some("t1".into()), item, whole: None }));
        buffer.push(line("ann", Body::End { turn, outcome: Outcome::Stopped, detail: None, reason: None }));

        let chat = chat(&buffer);
        let said: Vec<&str> = chat.entries.iter().map(Entry::text).collect();
        assert_eq!(said, ["before", "go on"]);
    }

    #[test]
    fn a_failure_is_the_turns_to_end_with_and_no_line_of_its_own() {
        let ann = store("ann", Uuid::new_v4());
        assert!(ann.lines(&Entry::error("ann", "no provider")).is_empty());
        assert!(
            ann.lines(&Entry::error("ann", "and then another"))
                .is_empty()
        );
        assert_eq!(ann.written.failed().as_deref(), Some("no provider"));
    }

    #[test]
    fn the_first_to_send_says_whose_session_it_is() {
        let mut ann = store("ann", Uuid::new_v4());
        ann.begins = Some("/trip/".into());
        let lines = ann.lines(&Entry::user("ann", "hello"));
        let [Body::Session { harness, cwd, .. }, Body::Start { prompt, model, .. }] =
            [&lines[0].body, &lines[1].body]
        else {
            panic!("{lines:?}")
        };
        assert_eq!((harness.as_str(), cwd.as_str()), ("lockbook", "/trip/"));
        assert_eq!((prompt.as_str(), model.as_deref()), ("hello", Some("house/small")));
    }
}
