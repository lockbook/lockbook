use lb_rs::Uuid;
use lb_rs::io::docs::AsyncDocs;
use lb_rs::io::server::Server;
use lb_rs::model::file::ShareMode;
use lb_rs::model::thread::{Answer, Body, Buffer, Control, Item, Line, Outcome};
use lb_thread::{Command, Harness, Me, Options, host, remote, send};
use std::future::pending;
use std::path::PathBuf;
use std::time::Duration;
use test_utils::gate::{GatedServer, Outage};
use test_utils::lockbook_server_lib::in_process::InMemoryServer;
use test_utils::{Lb, test_config, url};
use tokio::sync::mpsc::unbounded_channel;
use tokio::time::{Instant, pause, sleep, timeout};

async fn client<S: Server>(server: &S) -> lb_rs::Lb<S> {
    lb_rs::Lb::in_memory(test_config(), server.clone(), AsyncDocs::in_memory())
        .await
        .unwrap()
}

async fn setup() -> Option<(Lb, Lb, Uuid, Options)> {
    setup_with(Harness::Codex).await
}

async fn setup_with(harness: Harness) -> Option<(Lb, Lb, Uuid, Options)> {
    let server = InMemoryServer::in_memory();
    setup_on(&server, &server, harness).await
}

async fn setup_on<S: Server>(
    host: &S, server: &InMemoryServer, harness: Harness,
) -> Option<(lb_rs::Lb<S>, Lb, Uuid, Options)> {
    let python = std::process::Command::new("python3")
        .arg("--version")
        .output();
    if !python.is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: the stand-ins for Claude Code and Codex need python3");
        return None;
    }
    let laptop = client(host).await;
    laptop.create_account("at", &url(), false).await.unwrap();
    let id = laptop
        .create_at_path("pair-testv3.thread")
        .await
        .unwrap()
        .id;
    assert!(laptop.is_v3(id).await.unwrap());
    let dir = PathBuf::from(&laptop.config.writeable_path);
    std::fs::create_dir_all(&dir).unwrap();
    let mut opts = Options::new(dir);
    opts.device = "laptop".into();
    opts.remote = Some(remote::Permissions::new(|| None));
    opts.harness = harness;
    opts.claude = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_claude.py"));
    opts.codex = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_codex.py"));
    let outcome = send(&laptop, id, "hello", &opts, |_| {}, pending())
        .await
        .unwrap();
    assert_eq!(outcome, Outcome::Done);
    let phone = sign_in(&laptop, server).await;
    Some((laptop, phone, id, opts))
}

async fn sign_in<L: Server, S: Server>(laptop: &lb_rs::Lb<L>, server: &S) -> lb_rs::Lb<S> {
    let phone = client(server).await;
    phone
        .import_account(&laptop.export_account_private_key().unwrap(), Some(&url()))
        .await
        .unwrap();
    phone.sync().await.unwrap();
    phone
}

async fn queue<S: Server>(phone: &lb_rs::Lb<S>, thread: Uuid, text: &str) -> Uuid {
    post(phone, thread, "phone", text, None).await.id
}

async fn post<S: Server>(
    lb: &lb_rs::Lb<S>, thread: Uuid, device: &str, text: &str, replace: Option<Uuid>,
) -> Line {
    let buffer = lb.verified_thread(thread).await.unwrap();
    let action = Control::Send {
        session: buffer.session().unwrap().id,
        prompt: text.into(),
        model: None,
        effort: Some("high".into()),
        service_tier: Some("priority".into()),
        replace,
        grant: None,
    };
    remote::submit(lb, thread, device, action).await.unwrap()
}

async fn drain<S: Server>(laptop: &lb_rs::Lb<S>, thread: Uuid, opts: &Options) {
    let (commands, rx) = unbounded_channel();
    commands.send(Command::Settle).unwrap();
    timeout(Duration::from_secs(15), host(laptop, thread, opts, rx, |_| {}))
        .await
        .unwrap()
        .unwrap();
}

