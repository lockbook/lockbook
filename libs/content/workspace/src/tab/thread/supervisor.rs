use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex};
use std::thread::JoinHandle;

use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::service::events::{Actor, Event};
use lb_thread::{Command, Harness, Lease, Options, remote};
use tokio::sync::{broadcast::error::RecvError, mpsc::WeakUnboundedSender, watch};

use crate::workspace::WsPersistentStore;

use super::Run;

pub type Threads = Arc<Mutex<Supervisor>>;

type Active = BTreeMap<Uuid, WeakUnboundedSender<Command>>;

static ACTIVE: Mutex<Active> = Mutex::new(Active::new());
static FINISHED: LazyLock<watch::Sender<()>> = LazyLock::new(|| watch::channel(()).0);

fn live(active: &Active, id: Uuid) -> bool {
    let host = active.get(&id).and_then(|tx| tx.upgrade());
    host.is_some_and(|tx| !tx.is_closed())
}

#[derive(Default)]
pub struct Supervisor {
    parked: HashMap<Uuid, Run>,
}

impl Supervisor {
    pub fn of(ctx: &egui::Context) -> Threads {
        ctx.data_mut(|d| d.get_temp_mut_or_default::<Threads>(egui::Id::NULL).clone())
    }

    pub(super) fn track(id: Uuid, run: &Run) {
        let mut active = ACTIVE.lock().unwrap();
        if !live(&active, id) {
            active.insert(id, run.commands.downgrade());
        }
    }

    pub(super) fn busy(id: Uuid) -> bool {
        live(&ACTIVE.lock().unwrap(), id)
    }

    pub(super) fn finished() {
        FINISHED.send_replace(());
    }

    pub fn watch(
        lb: &Lb, ctx: &egui::Context, prefs: WsPersistentStore,
    ) -> Option<watch::Sender<()>> {
        let config = lb.get_config();
        if cfg!(any(target_os = "ios", target_os = "android"))
            || !config.background_work
            || config.read_only
            || config.writeable_path.is_empty()
        {
            return None;
        }
        let (stop, mut stopped) = watch::channel(());
        let mut finished = FINISHED.subscribe();
        let (threads, ctx, lb) = (Self::of(ctx), ctx.clone(), lb.clone());
        let mut events = lb.subscribe();
        std::thread::spawn(move || {
            let path = &config.writeable_path;
            let mut hosted: HashSet<_> = Lease::hosted(path).into_iter().collect();
            let mut pending = hosted.clone();
            loop {
                pending.retain(|&id| {
                    if stopped.has_changed().is_err() {
                        return false;
                    }
                    if Self::busy(id) {
                        return true;
                    }
                    let Ok(buffer) = lb.verified_thread(id) else { return false };
                    if !remote::local(path, id, &buffer) {
                        return false;
                    }
                    let Some(session) = buffer.session() else { return false };
                    let me = lb_thread::Me {
                        by: session.by.to_string(),
                        device: session.device.to_string(),
                    };
                    if remote::queued(&buffer).is_empty()
                        && lb_thread::lost(&buffer, &me).is_empty()
                    {
                        return false;
                    }
                    let Some(harness) = Harness::named(session.harness) else { return false };
                    let mut opts = Options::new(session.cwd.into());
                    opts.harness = harness;
                    let mut guard = threads.lock().unwrap();
                    let mut active = ACTIVE.lock().unwrap();
                    if live(&active, id) || stopped.has_changed().is_err() {
                        return true;
                    }
                    let run = Run::start(
                        lb.clone(),
                        id,
                        ctx.clone(),
                        session.device.into(),
                        prefs.clone(),
                        move || Some(opts),
                    );
                    let _ = run.commands.send(Command::Settle);
                    active.insert(id, run.commands.downgrade());
                    guard.park(id, run);
                    false
                });
                loop {
                    let event = futures::executor::block_on(async {
                        tokio::select! {
                            event = events.recv() => Some(event),
                            _ = stopped.changed() => Some(Err(RecvError::Closed)),
                            _ = finished.changed(), if !pending.is_empty() => None,
                        }
                    });
                    match event {
                        None => break,
                        Some(Ok(Event::DocumentWritten(
                            id,
                            Actor::Sync | Actor::User(Some(_)),
                        ))) => {
                            if hosted.contains(&id) || ACTIVE.lock().unwrap().contains_key(&id) {
                                pending.insert(id);
                                break;
                            }
                        }
                        Some(Ok(Event::IpcChangesApplied)) | Some(Err(RecvError::Lagged(_))) => {
                            hosted.extend(Lease::hosted(path));
                            pending.extend(&hosted);
                            break;
                        }
                        Some(Ok(_)) => {}
                        Some(Err(RecvError::Closed)) => return,
                    }
                }
            }
        });
        Some(stop)
    }

    pub(super) fn park(&mut self, id: Uuid, run: Run) {
        self.parked.insert(id, run);
    }

    pub(super) fn claim(&mut self, id: Uuid) -> Option<Run> {
        self.parked.remove(&id)
    }

    pub fn running(&self, id: Uuid) -> bool {
        let running = |run: &Run| !run.done && !run.open.is_empty();
        self.parked.get(&id).is_some_and(running)
    }

    pub fn poll_runs(&mut self) -> Vec<Uuid> {
        let finished = |(id, run): (&Uuid, &mut Run)| run.listen().then_some(*id);
        self.parked.iter_mut().filter_map(finished).collect()
    }

    pub fn shut_down(&mut self) -> Vec<JoinHandle<()>> {
        let close = |run: &mut Run| {
            let _ = run.commands.send(Command::Close);
            run.hosting.take()
        };
        self.parked.values_mut().filter_map(close).collect()
    }
}
