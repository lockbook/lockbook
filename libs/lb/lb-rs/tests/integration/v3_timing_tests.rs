use std::io::{self, Write};
use std::sync::{Arc, Mutex};

use lb_rs::Lb;
use lb_rs::io::docs::AsyncDocs;
use lb_rs::model::thread::{Body, Line};
use test_utils::lockbook_server_lib::in_process::InMemoryServer;
use test_utils::*;
use tracing_subscriber::filter::LevelFilter;

#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Logs {
    fn take(&self) -> Vec<String> {
        let bytes = std::mem::take(&mut *self.0.lock().unwrap());
        let logs = String::from_utf8(bytes).unwrap();
        let v3 = logs.lines().filter(|line| line.contains(": v3 "));
        v3.map(str::to_owned).collect()
    }
}

async fn device(server: &InMemoryServer) -> Lb<InMemoryServer> {
    Lb::in_memory(test_config(), server.clone(), AsyncDocs::in_memory())
        .await
        .unwrap()
}

fn logged(logs: &[String], operation: &str, fields: &[&str]) {
    let operation = format!(": v3 {operation} ");
    let found = logs
        .iter()
        .any(|line| line.contains(&operation) && fields.iter().all(|field| line.contains(field)));
    assert!(found, "no{operation}with {fields:?} in {logs:#?}");
}

#[tokio::test]
async fn v3_operations_log_their_timings_and_idle_syncs_do_not() {
    let logs = Logs::default();
    let writer = logs.clone();
    let _logging = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_max_level(LevelFilter::DEBUG)
            .with_writer(move || writer.clone())
            .finish(),
    );
    let server = InMemoryServer::in_memory();
    let first = device(&server).await;
    first.create_account("parth", &url(), false).await.unwrap();
    let thread = first.create_at_path("timed.thread").await.unwrap().id;
    let id = format!("id={thread}");
    first.sync().await.unwrap();
    logs.take();

    let body = Body::Grant { path: "/".into(), write: true };
    let line = Line { at: 1, by: "parth".into(), device: "laptop".into(), body };
    first.append_to_thread(thread, &[line]).await.unwrap();
    let written = logs.take();
    logged(&written, "read", &[&id, "entries=0", "open_us=", "replay_us="]);
    logged(&written, "write", &[&id, "seq=1", "snapshot=false", "change_us=", "commit_us="]);

    first.sync().await.unwrap();
    logged(&logs.take(), "push", &[&id, "seq=1", "entries=1", "push_us=", "apply_us="]);

    first.sync().await.unwrap();
    assert_eq!(logs.take(), Vec::<String>::new());

    let second = device(&server).await;
    let key = first.export_account_private_key().unwrap();
    second.import_account(&key, Some(&url())).await.unwrap();
    second.sync().await.unwrap();
    logged(&logs.take(), "pull", &[&id, "after=0", "seq=1", "log_us=", "chunks_us=", "apply_us="]);

    second.read_thread(thread).await.unwrap();
    let fields = [&id, "entries=1", "replay_us=", "signatures_us=", "appends_us="];
    logged(&logs.take(), "thread read", &fields);
}
