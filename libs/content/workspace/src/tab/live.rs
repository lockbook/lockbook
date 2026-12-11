use std::collections::{HashMap, HashSet};

use egui::{Align2, Color32, FontId, Rect, Sense, Stroke, Ui, pos2, vec2};
use lb_rs::Uuid;
use lb_rs::model::text::buffer::Snapshot;
use lb_rs::model::text::offset_types::{Byte, Grapheme};
use lb_rs::service::live_doc::{LiveDoc, LiveEvent, Peer};
use serde::{Deserialize, Serialize};
use web_time::{Duration, Instant};

use crate::tab::{ContentState, Tab, TabContent, TabSaveContent};
use crate::theme::palette_v2::ThemeExt as _;

const COMMIT_SPACING: Duration = Duration::from_millis(150);
const AVATAR: f32 = 24.0;
const AVATAR_STEP: f32 = 18.0;
const STATUS: f32 = 26.0;
pub const CONTROLS_HEIGHT: f32 = 56.0;

pub struct Live {
    pub doc: LiveDoc,
    ready: bool,
    in_flight: Option<(Instant, Option<TabSaveContent>)>,
    last_commit: Option<Instant>,
    signalled: Option<Signal>,
    moved: HashMap<Uuid, (Option<Vec<u8>>, Instant)>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Signal {
    pub selection: Option<(usize, usize)>,
}

#[derive(Clone, Debug)]
pub struct PeerCursor {
    pub name: String,
    pub color: Color32,
    pub selection: (Grapheme, Grapheme),
    pub moved: Instant,
}

#[derive(Default)]
pub struct Driven {
    pub changed: bool,
    pub wait: Option<Duration>,
}

impl Live {
    pub fn new(doc: LiveDoc) -> Self {
        Self {
            doc,
            ready: false,
            in_flight: None,
            last_commit: None,
            signalled: None,
            moved: HashMap::new(),
        }
    }

    fn note_moves(&mut self) {
        let now = Instant::now();
        let mut moved = HashMap::new();
        for peer in self.doc.peers() {
            let at = match self.moved.get(&peer.device) {
                Some((signal, at)) if *signal == peer.signal => *at,
                _ => now,
            };
            moved.insert(peer.device, (peer.signal.clone(), at));
        }
        self.moved = moved;
    }

    fn colors(&self, ctx: &egui::Context) -> Vec<(&Peer, Color32)> {
        let theme = ctx.get_lb_theme();
        let fg = theme.fg();
        let palette = [fg.magenta, fg.green, fg.cyan, fg.red, fg.yellow];
        let mut peers: Vec<&Peer> = self.doc.peers().iter().collect();
        peers.sort_by_key(|peer| (peer.owner.0.serialize_compressed(), peer.device));
        let mut taken = HashSet::new();
        peers
            .into_iter()
            .map(|peer| {
                let key = peer.owner.0.serialize_compressed();
                let start = key.iter().map(|byte| *byte as usize).sum::<usize>();
                let slot = (0..palette.len())
                    .map(|step| (start + step) % palette.len())
                    .find(|slot| !taken.contains(slot))
                    .unwrap_or(start % palette.len());
                taken.insert(slot);
                (peer, palette[slot])
            })
            .collect()
    }

    pub fn cursors(&self, ctx: &egui::Context, text: &Snapshot) -> Vec<PeerCursor> {
        let at = |byte: usize| {
            text.segs
                .byte_to_char_floor(Byte(byte.min(text.text.len())))
        };
        self.colors(ctx)
            .into_iter()
            .filter_map(|(peer, color)| {
                let signal: Signal = serde_json::from_slice(peer.signal.as_deref()?).ok()?;
                let (anchor, head) = signal.selection?;
                Some(PeerCursor {
                    name: peer.name.clone(),
                    color,
                    selection: (at(anchor), at(head)),
                    moved: self.moved.get(&peer.device)?.1,
                })
            })
            .collect()
    }

