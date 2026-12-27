//! Lockbook's component catalog: every design system piece, live, in each theme.
//!
//! `cargo run -p component-catalog` opens it. `-- --shots <dir>` draws every
//! page to a PNG without a window.

mod app;
mod host;
mod pages;

fn main() {
    let mut args = std::env::args().skip(1);
    match (args.next().as_deref(), args.next()) {
        (None, _) => host::window(),
        (Some("--shots"), Some(dir)) => host::shots(dir.as_ref()),
        _ => eprintln!("usage: component-catalog [--shots <dir>]"),
    }
}
