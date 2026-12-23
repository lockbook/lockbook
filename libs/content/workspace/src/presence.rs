use std::collections::HashMap;
use std::sync::Arc;

use egui::{Color32, Context};
use lb_rs::Uuid;
use lb_rs::model::file_metadata::Owner;
use lb_rs::model::text::offset_types::{Byte, Grapheme};
use lb_rs::service::presence::Presence;

use crate::file_cache::FilesExt;
use crate::tab::{ContentState, Destination};
use crate::theme::palette_v2::ThemeExt;
use crate::workspace::Workspace;

#[derive(Default)]
pub(crate) struct Live {
    foreground: Option<Uuid>,
    active: Option<Uuid>,
    selection: Option<(usize, usize)>,
    activity: Arc<HashMap<Uuid, Vec<Owner>>>,
    generation: u64,
    labels: HashMap<Uuid, String>,
    labels_sent: bool,
}

pub(crate) struct PeerCursor {
    pub name: String,
    pub color: Color32,
    pub selection: (Grapheme, Grapheme),
}

impl Workspace {
    pub fn active_users(&self, id: Uuid) -> Option<&str> {
        self.live.labels.get(&id).map(String::as_str)
    }

    pub fn take_activity(&mut self) -> Option<&HashMap<Uuid, String>> {
        (!std::mem::replace(&mut self.live.labels_sent, true)).then_some(&self.live.labels)
    }

    pub fn clear_presence(&mut self) {
        self.live.foreground = None;
        self.live.selection = None;
        if self.live.active.take().is_some() {
            let _ = self.core.set_active_document(None);
        }
    }

    pub(crate) fn update_presence(&mut self) {
        let focused = self.ctx.input(|i| i.focused);
        let foreground = self.current_tab().and_then(|tab| match tab.destination {
            Destination::File(id) if focused && matches!(tab.content, ContentState::Open(_)) => {
                Some(id)
            }
            _ => None,
        });
        if foreground != self.live.foreground {
            self.live.foreground = foreground;
            self.live.active = foreground.filter(|&id| self.core.is_v3(id).unwrap_or(false));
            self.live.selection = None;
            if let Err(err) = self.core.set_active_document(self.live.active) {
                tracing::warn!("could not set active document: {err:?}");
                self.clear_presence();
            }
        }

        let view = self.core.presence();
        let me = Owner(self.account.public_key());
        let files = self.files.read().unwrap();
        if self.live.generation != files.generation
            || !Arc::ptr_eq(&self.live.activity, &view.activity)
        {
            self.live.generation = files.generation;
            self.live.activity = view.activity.clone();
            let labels = activity_labels(&*files, &view, me);
            if self.live.labels != labels {
                self.live.labels = labels;
                self.live.labels_sent = false;
                self.ctx.request_repaint();
            }
        }
        drop(files);

        let active = self.live.active;
        let ctx = self.ctx.clone();
        if let Some(editor) = self.current_tab_markdown_mut() {
            editor.peers.clear();
            if active.is_some() && view.active_doc == active {
                let text = &editor.edit.renderer.buffer.current;
                let at = |byte: usize| {
                    text.segs
                        .byte_to_char_floor(Byte(byte.min(text.text.len())))
                };
                for (&owner, bytes) in view.cursors.iter() {
                    if owner == me {
                        continue;
                    }
                    let Ok((anchor, head)) = serde_json::from_slice::<(usize, usize)>(bytes) else {
                        continue;
                    };
                    editor.peers.push(PeerCursor {
                        name: name(&view, owner),
                        color: color(&ctx, owner),
                        selection: (at(anchor), at(head)),
                    });
                }
            }
        }
    }

    pub(crate) fn publish_cursor(&mut self) {
        let Some(doc) = self.live.active else { return };
        if self.current_tab_id() != Some(doc) {
            return;
        }
        let Some(md) = self.current_tab_markdown() else { return };
        let text = &md.edit.renderer.buffer.current;
        let (anchor, head) = text.segs.range_to_byte(text.selection);
        let selection = (anchor.0, head.0);
        if self.live.selection != Some(selection) {
            self.live.selection = Some(selection);
            if let Ok(bytes) = serde_json::to_vec(&selection) {
                self.core.publish_cursor(doc, bytes);
            }
        }
    }
}

fn name(view: &Presence, owner: Owner) -> String {
    view.names.get(&owner).cloned().unwrap_or_else(|| {
        owner.0.serialize_compressed()[1..5]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    })
}

fn color(ctx: &Context, owner: Owner) -> Color32 {
    let fg = ctx.get_lb_theme().fg();
    let palette = [fg.magenta, fg.green, fg.cyan, fg.red, fg.yellow];
    palette[owner.0.serialize_compressed()[1] as usize % palette.len()]
}