    pub fn show_presence(&self, ui: &mut Ui, rect: Rect) {
        let theme = ui.ctx().get_lb_theme();
        let status = self.doc.status();
        let (dot, label) = match (status.connected, status.synced) {
            (true, true) => (theme.fg().green, "Live: every edit is synced"),
            (true, false) => (theme.fg().yellow, "Live: syncing"),
            (false, _) => (theme.neutral_fg_secondary(), "Offline: edits are kept on this device"),
        };

        let mut people: Vec<(&Peer, Color32)> = vec![];
        for (peer, color) in self.colors(ui.ctx()) {
            if !people.iter().any(|(shown, _)| shown.owner == peer.owner) {
                people.push((peer, color));
            }
        }

        let width = AVATAR + 8.0;
        let stack = match people.len() {
            0 => 0.0,
            n => AVATAR + (n - 1) as f32 * AVATAR_STEP + 6.0,
        };
        let pill = Rect::from_min_size(
            pos2(rect.right() - width - 6.0, rect.top() + 8.0),
            vec2(width, STATUS + stack),
        );
        let painter = ui.painter().clone();
        painter.rect(
            pill,
            width / 2.0,
            theme.neutral_bg_secondary(),
            Stroke::new(1.0, theme.neutral_bg_tertiary()),
            egui::StrokeKind::Inside,
        );

        let dot_at = pos2(pill.center().x, pill.top() + STATUS / 2.0);
        if status.connected && status.synced {
            let t = ui.input(|i| i.time).rem_euclid(2.0) as f32 / 2.0;
            painter.circle_filled(dot_at, 4.0 + 5.0 * t, dot.gamma_multiply(0.35 * (1.0 - t)));
            ui.ctx().request_repaint_after_secs(0.05);
        }
        painter.circle_filled(dot_at, 4.0, dot);
        let dot_rect = Rect::from_center_size(dot_at, vec2(width, STATUS));
        ui.interact(dot_rect, ui.scope_id().with("live_status"), Sense::hover())
            .on_hover_text(label);

        for (i, (peer, color)) in people.iter().enumerate() {
            let y = pill.top() + STATUS + AVATAR / 2.0 + i as f32 * AVATAR_STEP;
            let center = pos2(pill.center().x, y);
            painter.circle_filled(center, AVATAR / 2.0 + 1.5, theme.neutral_bg_secondary());
            painter.circle_filled(center, AVATAR / 2.0, *color);
            let initial: String = peer
                .name
                .chars()
                .take(1)
                .flat_map(char::to_uppercase)
                .collect();
            painter.text(
                center,
                Align2::CENTER_CENTER,
                initial,
                FontId::proportional(12.0),
                theme.neutral_bg(),
            );
            let avatar = Rect::from_center_size(center, vec2(AVATAR, AVATAR_STEP));
            ui.interact(avatar, ui.scope_id().with(("live_peer", peer.device)), Sense::hover())
                .on_hover_text(format!("{} is here", peer.name));
        }
    }
}

impl Tab {
    pub fn live_unsettled(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|live| live.doc.committing() || self.last_changed > self.last_saved)
    }

    pub fn drive_live(&mut self, commit: bool) -> Driven {
        let Some(mut live) = self.live.take() else { return Driven::default() };
        let mut driven = Driven::default();
        for event in live.doc.poll() {
            match event {
                LiveEvent::Committed(hmac) => {
                    if let Some((started, content)) = live.in_flight.take() {
                        self.last_saved = started;
                        match content {
                            Some(content) => self.saved(hmac, content),
                            None => {
                                if let Some(md) = self.markdown_mut() {
                                    md.saved_edits(hmac);
                                }
                            }
                        }
                    }
                }
                LiveEvent::Rejected => live.in_flight = None,
                LiveEvent::Changed(version, content) => {
                    live.ready = true;
                    if let ContentState::Open(open) = &mut self.content {
                        driven.changed |= open.reload(version, &content);
                    }
                }
                LiveEvent::Peers => live.note_moves(),
                LiveEvent::Status => {}
            }
        }
        self.live = Some(live);
        if commit {
            driven.wait = self.commit_live(false);
        }
        self.signal_live();
        driven
    }

    pub fn commit_live(&mut self, now: bool) -> Option<Duration> {
        let live = self.live.as_mut()?;
        let dirty = self.last_changed > self.last_saved;
        if !live.ready || live.doc.committing() || self.read_only || !dirty {
            return None;
        }
        let wait = live
            .last_commit
            .and_then(|at| COMMIT_SPACING.checked_sub(at.elapsed()));
        if let (false, Some(wait)) = (now, wait) {
            return Some(wait);
        }

        let started = Instant::now();
        live.last_commit = Some(started);
        match &mut self.content {
            ContentState::Open(TabContent::Markdown(md)) => {
                let ops = md.flush_edits();
                if ops.is_empty() {
                    self.last_saved = started;
                } else {
                    live.doc.commit(ops);
                    live.in_flight = Some((started, None));
                }
            }
            ContentState::Open(content) => match content.clone_content() {
                Some(content) => {
                    live.doc.commit_bytes(content.bytes().into_owned());
                    live.in_flight = Some((started, Some(content)));
                }
                None => self.last_saved = started,
            },
            _ => {}
        }
        None
    }

    fn signal_live(&mut self) {
        let Some(live) = &mut self.live else { return };
        let selection = match &self.content {
            ContentState::Open(TabContent::Markdown(md)) => {
                let text = &md.edit.renderer.buffer.current;
                let (anchor, head) = text.segs.range_to_byte(text.selection);
                Some((anchor.0, head.0))
            }
            _ => None,
        };
        let signal = Signal { selection };
        if live.signalled.as_ref() != Some(&signal) {
            if let Ok(bytes) = serde_json::to_vec(&signal) {
                live.doc.signal(bytes);
            }
            live.signalled = Some(signal);
        }
    }
}