fn replies(buffer: &Buffer) -> Vec<&str> {
    buffer
        .lines()
        .filter_map(|line| match &line.body {
            Body::Item { item: Item::Said { text, .. }, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn queue_before_sync_and_resume_once_in_order() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let first = queue(&phone, id, "first").await;
    let second = queue(&phone, id, "settings").await;
    let removed = queue(&phone, id, "removed").await;
    remote::submit(&phone, id, "phone", Control::Stop { turn: removed })
        .await
        .unwrap();
    let before = phone.verified_thread(id).await.unwrap();
    let ids: Vec<_> = remote::queued(&before).into_iter().map(|l| l.id).collect();
    assert_eq!(ids, [first, second]);
    assert_eq!(laptop.verified_thread(id).await.unwrap().turns().len(), 1);
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    drain(&laptop, id, &opts).await;
    phone.sync().await.unwrap();
    let after = phone.verified_thread(id).await.unwrap();
    assert_eq!(before.session().unwrap().native, after.session().unwrap().native);
    assert!(remote::queued(&after).is_empty());
    assert_eq!(
        replies(&after),
        ["heard 0 earlier: hello", "heard 1 earlier: first", "priority high"]
    );
    assert!(after.turn(first).unwrap().delivered.is_some());
    assert_eq!(after.turn(second).unwrap().end.unwrap().1, Outcome::Done);
    assert!(after.turn(removed).is_none());
    assert!(remote::local(&laptop.config.writeable_path, id, &after));
    assert!(!remote::local(&phone.config.writeable_path, id, &after));
    assert!(
        send(&phone, id, "wrong host", &opts, |_| {}, pending())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_new_phone_controls_the_thread_before_it_has_looked_up_usernames() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    {
        let mut tx = phone.begin_tx().await;
        tx.db().pub_key_lookup.clear().unwrap();
    }
    assert_eq!(phone.get_file_by_id(id).await.unwrap().owner, "<unknown>");
    assert!(phone.is_own_v3_thread(id).await.unwrap());
    let seen = lb_thread::read(&phone, id).await.unwrap();
    assert!(
        seen.lines()
            .eq(phone.verified_thread(id).await.unwrap().lines())
    );
    let turn = queue(&phone, id, "from a new phone").await;
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    let after = laptop.verified_thread(id).await.unwrap();
    assert_eq!(after.turn(turn).unwrap().end.unwrap().1, Outcome::Done);
}

#[tokio::test]
async fn a_push_delivers_the_prompt_without_a_full_sync() {
    let Some((laptop, phone, id, _)) = setup().await else { return };
    let first = queue(&phone, id, "first").await;
    remote::push(&phone, id).await.unwrap();
    laptop.pull_doc_v3(id).await.unwrap();
    let between = queue(&laptop, id, "between").await;
    remote::push(&laptop, id).await.unwrap();
    let behind = queue(&phone, id, "behind").await;
    remote::push(&phone, id).await.unwrap();
    laptop.pull_doc_v3(id).await.unwrap();
    let seen = laptop.verified_thread(id).await.unwrap();
    let queued: Vec<_> = remote::queued(&seen).iter().map(|line| line.id).collect();
    assert_eq!(queued, [first, between, behind]);
}

#[tokio::test]
async fn a_live_prompt_starts_with_the_note_the_phone_just_wrote() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    queue(&phone, id, "approve").await;
    phone.sync().await.unwrap();
    let drive = async {
        let held = wait_for(&phone, id, |b| !remote::approvals(b).is_empty()).await;
        let approval = remote::approvals(&held).remove(0).id;
        let note = phone.create_at_path("plan.md").await.unwrap().id;
        phone.write_document(note, b"the plan").await.unwrap();
        let deny = Control::Answer { approval, answer: Answer::Deny };
        remote::submit(&phone, id, "phone", deny).await.unwrap();
        let line = post(&phone, id, "phone", "read plan.md", None).await;
        remote::deliver(&phone, id, &line).await.unwrap();
        laptop.pull_doc_v3(id).await.unwrap();
        note
    };
    let ((), note) = tokio::join!(drain(&laptop, id, &opts), drive);
    let after = laptop.verified_thread(id).await.unwrap();
    assert_eq!(after.turns().len(), 3);
    assert_eq!(laptop.read_document(note).await.unwrap(), b"the plan");
}

#[tokio::test]
async fn a_prompt_sent_offline_goes_out_once_the_connection_returns() {
    let (server, outage) = (InMemoryServer::in_memory(), Outage::default());
    let Some((laptop, _, id, _)) = setup_on(&server, &server, Harness::Codex).await else { return };
    let phone = sign_in(&laptop, &GatedServer::new(server, outage.clone())).await;
    outage.set(true);
    let note = phone.create_at_path("plan.md").await.unwrap().id;
    phone.write_document(note, b"the plan").await.unwrap();
    let line = post(&phone, id, "phone", "read plan.md", None).await;
    let reconnect = async {
        sleep(Duration::from_millis(300)).await;
        laptop.sync().await.unwrap();
        let cut_off = laptop.verified_thread(id).await.unwrap();
        assert!(remote::queued(&cut_off).is_empty());
        outage.set(false);
    };
    let sending = timeout(Duration::from_secs(15), remote::deliver(&phone, id, &line));
    let (sent, ()) = tokio::join!(sending, reconnect);
    sent.unwrap().unwrap();
    laptop.sync().await.unwrap();
    let seen = laptop.verified_thread(id).await.unwrap();
    assert_eq!(remote::queued(&seen)[0].id, line.id);
    assert_eq!(laptop.read_document(note).await.unwrap(), b"the plan");
}

#[tokio::test]
async fn only_a_prompt_with_a_picture_waits_for_a_long_upload() {
    let Some((laptop, phone, id, _)) = setup().await else { return };
    pause();
    phone.create_at_path("plan.md").await.unwrap();
    let uploading = phone.clone();
    tokio::spawn(async move {
        let _busy = uploading.syncer.lock().await;
        sleep(Duration::from_secs(600)).await;
    });
    tokio::task::yield_now().await;
    let begun = Instant::now();
    let mut waits = Vec::new();
    let plain = post(&phone, id, "phone", "carry on", None).await;
    let stop = Control::Stop { turn: plain.id };
    let stop = remote::submit(&phone, id, "phone", stop).await.unwrap();
    let pictured = post(&phone, id, "phone", "look ![photo](photo.png)", None).await;
    for line in [&stop, &plain, &pictured] {
        remote::deliver(&phone, id, line).await.unwrap();
        waits.push(begun.elapsed().as_secs());
    }
    assert_eq!(waits, [0, 10, 600]);
    laptop.sync().await.unwrap();
    let seen = laptop.verified_thread(id).await.unwrap();
    assert_eq!(remote::queued(&seen)[0].id, pictured.id);
    assert!(laptop.get_by_path("plan.md").await.is_ok());
}

#[tokio::test]
async fn a_prompt_waits_for_a_picture_still_on_its_way() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let turn = queue(&phone, id, "look ![late](late.png)").await;
    remote::push(&phone, id).await.unwrap();
    let drive = async {
        sleep(Duration::from_millis(300)).await;
        let file = phone.create_at_path("late.png").await.unwrap();
        phone.sync().await.unwrap();
        sleep(Duration::from_millis(700)).await;
        let waiting = laptop.verified_thread(id).await.unwrap();
        assert!(waiting.turn(turn).is_none());
        phone.write_document(file.id, b"picture").await.unwrap();
        phone.sync().await.unwrap();
    };
    tokio::join!(drain(&laptop, id, &opts), drive);
    let buffer = laptop.verified_thread(id).await.unwrap();
    assert!(replies(&buffer).last().unwrap().ends_with("(+1 pictures)"));
}

#[tokio::test]
async fn the_laptops_own_prompt_does_not_wait_for_a_broken_picture() {
    let Some((laptop, _, id, opts)) = setup().await else { return };
    let turn = post(&laptop, id, "laptop", "look ![logo](docs/logo.png)", None)
        .await
        .id;
    timeout(Duration::from_secs(5), drain(&laptop, id, &opts))
        .await
        .unwrap();
    let buffer = laptop.verified_thread(id).await.unwrap();
    assert_eq!(buffer.turn(turn).unwrap().end.unwrap().1, Outcome::Done);
}

#[tokio::test]
async fn a_prompt_removed_while_its_picture_is_on_its_way_never_starts() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let turn = queue(&phone, id, "look ![gone](gone.png)").await;
    let after = queue(&phone, id, "carry on").await;
    remote::push(&phone, id).await.unwrap();
    let drive = async {
        sleep(Duration::from_millis(700)).await;
        remote::submit(&phone, id, "phone", Control::Stop { turn })
            .await
            .unwrap();
        remote::push(&phone, id).await.unwrap();
    };
    tokio::join!(drain(&laptop, id, &opts), drive);
    let buffer = laptop.verified_thread(id).await.unwrap();
    assert!(buffer.turn(turn).is_none());
    assert_eq!(buffer.turn(after).unwrap().end.unwrap().1, Outcome::Done);
}

async fn wait_for(phone: &Lb, id: Uuid, is: impl Fn(&Buffer) -> bool) -> Buffer {
    timeout(Duration::from_secs(15), async {
        loop {
            phone.sync_doc_v3(id).await.unwrap();
            let buffer = phone.verified_thread(id).await.unwrap();
            if is(&buffer) {
                return buffer;
            }
            sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn permissions_round_trip_and_busy_turns_wait() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let first = queue(&phone, id, "approve").await;
    phone.sync().await.unwrap();
    let drive = async {
        let asking = wait_for(&phone, id, |b| !remote::approvals(b).is_empty()).await;
        let asked = remote::approvals(&asking).remove(0);
        assert_eq!(asked.reason.as_deref(), Some("it needs the network"));
        assert!(asked.command.as_ref().unwrap().contains("git status"));
        let next = queue(&phone, id, "approve again").await;
        phone.sync().await.unwrap();
        laptop.pull_doc_v3(id).await.unwrap();
        let held = laptop.verified_thread(id).await.unwrap();
        assert!(held.turn(first).unwrap().is_open());
        assert!(held.turn(next).is_none());
        assert_eq!(remote::queued(&held).len(), 1);
        let yes = Control::Answer { approval: asked.id.clone(), answer: Answer::Allow };
        remote::submit(&phone, id, "phone", yes.clone())
            .await
            .unwrap();
        phone.sync().await.unwrap();
        laptop.pull_doc_v3(id).await.unwrap();
        let again =
            wait_for(&phone, id, |b| remote::approvals(b).iter().any(|a| a.id != asked.id)).await;
        let asking = remote::approvals(&again).remove(0);
        assert_ne!(asking.id, asked.id);
        assert!(remote::submit(&phone, id, "phone", yes).await.is_err());
        let no = Control::Answer { approval: asking.id, answer: Answer::Deny };
        remote::submit(&phone, id, "phone", no).await.unwrap();
        phone.sync().await.unwrap();
        laptop.pull_doc_v3(id).await.unwrap();
    };
    tokio::join!(drain(&laptop, id, &opts), drive);
    phone.sync().await.unwrap();
    let after = phone.verified_thread(id).await.unwrap();
    assert!(remote::approvals(&after).is_empty());
    assert_eq!(
        replies(&after),
        [
            "heard 0 earlier: hello",
            "accept: heard 1 earlier: approve",
            "decline: heard 2 earlier: approve again"
        ]
    );
}

#[tokio::test]
async fn a_permission_prompt_raised_during_an_outage_reaches_the_phone_afterwards() {
    let (server, outage) = (InMemoryServer::in_memory(), Outage::default());
    let flaky = GatedServer::new(server.clone(), outage.clone());
    let Some((laptop, phone, id, opts)) = setup_on(&flaky, &server, Harness::Codex).await else {
        return;
    };
    let turn = queue(&phone, id, "approve").await;
    phone.sync().await.unwrap();
    laptop.sync().await.unwrap();
    outage.set(true);
    let drive = async {
        while remote::approvals(&laptop.verified_thread(id).await.unwrap()).is_empty() {
            sleep(Duration::from_millis(20)).await;
        }
        sleep(Duration::from_millis(200)).await;
        phone.pull_doc_v3(id).await.unwrap();
        let cut_off = phone.verified_thread(id).await.unwrap();
        assert!(cut_off.turn(turn).is_none());
        outage.set(false);
        let asking = wait_for(&phone, id, |b| !remote::approvals(b).is_empty()).await;
        let approval = remote::approvals(&asking).remove(0).id;
        let deny = Control::Answer { approval, answer: Answer::Deny };
        remote::submit(&phone, id, "phone", deny).await.unwrap();
        remote::push(&phone, id).await.unwrap();
        laptop.pull_doc_v3(id).await.unwrap();
    };
    tokio::join!(drain(&laptop, id, &opts), drive);
    let after = laptop.verified_thread(id).await.unwrap();
    assert_eq!(after.turn(turn).unwrap().end.unwrap().1, Outcome::Done);
}

#[tokio::test]
async fn claude_waits_for_the_phone_and_gets_only_the_original_input() {
    let Some((laptop, phone, id, opts)) = setup_with(Harness::ClaudeCode).await else { return };
    queue(&phone, id, "permission").await;
    queue(&phone, id, "permission").await;
    phone.sync().await.unwrap();
    let drive = async {
        let mut previous = String::new();
        for answer in [Answer::Allow, Answer::Deny] {
            let buffer =
                wait_for(&phone, id, |b| remote::approvals(b).iter().any(|a| a.id != previous))
                    .await;
            let ask = remote::approvals(&buffer).remove(0);
            assert_eq!(ask.command.as_deref(), Some("git status"));
            assert!(ask.wider.is_none());
            previous = ask.id.clone();
            let action = Control::Answer { approval: ask.id, answer };
            remote::submit(&phone, id, "phone", action).await.unwrap();
            phone.sync().await.unwrap();
            laptop.pull_doc_v3(id).await.unwrap();
        }
    };
    tokio::join!(drain(&laptop, id, &opts), drive);
    phone.sync().await.unwrap();
    let buffer = phone.verified_thread(id).await.unwrap();
    assert_eq!(replies(&buffer), ["heard 0 earlier: hello", "allowed", "denied"]);
    assert!(remote::approvals(&buffer).is_empty());
}

#[tokio::test]
async fn a_live_prompt_can_reference_a_new_picture_on_the_phone() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    queue(&phone, id, "approve").await;
    phone.sync().await.unwrap();
    let drive = async {
        let held = wait_for(&phone, id, |b| !remote::approvals(b).is_empty()).await;
        let approval = remote::approvals(&held).remove(0).id;
        let file = phone.create_at_path("new.png").await.unwrap();
        phone.write_document(file.id, b"picture").await.unwrap();
        queue(&phone, id, "look ![new](new.png)").await;
        let action = Control::Answer { approval, answer: Answer::Deny };
        remote::submit(&phone, id, "phone", action).await.unwrap();
        phone.sync().await.unwrap();
        laptop.pull_doc_v3(id).await.unwrap();
    };
    tokio::join!(drain(&laptop, id, &opts), drive);
    let buffer = laptop.verified_thread(id).await.unwrap();
    assert!(replies(&buffer).last().unwrap().ends_with("(+1 pictures)"));
}

async fn write_as(lb: &Lb, id: Uuid, lines: &[Line]) {
    let (hmac, bytes) = lb.read_document_with_hmac(id).await.unwrap();
    let mut buf = Buffer::new(&bytes);
    for line in lines {
        buf.push(line.clone());
    }
    lb.safe_write_diff(id, hmac, &buf.serialize(), None)
        .await
        .unwrap();
    lb.sync_doc_v3(id).await.unwrap();
}

async fn share(laptop: &Lb, id: Uuid) -> Lb {
    let guest = client(&laptop.client).await;
    guest.create_account("guest", &url(), false).await.unwrap();
    laptop
        .share_file(id, "guest", ShareMode::Write)
        .await
        .unwrap();
    laptop.sync().await.unwrap();
    guest.sync().await.unwrap();
    guest
        .create_link_at_path("/shared.thread", id)
        .await
        .unwrap();
    guest.sync().await.unwrap();
    guest
}

#[tokio::test]
async fn another_writer_cannot_impersonate_the_owner() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let guest = share(&laptop, id).await;
    let session = laptop
        .verified_thread(id)
        .await
        .unwrap()
        .session()
        .unwrap()
        .id;
    let action = Control::Send {
        session,
        prompt: "forged".into(),
        model: None,
        effort: None,
        service_tier: None,
        replace: None,
        grant: None,
    };
    assert!(
        remote::submit(&guest, id, "phone", action.clone())
            .await
            .is_err()
    );
    let imposter = Me { by: "at".into(), device: "laptop".into() };
    let forged = [
        imposter.line(Body::Control { action }),
        imposter.line(Body::Grant { path: "/secret".into(), write: true }),
        imposter.line(Body::Session {
            harness: "codex".into(),
            native: "fake".into(),
            cwd: "/tmp".into(),
        }),
    ];
    write_as(&guest, id, &forged).await;
    queue(&phone, id, "mine").await;
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    let buffer = laptop.verified_thread(id).await.unwrap();
    assert!(buffer.lines().all(|l| !forged.contains(l)));
    assert_eq!(replies(&buffer), ["heard 0 earlier: hello", "heard 1 earlier: mine"]);
    let read = lb_thread::read(&laptop, id).await.unwrap();
    assert_eq!(read.serialize(), buffer.serialize());
    let raw = Buffer::new(&laptop.read_document(id).await.unwrap());
    assert!(raw.lines().any(|l| l.id == forged[0].id));
}

#[tokio::test]
async fn a_writer_who_can_see_the_request_cannot_answer_it() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let guest = share(&laptop, id).await;
    let first = queue(&phone, id, "approve").await;
    phone.sync().await.unwrap();
    let drive = async {
        let asking = wait_for(&phone, id, |b| !remote::approvals(b).is_empty()).await;
        let token = remote::approvals(&asking).remove(0).id;
        guest.pull_doc_v3(id).await.unwrap();
        let impersonator = Me { by: "at".into(), device: "phone".into() };
        let forged = Control::Answer { approval: token.clone(), answer: Answer::Allow };
        write_as(&guest, id, &[impersonator.line(Body::Control { action: forged })]).await;
        laptop.pull_doc_v3(id).await.unwrap();
        let still_waiting = laptop.verified_thread(id).await.unwrap();
        assert_eq!(remote::approvals(&still_waiting)[0].id, token);
        assert!(still_waiting.turn(first).unwrap().is_open());
        let deny = Control::Answer { approval: token, answer: Answer::Deny };
        remote::submit(&phone, id, "phone", deny).await.unwrap();
        phone.sync().await.unwrap();
        laptop.pull_doc_v3(id).await.unwrap();
    };
    tokio::join!(drain(&laptop, id, &opts), drive);
    let after = laptop.verified_thread(id).await.unwrap();
    assert_eq!(replies(&after).last(), Some(&"decline: heard 1 earlier: approve"));
}

#[tokio::test]
async fn editing_on_the_phone_replaces_the_turn_once() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let second = queue(&phone, id, "second").await;
    queue(&phone, id, "third").await;
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    phone.sync().await.unwrap();
    let old = phone.verified_thread(id).await.unwrap();
    let edit = post(&phone, id, "phone", "second again", Some(second))
        .await
        .id;
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    phone.sync().await.unwrap();
    let after = phone.verified_thread(id).await.unwrap();
    assert_ne!(old.session().unwrap().native, after.session().unwrap().native);
    assert_eq!(after.turns().len(), 2);
    assert_eq!(after.turns()[1].id, edit);
    assert_eq!(replies(&after).last(), Some(&"heard 1 earlier: second again"));
    assert!(remote::queued(&after).is_empty());
    assert!(remote::local(&laptop.config.writeable_path, id, &after));
    let last = queue(&phone, id, "after edit").await;
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    let after = laptop.verified_thread(id).await.unwrap();
    assert_eq!(after.turn(last).unwrap().end.unwrap().1, Outcome::Done);
    assert_eq!(replies(&after).last(), Some(&"heard 2 earlier: after edit"));
}

