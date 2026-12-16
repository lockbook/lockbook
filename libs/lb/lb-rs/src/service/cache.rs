use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock, RwLockReadGuard, RwLockWriteGuard};

use db_rs::views::hashmap::DbHashMap;
use uuid::Uuid;

use crate::Lb;
use crate::io::{CoreV5, Seq};
use crate::model::errors::{LbErrKind, LbResult};
use crate::model::file::File;
use crate::model::file_like::FileLike;
use crate::model::file_metadata::{FileType, Owner};
use crate::model::lazy::LazyTree;
use crate::model::signed_meta::SignedMeta;
use crate::model::tree_like::TreeLike;
use crate::service::keychain::Keychain;

#[derive(Clone, Default)]
pub struct Cache {
    files: Arc<RwLock<Option<Arc<Files>>>>,
    list_attachments: bool,
}

#[derive(Debug)]
pub struct Files {
    seq: AtomicU64,
    root: Uuid,
    entries: HashMap<Uuid, Entry>,
    children: HashMap<Uuid, HashSet<Uuid>>,
    attached: HashMap<Uuid, HashSet<Uuid>>,
    list_attachments: bool,
}

#[derive(Debug, Clone)]
struct Entry {
    file: File,
    in_attachments: bool,
    attachment_of: Option<Uuid>,
}

#[derive(Debug, Default)]
pub(crate) struct Recheck {
    files: Vec<Uuid>,
    trees: Vec<Uuid>,
    all: bool,
}

impl Recheck {
    pub(crate) fn file(&mut self, id: Uuid) {
        self.files.push(id);
    }

    pub(crate) fn tree(&mut self, id: Uuid) {
        self.trees.push(id);
    }

    pub(crate) fn all(&mut self) {
        self.all = true;
    }

    fn is_empty(&self) -> bool {
        !self.all && self.files.is_empty() && self.trees.is_empty()
    }
}

impl Cache {
    pub(crate) fn new(list_attachments: bool) -> Self {
        Self { files: Default::default(), list_attachments }
    }

    pub fn current(&self) -> Option<Arc<Files>> {
        self.read().clone()
    }

    fn read(&self) -> RwLockReadGuard<'_, Option<Arc<Files>>> {
        self.files.read().unwrap_or_else(PoisonError::into_inner)
    }

    fn write(&self) -> RwLockWriteGuard<'_, Option<Arc<Files>>> {
        self.files.write().unwrap_or_else(PoisonError::into_inner)
    }

    fn fresh(&self, db: &CoreV5, seq: Seq) -> Option<Arc<Files>> {
        let current = self.current()?;
        if current.seq() < db.files_seq() {
            return None;
        }
        current.seq.fetch_max(seq, Ordering::AcqRel);
        Some(current)
    }

    fn install(&self, files: Files) -> Arc<Files> {
        let mut slot = self.write();
        if let Some(current) = slot.as_ref() {
            if current.seq() >= files.seq() {
                return current.clone();
            }
        }
        let files = Arc::new(files);
        *slot = Some(files.clone());
        files
    }

    pub(crate) fn after_commit(
        &self, db: &CoreV5, keychain: &Keychain, base_files_seq: Seq, seq: Seq, recheck: Recheck,
    ) {
        if recheck.is_empty() {
            return;
        }
        let mut slot = self.write();
        let Some(current) = slot.as_mut() else {
            return;
        };
        if current.seq() >= seq {
            return;
        }
        if !recheck.all && current.seq() >= base_files_seq {
            let files = Arc::make_mut(current);
            let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
            match files.apply(&mut tree, keychain, &db.pub_key_lookup, &recheck) {
                Ok(()) => {
                    *files.seq.get_mut() = seq;
                    return;
                }
                Err(err) => error!(?err, "could not update cached files, rebuilding"),
            }
        }
        match Files::build(db, keychain, seq, self.list_attachments) {
            Ok(files) => *slot = Some(Arc::new(files)),
            Err(err) => {
                error!(?err, "could not rebuild cached files, dropping them");
                *slot = None;
            }
        }
    }
}

