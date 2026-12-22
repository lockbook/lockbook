use std::time::Duration;

pub const HOLD: Duration = Duration::from_secs(60);

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Access {
    pub path: String,
    pub write: bool,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Wanted {
    pub asks: String,
    pub grants: Vec<Access>,
    pub folders: Vec<Access>,
}

impl Wanted {
    pub fn wider(&self) -> Option<String> {
        (self.folders != self.grants).then(|| reach(&self.folders))
    }

    pub fn granted(&self, answer: Answer) -> &[Access] {
        match answer {
            Answer::Deny => &[],
            Answer::Allow => &self.grants,
            Answer::AllowWider => &self.folders,
        }
    }

    pub fn refused(&self) -> String {
        format!("the user denied your request to {}", self.asks)
    }

    pub fn unanswered(&self) -> String {
        let asks: Vec<String> = self
            .grants
            .iter()
            .map(|access| match access.write {
                true => format!("path {}, write true and a reason", access.path),
                false => format!("path {} and a reason", access.path),
            })
            .collect();
        format!(
            "the user hasn't answered your request to {}. If you still need it, call \
             request_access with {}. Then end your turn and wait for their answer.",
            self.asks,
            asks.join("; then call it again with ")
        )
    }
}

fn reach(accesses: &[Access]) -> String {
    let paths = |write: bool| {
        let paths: Vec<&str> = accesses
            .iter()
            .filter(|access| access.write == write)
            .map(|access| access.path.as_str())
            .collect();
        paths.join(" and ")
    };
    match (paths(false), paths(true)) {
        (read, written) if written.is_empty() => format!("read {read}"),
        (read, written) if read.is_empty() => format!("read and write in {written}"),
        (read, written) => format!("read {read} and read and write in {written}"),
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Answer {
    Deny,
    Allow,
    AllowWider,
}

impl Answer {
    pub fn allows(self) -> bool {
        self != Answer::Deny
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn access(path: &str, write: bool) -> Access {
        Access { path: path.into(), write }
    }

    #[test]
    fn the_folders_are_offered_where_they_reach_further() {
        let read = Wanted {
            asks: "read /plans/q1.md".into(),
            grants: vec![access("/plans/q1.md", false)],
            folders: vec![access("/plans/", false)],
        };
        assert_eq!(read.wider().as_deref(), Some("read /plans/"));
        assert_eq!(read.granted(Answer::Allow), [access("/plans/q1.md", false)]);
        assert_eq!(read.granted(Answer::AllowWider), [access("/plans/", false)]);
        assert!(read.granted(Answer::Deny).is_empty());
        assert_eq!(read.refused(), "the user denied your request to read /plans/q1.md");

        let list = Wanted {
            asks: "list /plans/".into(),
            grants: vec![access("/plans/", false)],
            folders: vec![access("/plans/", false)],
        };
        assert_eq!(list.wider(), None);

        let mv = Wanted {
            asks: "move /inbox/a.pdf to /taxes/a.pdf".into(),
            grants: vec![access("/inbox/a.pdf", true), access("/taxes/a.pdf", true)],
            folders: vec![access("/inbox/", true), access("/taxes/", true)],
        };
        assert_eq!(mv.wider().as_deref(), Some("read and write in /inbox/ and /taxes/"));
        assert_eq!(
            mv.unanswered(),
            "the user hasn't answered your request to move /inbox/a.pdf to /taxes/a.pdf. If you \
             still need it, call request_access with path /inbox/a.pdf, write true and a reason; \
             then call it again with path /taxes/a.pdf, write true and a reason. Then end your \
             turn and wait for their answer."
        );
    }
}