#[tokio::test]
async fn an_interrupted_replacement_cannot_rewind_twice() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let first = phone.verified_thread(id).await.unwrap().turns()[0].id;
    let edit = post(&phone, id, "phone", "interrupted", Some(first))
        .await
        .id;
    phone.sync().await.unwrap();
    laptop.sync().await.unwrap();
    let me = Me { by: "at".into(), device: opts.device.clone() };
    let started = me.line(Body::Control { action: Control::Replacing { turn: edit } });
    write_as(&laptop, id, &[started]).await;
    drain(&laptop, id, &opts).await;
    let after = laptop.verified_thread(id).await.unwrap();
    assert_eq!(after.turn(edit).unwrap().end.unwrap().1, Outcome::Lost);
    assert_eq!(after.turn(first).unwrap().end.unwrap().1, Outcome::Done);
    assert_eq!(replies(&after), ["heard 0 earlier: hello"]);
    assert!(remote::queued(&after).is_empty());
}

#[tokio::test]
async fn a_crash_after_delivery_does_not_replay_the_prompt() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let first = queue(&phone, id, "approve").await;
    phone.sync().await.unwrap();
    let asking = tokio::select! {
        _ = drain(&laptop, id, &opts) => panic!("approval was skipped"),
        buffer = wait_for(&phone, id, |b| !remote::approvals(b).is_empty()) => buffer,
    };
    let token = remote::approvals(&asking).remove(0).id;
    remote::submit(&phone, id, "phone", Control::Answer { approval: token, answer: Answer::Allow })
        .await
        .unwrap();
    let second = queue(&phone, id, "following crash").await;
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    phone.sync().await.unwrap();
    let after = phone.verified_thread(id).await.unwrap();
    assert!(remote::approvals(&after).is_empty());
    assert_eq!(after.turn(first).unwrap().end.unwrap().1, Outcome::Lost);
    assert_eq!(after.turn(second).unwrap().end.unwrap().1, Outcome::Done);
    assert_eq!(
        after
            .lines()
            .filter(|l| matches!(l.body, Body::Start { turn, .. } if turn == first))
            .count(),
        1
    );
    assert_eq!(replies(&after), ["heard 0 earlier: hello", "heard 2 earlier: following crash"]);
}

