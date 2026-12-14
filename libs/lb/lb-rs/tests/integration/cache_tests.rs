use std::time::Duration;

use lb_rs::io::docs::AsyncDocs;
use lb_rs::model::file::{File, FileColor, ShareMode};
use lb_rs::model::file_metadata::FileType;
use lb_rs::service::events::{Actor, Event, Receiver};
use rand::rngs::StdRng;
use rand::seq::SliceRandom;
use rand::{Rng, SeedableRng};
use test_utils::lockbook_server_lib::in_process::InMemoryServer;
use test_utils::*;
use uuid::Uuid;

fn sorted(mut files: Vec<File>) -> Vec<File> {
    files.sort_by_key(|file| file.id);
    files
}

async fn assert_cache_matches(core: &Lb) {
    let cached = core.cached_files().expect("cache is loaded");

    let listed = sorted(core.list_metadatas().await.unwrap());
    assert_eq!(sorted(cached.list().cloned().collect()), listed);
    assert_eq!(cached.root(), &core.root().await.unwrap());

    for file in &listed {
        assert_eq!(cached.get(&file.id), Some(file));
        if file.is_folder() {
            assert_eq!(
                sorted(cached.children(&file.id).cloned().collect()),
                sorted(core.get_children(&file.id).await.unwrap()),
                "children of {}",
                file.name
            );
        }
    }

    let attachments = core.list_attachments().await.unwrap();
    for file in &attachments.files {
        assert_eq!(cached.get(&file.id), Some(file));
        assert!(cached.in_attachments(&file.id));
    }
    let expected_all = if core.config.list_attachments {
        listed.len()
    } else {
        listed.len() + attachments.files.len()
    };
    assert_eq!(cached.all().count(), expected_all);
}

fn drain_seq(events: &mut Receiver<Event>) -> Option<u64> {
    let mut seq = None;
    while let Ok(event) = events.try_recv() {
        seq = seq.max(event.seq());
    }
    seq
}

async fn cached_seq_reaches(core: &Lb, seq: u64) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while core.cached_files().unwrap().seq() < seq {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("the cache caught up to the event's seq");
}

#[tokio::test]
async fn nothing_is_cached_until_asked_for() {
    let core = test_core_with_account().await;
    core.create_at_path("doc.md").await.unwrap();
    assert!(core.cached_files().is_none());

    let files = core.files().await.unwrap();
    assert_eq!(files.list().count(), 2);
    assert!(core.cached_files().is_some());
}

#[tokio::test]
async fn each_write_is_cached_before_it_returns() {
    let core = test_core_with_account().await;
    let root = core.root().await.unwrap();
    core.files().await.unwrap();
    let mut events = core.subscribe();

    let folder = core
        .create_file("folder", &root.id, FileType::Folder)
        .await
        .unwrap();
    let cached = core.cached_files().unwrap();
    assert_eq!(cached.get(&folder.id), Some(&folder));
    assert!(cached.children(&root.id).any(|file| file.id == folder.id));
    assert!(matches!(
        events.try_recv().unwrap(),
        Event::MetadataChanged(Actor::User(None), seq) if seq == cached.seq()
    ));

    let doc = core
        .create_file("doc.md", &folder.id, FileType::Document)
        .await
        .unwrap();
    assert_eq!(core.cached_files().unwrap().get(&doc.id), Some(&doc));

    core.write_document(doc.id, b"some words").await.unwrap();
    let cached = core.cached_files().unwrap();
    assert_eq!(cached.get(&doc.id), Some(&core.get_file_by_id(doc.id).await.unwrap()));
    assert!(cached.get(&doc.id).unwrap().size_bytes > doc.size_bytes);
    assert_eq!(drain_seq(&mut events), Some(cached.seq()));

    core.rename_file(&doc.id, "renamed.md").await.unwrap();
    assert_eq!(core.cached_files().unwrap().get(&doc.id).unwrap().name, "renamed.md");

    core.move_file(&doc.id, &root.id).await.unwrap();
    let cached = core.cached_files().unwrap();
    assert_eq!(cached.get(&doc.id).unwrap().parent, root.id);
    assert_eq!(cached.children(&folder.id).count(), 0);

    core.move_file(&doc.id, &folder.id).await.unwrap();
    core.delete(&folder.id).await.unwrap();
    let cached = core.cached_files().unwrap();
    assert!(cached.get(&folder.id).is_none());
    assert!(cached.get(&doc.id).is_none());
    assert_eq!(drain_seq(&mut events), Some(cached.seq()));

    assert_cache_matches(&core).await;
}

