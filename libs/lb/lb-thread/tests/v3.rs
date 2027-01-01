mod links;

use lb_rs::Uuid;
use lb_rs::io::docs::AsyncDocs;
use lb_rs::io::server::Server;
use lb_rs::model::file::ShareMode;
use lb_rs::model::file_metadata::FileType;
use lb_rs::model::thread::{Body, Buffer, Line, Outcome};
use lb_thread::{Me, Options, fork, read, render, send};
use links::Link;
use std::future::pending;
use std::path::PathBuf;
use std::time::Duration;
use test_utils::gate::{GatedServer, Outage};
use test_utils::lockbook_server_lib::in_process::InMemoryServer;
use test_utils::{Lb, test_config, url};
use tokio::time::{sleep, timeout};

async fn client<S: Server>(server: &S) -> lb_rs::Lb<S> {
    lb_rs::Lb::in_memory(test_config(), server.clone(), AsyncDocs::in_memory())
        .await
        .unwrap()
}

async fn signed_up<S: Server>(server: &S, name: &str) -> lb_rs::Lb<S> {
    let lb = client(server).await;
    lb.create_account(name, &url(), false).await.unwrap();
    lb
}

async fn second_device<L: Server, S: Server>(first: &lb_rs::Lb<L>, server: &S) -> lb_rs::Lb<S> {
    let lb = client(server).await;
    lb.import_account(&first.export_account_private_key().unwrap(), Some(&url()))
        .await
        .unwrap();
    lb.sync().await.unwrap();
    lb
}

fn options<S: Server>(lb: &lb_rs::Lb<S>) -> Option<Options> {
    let python = std::process::Command::new("python3")
        .arg("--version")
        .output();
    if !python.is_ok_and(|output| output.status.success()) {
        eprintln!("skipped: the stand-in for Claude Code needs python3");
        return None;
    }
    let dir = PathBuf::from(&lb.config.writeable_path);
    std::fs::create_dir_all(&dir).unwrap();
    let mut opts = Options::new(dir);
    opts.device = "laptop".into();
    opts.claude = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fake_claude.py"));
    opts.sessions = std::env::temp_dir().join("fake-claude-sessions/projects");
    Some(opts)
}

fn me(device: &str) -> Me {
    Me { by: "at".into(), device: device.into() }
}

fn grant(device: &str, path: &str) -> Line {
    me(device).line(Body::Grant { path: path.into(), write: true })
}

async fn share(owner: &Lb, id: Uuid) -> Lb {
    let guest = signed_up(&owner.client, "guest").await;
    owner
        .share_file(id, "guest", ShareMode::Write)
        .await
        .unwrap();
    owner.sync().await.unwrap();
    guest.sync().await.unwrap();
    guest
        .create_link_at_path("/shared.thread", id)
        .await
        .unwrap();
    guest.sync().await.unwrap();
    guest
}

#[tokio::test]
async fn new_threads_an_admin_creates_are_v3() {
    let server = InMemoryServer::in_memory();
    let admin = signed_up(&server, "at").await;
    let root = admin.root().await.unwrap().id;
    let by_path = admin.create_at_path("work/plan.thread").await.unwrap();
    let by_name = admin
        .create_file("talk.thread", &root, FileType::Document)
        .await
        .unwrap();
    let copy = admin.duplicate_file(&by_name.id).await.unwrap();
    let note = admin.create_at_path("plan.md").await.unwrap();
    admin.rename_file(&note.id, "plan.thread").await.unwrap();
    let folder = admin
        .create_file("folder.thread", &root, FileType::Folder)
        .await
        .unwrap();
    admin.sync().await.unwrap();
    for file in [&by_path, &by_name, &copy] {
        assert!(admin.is_v3(file.id).await.unwrap(), "{}", file.name);
    }
    for id in [note.id, folder.id, by_path.parent] {
        assert!(!admin.is_v3(id).await.unwrap());
    }

    let other = signed_up(&server, "guest").await;
    let theirs = other.create_at_path("shared/theirs.thread").await.unwrap();
    assert!(!other.is_v3(theirs.id).await.unwrap());
    other
        .share_file(theirs.parent, "at", ShareMode::Write)
        .await
        .unwrap();
    other.sync().await.unwrap();
    admin.sync().await.unwrap();
    let inside = admin
        .create_file("mine.thread", &theirs.parent, FileType::Document)
        .await
        .unwrap();
    admin.sync().await.unwrap();
    assert!(admin.is_v3(inside.id).await.unwrap());
}