#[tokio::test]
async fn a_late_prompt_cannot_follow_a_session_change() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let old = queue(&phone, id, "stale").await;
    let host = Me { by: "at".into(), device: opts.device.clone() };
    let before = laptop.verified_thread(id).await.unwrap();
    let s = before.session().unwrap();
    let fresh = host.line(Body::Session {
        harness: s.harness.into(),
        native: s.native.into(),
        cwd: s.cwd.into(),
    });
    write_as(&laptop, id, &[fresh]).await;
    phone.sync().await.unwrap();
    let new = queue(&phone, id, "fresh").await;
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    let after = laptop.verified_thread(id).await.unwrap();
    assert_eq!(after.turn(old).unwrap().end.unwrap().1, Outcome::Failed);
    assert_eq!(after.turn(new).unwrap().end.unwrap().1, Outcome::Done);
    assert_eq!(replies(&after), ["heard 0 earlier: hello", "heard 1 earlier: fresh"]);
}

#[tokio::test]
async fn an_explicit_grant_must_answer_the_current_request() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    let host = Me { by: "at".into(), device: opts.device.clone() };
    let before = laptop.verified_thread(id).await.unwrap();
    let turn = before.turns()[0].id;
    let ask = |path: &str| {
        host.line(Body::Item {
            turn,
            agent: None,
            item: Item::Call {
                call: "call".into(),
                name: "request_access".into(),
                title: path.into(),
                args: serde_json::json!({"path":path,"reason":"compare notes","write":true}),
                served: false,
                echo: serde_json::Value::Null,
            },
        })
    };
    let first = ask("/old/");
    let next = ask("/new/");
    let accept = |request: &Line| Control::Send {
        session: before.session().unwrap().id,
        prompt: "go ahead".into(),
        model: None,
        effort: None,
        service_tier: None,
        replace: None,
        grant: Some(request.id),
    };
    write_as(&laptop, id, std::slice::from_ref(&first)).await;
    phone.sync().await.unwrap();
    remote::submit(&phone, id, "phone", accept(&first))
        .await
        .unwrap();
    write_as(&laptop, id, std::slice::from_ref(&next)).await;
    phone.sync().await.unwrap();
    assert!(
        remote::submit(&phone, id, "phone", accept(&first))
            .await
            .is_err()
    );
    drain(&laptop, id, &opts).await;
    let after = laptop.verified_thread(id).await.unwrap();
    assert!(!after.lines().any(|l| matches!(l.body, Body::Grant { .. })));
    assert_eq!(replies(&after), ["heard 0 earlier: hello"]);
    let mut current = ask("/current/");
    if let Body::Item { turn, .. } = &mut current.body {
        *turn = after.turns().last().unwrap().id;
    }
    write_as(&laptop, id, std::slice::from_ref(&current)).await;
    phone.sync().await.unwrap();
    remote::submit(&phone, id, "phone", accept(&current))
        .await
        .unwrap();
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    let done = laptop.verified_thread(id).await.unwrap();
    let grants: Vec<_> = done
        .lines()
        .filter_map(|l| match &l.body {
            Body::Grant { path, write } => Some((path.as_str(), *write)),
            _ => None,
        })
        .collect();
    assert_eq!(grants, [("/current/", true)]);
}