#[tokio::test]
async fn color_and_archived_updates_are_cached_before_they_return() {
    let core = Lb::in_memory(test_config(), InMemoryServer::in_memory(), AsyncDocs::in_memory())
        .await
        .unwrap();
    core.create_account("travis", &url(), false).await.unwrap();
    let root = core.root().await.unwrap();
    core.files().await.unwrap();

    let doc = core
        .create_file("doc-testv3.md", &root.id, FileType::Document)
        .await
        .unwrap();
    assert_eq!(core.cached_files().unwrap().get(&doc.id).unwrap().color, None);
    assert!(!core.cached_files().unwrap().get(&doc.id).unwrap().is_archived);

    core.set_file_color(&doc.id, Some(FileColor::Blue))
        .await
        .unwrap();
    assert_eq!(
        core.cached_files().unwrap().get(&doc.id).unwrap().color,
        Some(FileColor::Blue)
    );

    core.set_file_archived(&doc.id, true).await.unwrap();
    assert!(core.cached_files().unwrap().get(&doc.id).unwrap().is_archived);

    assert_cache_matches(&core).await;
}

#[tokio::test]
async fn random_writes_keep_the_cache_equal_to_lb() {
    for seed in 0..4 {
        for list_attachments in [false, true] {
            let mut config = test_config();
            config.list_attachments = list_attachments;
            let core = creating_attachments(test_core_with(config).await);
            core.create_account(&random_name(), &url(), false)
                .await
                .unwrap();
            random_writes(&core, seed).await;
        }
    }
}

async fn random_writes(core: &Lb, seed: u64) {
    let mut rng = StdRng::seed_from_u64(seed);
    core.files().await.unwrap();
    let mut last_seq = 0;

    for step in 0..120 {
        let all: Vec<File> = core.cached_files().unwrap().all().cloned().collect();
        let folders: Vec<&File> = all.iter().filter(|file| file.is_folder()).collect();
        let docs: Vec<&File> = all.iter().filter(|file| file.is_document()).collect();
        let others: Vec<&File> = all.iter().filter(|file| !file.is_root()).collect();
        let folder = folders.choose(&mut rng).unwrap().id;
        let name = format!("f{step}-{}", rng.gen_range(0..4));

        let _ = match rng.gen_range(0..8) {
            0 => core
                .create_file(&format!("{name}.md"), &folder, FileType::Document)
                .await
                .map(drop),
            1 => core
                .create_file(&name, &folder, FileType::Folder)
                .await
                .map(drop),
            2 => match others.choose(&mut rng) {
                Some(file) => core.rename_file(&file.id, &name).await,
                None => Ok(()),
            },
            3 => match others.choose(&mut rng) {
                Some(file) => core.move_file(&file.id, &folder).await,
                None => Ok(()),
            },
            4 if rng.gen_bool(0.3) => match others.choose(&mut rng) {
                Some(file) => core.delete(&file.id).await,
                None => Ok(()),
            },
            5 => match docs.choose(&mut rng) {
                Some(doc) => {
                    let len = rng.gen_range(0..2000);
                    core.write_document(doc.id, &vec![b'a'; len]).await
                }
                None => Ok(()),
            },
            6 => match docs.choose(&mut rng) {
                Some(doc) => core.create_attachments_folder(&doc.id).await.map(drop),
                None => Ok(()),
            },
            _ => core
                .create_at_path(&format!("p{step}/{name}.md"))
                .await
                .map(drop),
        };

        let seq = core.cached_files().unwrap().seq();
        assert!(seq >= last_seq, "seed {seed} step {step}: seq went from {last_seq} to {seq}");
        last_seq = seq;
        assert_cache_matches(core).await;
    }
}