#[tokio::test]
async fn an_imported_thread_keeps_its_contents() {
    let admin = signed_up(&InMemoryServer::in_memory(), "at").await;
    let dir = tempfile_dir();
    let mut buffer = Buffer::default();
    buffer.push(grant("elsewhere", "/notes"));
    std::fs::write(dir.join("old.thread"), buffer.serialize()).unwrap();
    let root = admin.root().await.unwrap().id;
    admin
        .import_files(&[dir.join("old.thread")], root, &|_| {})
        .await
        .unwrap();
    let file = admin.get_by_path("/old.thread").await.unwrap();
    admin.sync().await.unwrap();
    assert!(!admin.is_v3(file.id).await.unwrap());
    assert_eq!(admin.read_document(file.id).await.unwrap(), buffer.serialize());
    let other = second_device(&admin, &admin.client).await;
    assert_eq!(other.read_document(file.id).await.unwrap(), buffer.serialize());
}

fn tempfile_dir() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("lb-thread-v3-{}", Uuid::new_v4()));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn a_turn_and_its_fork_reach_another_device() {
    let server = InMemoryServer::in_memory();
    let laptop = signed_up(&server, "at").await;
    let Some(opts) = options(&laptop) else { return };
    let id = laptop.create_at_path("pair.thread").await.unwrap().id;
    for prompt in ["hello", "again"] {
        let outcome = send(&laptop, id, prompt, &opts, |_| {}, pending()).await;
        assert_eq!(outcome.unwrap(), Outcome::Done);
    }
    let forked = fork(&laptop, id, "laptop").await.unwrap();
    laptop.sync().await.unwrap();
    assert!(laptop.is_v3(forked).await.unwrap());

    let phone = second_device(&laptop, &server).await;
    let there = read(&phone, id).await.unwrap();
    assert_eq!(there.serialize(), read(&laptop, id).await.unwrap().serialize());
    assert_eq!(there.turns().len(), 2);
    assert!(read(&phone, forked).await.unwrap().fork().is_some());
}

/// The replies are read on another device, once the file they embed is gone. It was written over
/// between them.
#[tokio::test]
async fn each_reply_keeps_the_image_it_embedded() {
    let server = InMemoryServer::in_memory();
    let laptop = signed_up(&server, "at").await;
    let Some(opts) = options(&laptop) else { return };
    let thread = laptop.create_at_path("pair.thread").await.unwrap();
    let opts = Options { serve: Link("", Uuid::nil()).serve(), ..opts };
    let dir = tempfile_dir();
    let chart = format!("file://{}/a%20chart.png", dir.display());
    let gone = format!("file://{}/gone.png", dir.display());
    let prompt = format!("![one]({chart}) ![two]({gone}) ![three]({chart})");
    let images = [b"one", b"two"];
    for image in images {
        std::fs::write(dir.join("a chart.png"), image).unwrap();
        let outcome = send(&laptop, thread.id, &prompt, &opts, |_| {}, pending()).await;
        assert_eq!(outcome.unwrap(), Outcome::Done);
    }
    laptop.sync().await.unwrap();
    std::fs::remove_dir_all(dir).unwrap();

    let phone = second_device(&laptop, &server).await;
    let turns = render::turns(&read(&phone, thread.id).await.unwrap());
    assert_eq!(turns.len(), 2);
    for (turn, image) in turns.iter().zip(images) {
        assert!(turn.answer.ends_with(&prompt), "{}", turn.answer);
        // saved once, though embedded twice, and nothing for the one that wasn't there
        let links: Vec<_> = turn.saved_links.iter().collect();
        let [(original, saved)] = links[..] else { panic!("{turn:?}") };
        assert_eq!(*original, chart);
        assert!(saved.starts_with("pair-attachments/a%20chart-"), "{saved}");
        let path = format!("/{}", saved.replace("%20", " "));
        let saved = phone.get_by_path(&path).await.unwrap();
        assert_eq!(phone.read_document(saved.id).await.unwrap(), image);
    }
}

#[tokio::test]
async fn lines_from_two_offline_devices_all_survive() {
    let server = InMemoryServer::in_memory();
    let laptop = signed_up(&server, "at").await;
    let id = laptop.create_at_path("pair.thread").await.unwrap().id;
    laptop.sync().await.unwrap();
    let phone = second_device(&laptop, &server).await;
    for n in 0..5 {
        for (lb, device) in [(&laptop, "laptop"), (&phone, "phone")] {
            let line = grant(device, &format!("/{device}/{n}"));
            lb.append_to_thread(id, &[line]).await.unwrap();
        }
    }
    for lb in [&laptop, &phone, &laptop] {
        lb.sync().await.unwrap();
    }
    let here = read(&laptop, id).await.unwrap();
    assert_eq!(here.lines().count(), 10);
    assert_eq!(here.serialize(), read(&phone, id).await.unwrap().serialize());
}

