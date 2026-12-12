use std::sync::Arc;
use std::time::Duration;

use lb_rs::Uuid;
use lb_rs::io::documents::diff::DiffOp;
use lb_rs::io::server::Server;
use lb_rs::model::file::ShareMode;
use lb_rs::model::file_metadata::FileType;
use lb_rs::service::live_doc::{LiveDoc, LiveEvent};
use test_utils::*;
use tokio::time::sleep;

struct Editor {
    doc: LiveDoc,
    content: Vec<u8>,
    loaded: bool,
    rejected: usize,
}

impl Editor {
    async fn open<S: Server>(lb: &lb_rs::Lb<S>, id: Uuid) -> Self {
        let doc = lb.open_live_doc(id, Arc::new(|| {})).await.unwrap();
        let mut editor = Self { doc, content: vec![], loaded: false, rejected: 0 };
        assert!(editor.comes_to(|e| e.loaded).await);
        editor
    }

    fn poll(&mut self) {
        for event in self.doc.poll() {
            match event {
                LiveEvent::Changed(_, content) => {
                    self.content = content;
                    self.loaded = true;
                }
                LiveEvent::Rejected => self.rejected += 1,
                _ => {}
            }
        }
    }

    fn insert(&mut self, at: usize, text: &str) {
        self.doc
            .commit(vec![DiffOp::Insert { at, bytes: text.into() }]);
        self.content.splice(at..at, text.bytes());
    }

    fn peer_names(&self) -> Vec<&str> {
        self.doc
            .peers()
            .iter()
            .map(|peer| peer.name.as_str())
            .collect()
    }

    async fn comes_to(&mut self, done: impl Fn(&Self) -> bool) -> bool {
        for _ in 0..500 {
            self.poll();
            if done(self) {
                return true;
            }
            sleep(Duration::from_millis(10)).await;
        }
        false
    }
}

async fn new_doc<S: Server>(lb: &lb_rs::Lb<S>) -> Uuid {
    let root = lb.root().await.unwrap();
    let name = format!("{}.md", random_name());
    let id = lb
        .create_file(&name, &root.id, FileType::Document)
        .await
        .unwrap()
        .id;
    lb.sync().await.unwrap();
    id
}

async fn shared_doc() -> (Lb, Lb, Uuid) {
    let owner = test_core_with_account().await;
    let sharee = test_core_with_account().await;
    let id = new_doc(&owner).await;
    let username = &sharee.get_account().unwrap().username;
    owner
        .share_file(id, username, ShareMode::Write)
        .await
        .unwrap();
    owner.sync().await.unwrap();
    sharee.sync().await.unwrap();
    (owner, sharee, id)
}

#[tokio::test]
async fn live_docs_on_two_accounts_converge() {
    let (owner, sharee, id) = shared_doc().await;
    let mut ours = Editor::open(&owner, id).await;
    let mut theirs = Editor::open(&sharee, id).await;

    ours.insert(0, "hello");
    assert!(theirs.comes_to(|e| e.content == b"hello").await);
    assert!(ours.comes_to(|e| !e.doc.committing()).await);

    theirs.insert(5, " world");
    assert!(ours.comes_to(|e| e.content == b"hello world").await);
    assert!(ours.comes_to(|e| e.doc.status().synced).await);
    assert!(theirs.comes_to(|e| e.doc.status().synced).await);

    assert_eq!(owner.read_doc_v3(id).await.unwrap().1, b"hello world");
    assert_eq!(sharee.read_doc_v3(id).await.unwrap().1, b"hello world");
}

#[tokio::test]
async fn edits_made_at_once_merge() {
    let (owner, sharee, id) = shared_doc().await;
    let mut ours = Editor::open(&owner, id).await;
    let mut theirs = Editor::open(&sharee, id).await;
    ours.insert(0, "one\n\ntwo\n\nthree\n");
    assert!(
        theirs
            .comes_to(|e| e.content == b"one\n\ntwo\n\nthree\n")
            .await
    );
    assert!(ours.comes_to(|e| e.doc.status().synced).await);

    ours.insert(3, " apple");
    theirs.insert(15, " cherry");

    let merged = b"one apple\n\ntwo\n\nthree cherry\n";
    assert!(ours.comes_to(|e| e.content == merged).await);
    assert!(theirs.comes_to(|e| e.content == merged).await);
}

#[tokio::test]
async fn live_docs_see_who_else_is_there() {
    let (owner, sharee, id) = shared_doc().await;
    let owner_name = owner.get_account().unwrap().username.clone();
    let sharee_name = sharee.get_account().unwrap().username.clone();

    let mut ours = Editor::open(&owner, id).await;
    assert!(ours.comes_to(|e| e.doc.status().connected).await);
    assert!(ours.doc.peers().is_empty());

    let mut theirs = Editor::open(&sharee, id).await;
    assert!(
        ours.comes_to(|e| e.peer_names() == [sharee_name.as_str()])
            .await
    );
    assert!(
        theirs
            .comes_to(|e| e.peer_names() == [owner_name.as_str()])
            .await
    );

    theirs.doc.signal(b"caret at 4".to_vec());
    let signalled = |e: &Editor| {
        e.doc
            .peers()
            .first()
            .and_then(|peer| peer.signal.as_deref())
            == Some(&b"caret at 4"[..])
    };
    assert!(ours.comes_to(signalled).await);

    drop(theirs);
    assert!(ours.comes_to(|e| e.doc.peers().is_empty()).await);
}

#[tokio::test]
async fn a_commit_on_an_old_version_is_rejected() {
    let lb = test_core_with_account().await;
    let id = new_doc(&lb).await;
    let mut first = Editor::open(&lb, id).await;
    let mut second = Editor::open(&lb, id).await;

    first.insert(0, "one");
    assert!(first.comes_to(|e| !e.doc.committing()).await);

    second
        .doc
        .commit(vec![DiffOp::Insert { at: 0, bytes: b"two".to_vec() }]);
    assert!(
        second
            .comes_to(|e| e.rejected == 1 && e.content == b"one")
            .await
    );

    second.insert(3, " two");
    assert!(first.comes_to(|e| e.content == b"one two").await);
}

#[tokio::test]
async fn the_network_client_follows_a_live_doc() {
    if without_server() {
        return;
    }
    let lb = http::test_core_with_account().await;
    let name = lb.get_account().unwrap().username.clone();
    let id = new_doc(&lb).await;
    let mut first = Editor::open(&lb, id).await;
    let mut second = Editor::open(&lb, id).await;

    assert!(first.comes_to(|e| e.peer_names() == [name.as_str()]).await);
    first.insert(0, "over http");
    assert!(second.comes_to(|e| e.content == b"over http").await);

    second.doc.signal(b"caret".to_vec());
    let signalled = |e: &Editor| {
        e.doc
            .peers()
            .first()
            .and_then(|peer| peer.signal.as_deref())
            == Some(&b"caret"[..])
    };
    assert!(first.comes_to(signalled).await);

    drop(second);
    assert!(first.comes_to(|e| e.doc.peers().is_empty()).await);
}