impl Clone for Files {
    fn clone(&self) -> Self {
        Self {
            seq: AtomicU64::new(self.seq()),
            root: self.root,
            entries: self.entries.clone(),
            children: self.children.clone(),
            attached: self.attached.clone(),
            list_attachments: self.list_attachments,
        }
    }
}

impl Files {
    pub fn seq(&self) -> Seq {
        self.seq.load(Ordering::Acquire)
    }

    pub fn root(&self) -> &File {
        &self.entries[&self.root].file
    }

    pub fn get(&self, id: &Uuid) -> Option<&File> {
        self.entries.get(id).map(|entry| &entry.file)
    }

    pub fn in_attachments(&self, id: &Uuid) -> bool {
        self.entries
            .get(id)
            .is_some_and(|entry| entry.in_attachments)
    }

    pub fn children(&self, id: &Uuid) -> impl Iterator<Item = &File> {
        self.children
            .get(id)
            .into_iter()
            .flatten()
            .filter_map(|child| self.entries.get(child))
            .filter(|entry| self.listed(entry))
            .map(|entry| &entry.file)
    }

    pub fn list(&self) -> impl Iterator<Item = &File> {
        self.entries
            .values()
            .filter(|entry| self.listed(entry))
            .map(|entry| &entry.file)
    }

    pub fn all(&self) -> impl Iterator<Item = &File> {
        self.entries.values().map(|entry| &entry.file)
    }

    fn listed(&self, entry: &Entry) -> bool {
        self.list_attachments || !entry.in_attachments
    }

    fn build(db: &CoreV5, keychain: &Keychain, seq: Seq, list_attachments: bool) -> LbResult<Self> {
        let root = *db.root.as_ref().ok_or(LbErrKind::RootNonexistent)?;
        let mut files = Self {
            seq: AtomicU64::new(seq),
            root,
            entries: HashMap::new(),
            children: HashMap::new(),
            attached: HashMap::new(),
            list_attachments,
        };
        let mut tree = (&db.base_metadata).to_staged(&db.local_metadata).to_lazy();
        for id in tree.ids() {
            files.recheck_file(&mut tree, keychain, &db.pub_key_lookup, id)?;
        }
        if !files.entries.contains_key(&root) {
            return Err(LbErrKind::RootNonexistent.into());
        }
        Ok(files)
    }

    fn apply<T: TreeLike<F = SignedMeta>>(
        &mut self, tree: &mut LazyTree<T>, keychain: &Keychain,
        pub_keys: &DbHashMap<Owner, String>, recheck: &Recheck,
    ) -> LbResult<()> {
        let mut files = recheck.files.clone();
        let mut trees = recheck.trees.clone();
        for ids in [&mut files, &mut trees] {
            let targets: Vec<Uuid> = ids
                .iter()
                .filter_map(|id| match tree.maybe_find(id)?.file_type() {
                    FileType::Link { target } => Some(target),
                    _ => None,
                })
                .collect();
            ids.extend(targets);
        }

        let mut rechecked: HashSet<Uuid> = files.iter().chain(&trees).copied().collect();
        let mut descendants = HashSet::new();
        let mut covered = HashSet::new();
        while let Some(id) = trees.pop() {
            if !covered.insert(id) {
                continue;
            }
            let under = self.descendants(&id);
            for member in std::iter::once(id).chain(under.iter().copied()) {
                for folder in self.attached.get(&member).into_iter().flatten() {
                    rechecked.insert(*folder);
                    trees.push(*folder);
                }
            }
            descendants.extend(under);
        }
        descendants.retain(|id| !rechecked.contains(id));

        for id in rechecked {
            self.recheck_file(tree, keychain, pub_keys, id)?;
        }
        for id in descendants {
            self.recheck_descendant(tree, keychain, pub_keys, id)?;
        }
        Ok(())
    }

    fn recheck_file<T: TreeLike<F = SignedMeta>>(
        &mut self, tree: &mut LazyTree<T>, keychain: &Keychain,
        pub_keys: &DbHashMap<Owner, String>, id: Uuid,
    ) -> LbResult<()> {
        if tree.maybe_find(&id).is_none() || tree.is_invisible_id(id)? {
            self.remove(&id);
            return Ok(());
        }
        let file = tree.decrypt(keychain, &id, pub_keys)?;
        let in_attachments = tree.in_attachments(&id)?;
        let attachment_of = tree.find(&id)?.attachment_of().map(|of| of.id);
        self.insert(Entry { file, in_attachments, attachment_of });
        Ok(())
    }