#[tokio::test]
async fn a_turn_run_during_an_outage_arrives_once_it_ends() {
    let server = InMemoryServer::in_memory();
    let outage = Outage::default();
    let laptop = signed_up(&GatedServer::new(server.clone(), outage.clone()), "at").await;
    let Some(opts) = options(&laptop) else { return };
    let id = laptop.create_at_path("pair.thread").await.unwrap().id;
    laptop.sync().await.unwrap();
    let phone = second_device(&laptop, &server).await;
    outage.set(true);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let hosting = send(&laptop, id, "sleep:20000", &opts, |_| {}, async {
        let _ = stopped.await;
    });
    let watching = async {
        sleep(Duration::from_millis(1500)).await;
        phone.sync().await.unwrap();
        assert!(read(&phone, id).await.unwrap().turns().is_empty());
        outage.set(false);
        timeout(Duration::from_secs(15), async {
            while read(&phone, id).await.unwrap().turns().is_empty() {
                sleep(Duration::from_millis(100)).await;
                phone.sync().await.unwrap();
            }
        })
        .await
        .unwrap();
        let _ = stop.send(());
    };
    let (outcome, ()) = tokio::join!(hosting, watching);
    outcome.unwrap();
}

#[tokio::test]
async fn a_guest_cannot_write_as_the_owner() {
    let server = InMemoryServer::in_memory();
    let owner = signed_up(&server, "at").await;
    let id = owner.create_at_path("pair.thread").await.unwrap().id;
    let real = grant("laptop", "/mine");
    owner
        .append_to_thread(id, std::slice::from_ref(&real))
        .await
        .unwrap();
    owner.sync().await.unwrap();
    let guest = share(&owner, id).await;
    let forged = grant("laptop", "/secret");
    guest
        .append_to_thread(id, std::slice::from_ref(&forged))
        .await
        .unwrap();
    guest.sync().await.unwrap();
    owner.sync().await.unwrap();

    let trusted = read(&owner, id).await.unwrap();
    assert_eq!(trusted.lines().collect::<Vec<_>>(), [&real]);
    let raw = Buffer::new(&owner.read_document(id).await.unwrap());
    assert!(raw.lines().any(|line| *line == forged));
    let seen = read(&guest, id).await.unwrap();
    assert_eq!(seen.lines().count(), 2);
}

#[tokio::test]
async fn a_snapshot_can_extend_a_thread_but_not_rewrite_it() {
    let server = InMemoryServer::in_memory();
    let laptop = signed_up(&server, "at").await;
    let id = laptop.create_at_path("pair.thread").await.unwrap().id;
    let mut buffer = Buffer::default();
    for path in ["/one", "/two", "/three"] {
        buffer.push(grant("laptop", path));
        laptop
            .write_document(id, &buffer.serialize())
            .await
            .unwrap();
        laptop.sync().await.unwrap();
    }
    let phone = second_device(&laptop, &server).await;
    assert_eq!(read(&phone, id).await.unwrap().serialize(), buffer.serialize());
    let text = String::from_utf8(buffer.serialize()).unwrap();
    laptop
        .write_document(id, text.replace("/two", "/2").as_bytes())
        .await
        .unwrap();
    assert!(read(&laptop, id).await.is_err());
    let copy = laptop.duplicate_file(&id).await.unwrap().id;
    assert_eq!(read(&laptop, copy).await.unwrap().lines().count(), 3);
}

#[tokio::test]
async fn a_thread_was_last_modified_when_its_last_line_was_written() {
    let server = InMemoryServer::in_memory();
    let laptop = signed_up(&server, "at").await;
    let older = laptop.create_at_path("older.thread").await.unwrap();
    sleep(Duration::from_millis(20)).await;
    let newer = laptop.create_at_path("newer.thread").await.unwrap();
    assert!(newer.last_modified > older.last_modified);
    laptop.sync().await.unwrap();
    sleep(Duration::from_millis(20)).await;
    laptop
        .append_to_thread(older.id, &[grant("laptop", "/x")])
        .await
        .unwrap();
    laptop.sync().await.unwrap();
    let phone = second_device(&laptop, &server).await;
    for lb in [&laptop, &phone] {
        let mut files = lb.get_children(&older.parent).await.unwrap();
        files.retain(|file| file.name.ends_with(".thread"));
        files.sort_by_key(|file| file.last_modified);
        assert_eq!(files.last().unwrap().id, older.id);
        assert_eq!(files.last().unwrap().last_modified_by, "at");
        let file = lb.get_file_by_id(older.id).await.unwrap();
        assert_eq!(file.last_modified, files.last().unwrap().last_modified);
    }
}
