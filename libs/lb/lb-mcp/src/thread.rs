use lb_rs::Uuid;
use lb_rs::blocking::Lb;
use lb_rs::model::thread::{Body, Buffer};
use serde_json::Value;

use crate::{Grant, Mcp, Scope, normalize};

/// A thread-scoped MCP handler that recomputes folder access from the thread's parent folder and
/// `Body::Grant` lines (while hiding the `.thread` file itself) before each call.
pub struct ThreadMcp {
    lb: Lb,
    thread: Uuid,
    mcp: Mcp,
}

impl ThreadMcp {
    pub fn new(lb: Lb, thread: Uuid, read_only: bool) -> Self {
        let mcp = Mcp::new(lb.clone(), Scope::default()).with_read_only(read_only);
        Self { lb, thread, mcp }
    }

    pub fn mcp(&self) -> &Mcp {
        &self.mcp
    }

    pub fn mcp_mut(&mut self) -> &mut Mcp {
        &mut self.mcp
    }

    pub fn handle(&mut self, message: &Value) -> Option<Value> {
        self.rescope();
        self.mcp.handle(message)
    }

    pub fn rescope(&mut self) {
        let folder = self
            .lb
            .get_file_by_id(self.thread)
            .and_then(|file| self.lb.get_path_by_id(file.parent));
        match folder {
            Ok(folder) => self.rescope_to(&normalize(&format!("{folder}/"))),
            Err(_) => self.mcp.rescope(Scope::default()),
        }
    }

    pub fn rescope_to(&mut self, working_dir: &str) {
        let granted = self.grants();
        let scope = granted
            .iter()
            .fold(Scope::new(working_dir), Scope::with_grant);
        let scope = match self.lb.get_path_by_id(self.thread) {
            Ok(own) => scope.hiding(&own),
            Err(_) => scope,
        };
        self.mcp.rescope(scope);
    }

    fn grants(&self) -> Vec<Grant> {
        let (Ok(account), Ok(bytes)) = (self.lb.get_account(), self.lb.read_document(self.thread))
        else {
            return Vec::new();
        };
        let by = account.username.clone();
        let thread = Buffer::new(&bytes);
        thread
            .lines()
            .filter_map(|line| match &line.body {
                Body::Grant { path, write } if line.by == by => {
                    Some(Grant { path: path.clone(), write: *write })
                }
                _ => None,
            })
            .collect()
    }
}