#[tokio::test]
async fn a_write_after_an_uncached_sync_still_reads_its_own_write() {
    let a = test_core_with_account().await;
    let b = test_core_from(&a).await;
    let root = b.root().await.unwrap();
    b.files().await.unwrap();

    for name in ["one.md", "two.md", "three/"] {
        a.create_at_path(name).await.unwrap();
    }
    a.sync().await.unwrap();
    b.sync().await.unwrap();

    let mine = b
        .create_file("mine.md", &root.id, FileType::Document)
        .await
        .unwrap();
    let cached = b.cached_files().unwrap();
    assert_eq!(cached.get(&mine.id), Some(&mine));
    assert_eq!(cached.list().count(), 5);
    assert_cache_matches(&b).await;
}

#[tokio::test]
async fn sync_reaches_the_cache_through_its_events() {
    let a = test_core_with_account().await;
    let b = test_core_from(&a).await;
    b.files().await.unwrap();
    let mut events = b.subscribe();

    let doc = a.create_at_path("folder/doc.md").await.unwrap();
    a.write_document(doc.id, b"from a").await.unwrap();
    a.sync().await.unwrap();
    b.sync().await.unwrap();

    let seq = drain_seq(&mut events).expect("sync announced its changes");
    cached_seq_reaches(&b, seq).await;
    assert_cache_matches(&b).await;
    assert_eq!(b.cached_files().unwrap().get(&doc.id).unwrap().name, "doc.md");
}

#[tokio::test]
async fn shares_and_links_are_cached_as_lb_lists_them() {
    let a = test_core_with_account().await;
    let b = test_core_with_account().await;
    let b_name = b.get_account().unwrap().username.clone();
    b.files().await.unwrap();

    let folder = a.create_at_path("shared/").await.unwrap();
    let inner = a.create_at_path("shared/inner/doc.md").await.unwrap();
    a.share_file(folder.id, &b_name, ShareMode::Write)
        .await
        .unwrap();
    a.sync().await.unwrap();
    b.sync().await.unwrap();

    let seq = b.files().await.unwrap().seq();
    assert!(b.cached_files().unwrap().get(&folder.id).is_none());

    b.create_at_path("mine/").await.unwrap();
    b.create_link_at_path("mine/link", folder.id).await.unwrap();
    let cached = b.cached_files().unwrap();
    assert!(cached.seq() > seq);
    assert!(cached.get(&folder.id).is_some());
    assert!(cached.get(&inner.id).is_some());
    assert_cache_matches(&b).await;

    b.rename_file(&folder.id, "renamed").await.unwrap();
    assert_eq!(b.cached_files().unwrap().get(&folder.id).unwrap().name, "renamed");
    assert_cache_matches(&b).await;

    let mine = b.get_by_path("mine").await.unwrap();
    b.delete(&mine.id).await.unwrap();
    assert!(b.cached_files().unwrap().get(&inner.id).is_none());
    assert_cache_matches(&b).await;
}

#[tokio::test]
async fn concurrent_writers_never_move_the_cache_backwards() {
    let core = test_core_with_account().await;
    let root = core.root().await.unwrap();
    core.files().await.unwrap();

    let watcher = {
        let core = core.clone();
        tokio::spawn(async move {
            let mut last = 0;
            for _ in 0..2000 {
                let seq = core.cached_files().unwrap().seq();
                assert!(seq >= last, "seq went from {last} to {seq}");
                last = seq;
                tokio::task::yield_now().await;
            }
        })
    };

    let writers: Vec<_> = (0..8)
        .map(|writer| {
            let core = core.clone();
            tokio::spawn(async move {
                let mut created = Vec::new();
                for n in 0..10 {
                    let file = core
                        .create_file(&format!("{writer}-{n}.md"), &root.id, FileType::Document)
                        .await
                        .unwrap();
                    assert_eq!(core.cached_files().unwrap().get(&file.id), Some(&file));
                    if n % 3 == 0 {
                        let _ = core.files().await.unwrap();
                    }
                    created.push(file.id);
                }
                created
            })
        })
        .collect();

    let mut created: Vec<Uuid> = Vec::new();
    for writer in writers {
        created.extend(writer.await.unwrap());
    }
    watcher.await.unwrap();

    let cached = core.cached_files().unwrap();
    assert!(created.iter().all(|id| cached.get(id).is_some()));
    assert_cache_matches(&core).await;
}