#[tokio::test]
async fn a_remote_turn_uses_the_laptops_current_permissions() {
    let Some((laptop, phone, id, mut opts)) = setup().await else { return };
    opts.remote = Some(remote::Permissions::new(|| Some("read-only".into())));
    let turn = queue(&phone, id, "hello again").await;
    phone.sync().await.unwrap();
    drain(&laptop, id, &opts).await;
    let after = laptop.verified_thread(id).await.unwrap();
    assert_eq!(after.turn(turn).unwrap().permission, Some("read-only"));

    let published = |permission: Option<&str>| Control::Settings {
        models: Vec::new(),
        model: None,
        effort: None,
        service_tier: None,
        permission: permission.map(str::to_string),
    };
    let refused = remote::submit(&phone, id, "phone", published(Some("full"))).await;
    assert!(refused.is_err());
    for permission in [Some("full"), None] {
        remote::submit(&laptop, id, "laptop", published(permission))
            .await
            .unwrap();
        let turn = queue(&phone, id, "hello again").await;
        phone.sync().await.unwrap();
        drain(&laptop, id, &opts).await;
        let after = laptop.verified_thread(id).await.unwrap();
        assert_eq!(after.turn(turn).unwrap().permission, permission);
        phone.sync().await.unwrap();
    }
}

