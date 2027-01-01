use lb_rs::Uuid;
use lb_thread::{Serve, Serving};
use serde_json::Value;

/// A thread with one link that leads anywhere. What links mean is for whoever runs the thread.
pub struct Link(pub &'static str, pub Uuid);

impl Link {
    pub fn serve(self) -> Option<Serve> {
        Some(Serve::with(self))
    }
}

impl Serving for Link {
    fn handle(&self, _message: Value) -> Option<Value> {
        None
    }

    fn follow(&self, link: &str) -> Option<Uuid> {
        (link == self.0).then_some(self.1)
    }
}