fn activity_labels(files: &impl FilesExt, view: &Presence, me: Owner) -> HashMap<Uuid, String> {
    let mut labels = HashMap::<Uuid, Vec<String>>::new();
    for (&doc, accounts) in view.activity.iter() {
        if files.get_by_id(doc).is_none() {
            continue;
        }
        let names: Vec<_> = accounts
            .iter()
            .filter(|&&o| o != me)
            .map(|&o| name(view, o))
            .collect();
        if names.is_empty() {
            continue;
        }
        for id in std::iter::once(doc).chain(files.ancestors(doc)) {
            labels.entry(id).or_default().extend_from_slice(&names);
        }
    }
    labels
        .into_iter()
        .map(|(id, mut names)| {
            names.sort_unstable();
            names.dedup();
            (id, names.join(", "))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_utils::files::{at, cache, tree};
    use lb_rs::model::account::Account;

    #[test]
    fn switching_tabs_stops_cursors_and_keeps_tree_activity() {
        use crate::test_utils::ws::TestWs;
        use ::test_utils::{create_v3_document, random_name, test_config, url, without_server};
        use lb_rs::blocking::Lb;
        use lb_rs::model::file::ShareMode;
        use std::time::{Duration, Instant};

        if without_server() {
            return;
        }
        let client = || {
            let lb = Lb::in_memory(test_config(), Default::default()).unwrap();
            lb.create_account(&random_name(), &url(), false).unwrap();
            lb
        };
        let (alice, bob) = (client(), client());
        let rt = tokio::runtime::Runtime::new().unwrap();
        let doc = rt.block_on(create_v3_document(alice.async_lb()));
        alice.write_document(doc, "a🦀b".as_bytes()).unwrap();
        alice
            .share_file(doc, &bob.get_account().unwrap().username, ShareMode::Read)
            .unwrap();
        alice.sync().unwrap();
        bob.sync().unwrap();
        bob.create_link_at_path("/shared.md", doc).unwrap();
        bob.sync().unwrap();

        let (mut a, mut b) = (TestWs::on(&alice), TestWs::on(&bob));
        assert!(b.ws.take_activity().unwrap().is_empty());
        assert!(b.ws.take_activity().is_none());
        let private = b.doc("private.md", "mine");
        for t in [&mut a, &mut b] {
            t.ws.open_file(doc, true, true);
            t.settle();
        }
        let range = (Grapheme(1), Grapheme(2));
        a.ws.current_tab_markdown_mut()
            .unwrap()
            .edit
            .renderer
            .buffer
            .current
            .selection = range;
        let start = Instant::now();
        loop {
            a.frame();
            b.frame();
            let peers = &b.ws.current_tab_markdown().unwrap().peers;
            if peers.len() == 1 && peers[0].selection == range && a.ws.active_users(doc).is_some() {
                assert_eq!(
                    a.ws.active_users(doc),
                    Some(bob.get_account().unwrap().username.as_str())
                );
                assert_eq!(peers[0].name, alice.get_account().unwrap().username);
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        b.ws.open_file(private, true, true);
        b.settle();
        let name = alice.get_account().unwrap().username.as_str();
        let start = Instant::now();
        loop {
            a.frame();
            if bob.presence().active_doc.is_none() && a.ws.active_users(doc).is_none() {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(10));
        }
        b.frame();
        assert!(bob.presence().cursors.is_empty());
        assert_eq!(b.ws.take_activity().unwrap()[&doc], name);
        assert!(b.ws.take_activity().is_none());
        assert_eq!(b.ws.active_users(doc), Some(name));
        assert_eq!(b.ws.active_users(bob.get_root().unwrap().id), Some(name));
    }

    #[test]
    fn folders_deduplicate_people_across_documents_and_ignore_invisible_files() {
        let files = cache(tree("me", &["team/a.md", "team/notes/b.md", "empty/"]));
        let a = at(&files, "/team/a.md");
        let b = at(&files, "/team/notes/b.md");
        let owner = |name: &str| Owner(Account::new(name.into(), String::new()).public_key());
        let (me, alice, bob) = (owner("me"), owner("alice"), owner("bob"));
        let view = Presence {
            names: Arc::new(HashMap::from([(alice, "alice".into()), (bob, "bob".into())])),
            activity: Arc::new(HashMap::from([
                (a, vec![me, alice]),
                (b, vec![bob, alice]),
                (Uuid::nil(), vec![bob]),
            ])),
            ..Default::default()
        };
        let labels = activity_labels(&files, &view, me);
        assert_eq!(labels[&a], "alice");
        assert_eq!(labels[&b], "alice, bob");
        assert_eq!(labels[&at(&files, "/team")], "alice, bob");
        assert_eq!(labels[&at(&files, "/team/notes")], "alice, bob");
        assert!(!labels.contains_key(&at(&files, "/empty")));
        assert!(!labels.contains_key(&Uuid::nil()));
    }
}