    fn recheck_descendant<T: TreeLike<F = SignedMeta>>(
        &mut self, tree: &mut LazyTree<T>, keychain: &Keychain,
        pub_keys: &DbHashMap<Owner, String>, id: Uuid,
    ) -> LbResult<()> {
        if tree.maybe_find(&id).is_none() || tree.is_invisible_id(id)? {
            self.remove(&id);
            return Ok(());
        }
        let parent = tree.parent_using_links(&id)?;
        let in_attachments = tree.in_attachments(&id)?;
        match self.entries.get_mut(&id) {
            Some(entry) if entry.file.parent == parent => {
                entry.in_attachments = in_attachments;
                Ok(())
            }
            _ => self.recheck_file(tree, keychain, pub_keys, id),
        }
    }

    fn descendants(&self, id: &Uuid) -> Vec<Uuid> {
        let mut found = Vec::new();
        let mut seen = HashSet::from([*id]);
        let mut next = vec![*id];
        while let Some(id) = next.pop() {
            for child in self.children.get(&id).into_iter().flatten() {
                if seen.insert(*child) {
                    found.push(*child);
                    next.push(*child);
                }
            }
        }
        found
    }

    fn insert(&mut self, entry: Entry) {
        let id = entry.file.id;
        self.remove(&id);
        if entry.file.parent != id {
            self.children
                .entry(entry.file.parent)
                .or_default()
                .insert(id);
        }
        if let Some(note) = entry.attachment_of {
            self.attached.entry(note).or_default().insert(id);
        }
        self.entries.insert(id, entry);
    }

    fn remove(&mut self, id: &Uuid) {
        let Some(previous) = self.entries.remove(id) else {
            return;
        };
        unlink(&mut self.children, &previous.file.parent, id);
        if let Some(note) = previous.attachment_of {
            unlink(&mut self.attached, &note, id);
        }
    }
}

fn unlink(index: &mut HashMap<Uuid, HashSet<Uuid>>, key: &Uuid, id: &Uuid) {
    if let Some(ids) = index.get_mut(key) {
        ids.remove(id);
        if ids.is_empty() {
            index.remove(key);
        }
    }
}

impl<S, D> Lb<S, D> {
    pub async fn files(&self) -> LbResult<Arc<Files>> {
        let tx = self.ro_tx().await;
        let db = tx.db();
        if let Some(files) = self.cache.fresh(db, tx.seq()) {
            return Ok(files);
        }
        let files = Files::build(db, &self.keychain, tx.seq(), self.cache.list_attachments)?;
        Ok(self.cache.install(files))
    }

    pub fn cached_files(&self) -> Option<Arc<Files>> {
        self.cache.current()
    }

    pub(crate) async fn refresh_cache(&self) -> LbResult<()> {
        if self.cache.current().is_some() {
            self.files().await?;
        }
        Ok(())
    }
}

#[cfg(not(target_family = "wasm"))]
mod refresher {
    use tokio::sync::broadcast::error::RecvError;

    use crate::Lb;
    use crate::io::docs::LocalDocuments;
    use crate::io::server::Server;
    use crate::model::errors::Unexpected;

    impl<S: Server, D: LocalDocuments> Lb<S, D> {
        pub(crate) fn setup_cache(&self) {
            let mut events = self.subscribe();
            let bg = self.clone();
            tokio::spawn(async move {
                loop {
                    match events.recv().await {
                        Ok(event) => {
                            let Some(seq) = event.seq() else { continue };
                            if bg.cached_files().is_none_or(|files| files.seq() >= seq) {
                                continue;
                            }
                        }
                        Err(RecvError::Lagged(_)) => {}
                        Err(RecvError::Closed) => return,
                    }
                    bg.refresh_cache().await.log_and_ignore();
                }
            });
        }
    }
}
