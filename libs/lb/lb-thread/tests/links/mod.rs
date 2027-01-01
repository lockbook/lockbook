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

    fn embeds(&self, text: &str) -> Vec<String> {
        embeds(text)
    }

    fn local_embed(&self, link: &str) -> Option<(String, Vec<u8>)> {
        let path = link.strip_prefix("file://")?.replace("%20", " ");
        let name = path.rsplit('/').next()?.to_string();
        Some((name, std::fs::read(path).ok()?))
    }
}

/// Every embed in `text`, which has no code blocks or titles to tell apart from one.
pub fn embeds(text: &str) -> Vec<String> {
    let ends = text.split("](").skip(1);
    ends.filter_map(|end| Some(end.split_once(')')?.0.into()))
        .collect()
}