#[tokio::test]
async fn a_snapshot_can_extend_the_journal_but_cannot_rewrite_it() {
    let Some((laptop, phone, id, opts)) = setup().await else { return };
    queue(&phone, id, "earlier").await;
    let bytes = phone.read_document(id).await.unwrap();
    phone.write_snapshot_v3(id, bytes.clone()).await.unwrap();
    phone.sync_doc_v3(id).await.unwrap();
    let other = client(&laptop.client).await;
    other
        .import_account(&laptop.export_account_private_key().unwrap(), Some(&url()))
        .await
        .unwrap();
    other.sync().await.unwrap();
    assert_eq!(other.verified_thread(id).await.unwrap().serialize(), bytes);
    drain(&laptop, id, &opts).await;
    let after = laptop.verified_thread(id).await.unwrap();
    assert_eq!(replies(&after), ["heard 0 earlier: hello", "heard 1 earlier: earlier"]);
    let mut tampered = String::from_utf8(after.serialize()).unwrap();
    tampered = tampered.replacen("hello", "other", 1);
    laptop
        .write_snapshot_v3(id, tampered.into_bytes())
        .await
        .unwrap();
    assert!(laptop.verified_thread(id).await.is_err());
}

#[tokio::test]
async fn only_new_test_threads_opt_into_v3() {
    let server = InMemoryServer::in_memory();
    let account = client(&server).await;
    account.create_account("at", &url(), false).await.unwrap();
    let legacy = account.create_at_path("ordinary.thread").await.unwrap();
    account
        .rename_file(&legacy.id, "renamed-testv3.thread")
        .await
        .unwrap();
    assert!(!account.is_v3(legacy.id).await.unwrap());
    assert!(account.verified_thread(legacy.id).await.is_err());
    let note = account.create_at_path("ordinary-testv3.md").await.unwrap();
    assert!(!account.is_v3(note.id).await.unwrap());
    let other = client(&server).await;
    other.create_account("other", &url(), false).await.unwrap();
    let file = other
        .create_at_path("ordinary-testv3.thread")
        .await
        .unwrap();
    assert!(!other.is_v3(file.id).await.unwrap());
}
