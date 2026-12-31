use std::fs;
use std::path::Path;

use lb_rs::io::documents::snapshot::CHUNK_SIZE;
use lb_rs::io::server::Server;
use lb_rs::model::api::GetDocLogRequest;
use lb_rs::model::doc_entry::{DocEntry, from_last_snapshot, stored_bytes};
use lb_rs::model::file_metadata::FileType;
use test_utils::*;

use super::v3_presence_tests::create_v3_document;

async fn a_device_that_missed_snapshots_gets_every_entry<S: Server>(
    first: lb_rs::Lb<S>, second: lb_rs::Lb<S>,
) {
    let root = first.root().await.unwrap();
    let name = format!("{}.md", random_name());
    let file = first.create_file(&name, &root.id, FileType::Document);
    let id = file.await.unwrap().id;
    first.sync().await.unwrap();
    second.sync().await.unwrap();

    let mut content = b"one\n".to_vec();
    first
        .safe_write_diff(id, None, &content, None)
        .await
        .unwrap();
    first.sync_doc_v3(id).await.unwrap();
    second.pull_doc_v3(id).await.unwrap();

    for (line, snapshot) in
        [("two\n", true), ("three\n", false), ("four\n", true), ("five\n", false)]
    {
        content.extend_from_slice(line.as_bytes());
        if snapshot {
            first.write_snapshot_v3(id, content.clone()).await.unwrap();
        } else {
            let (hmac, _) = first.read_doc_v3(id).await.unwrap();
            first
                .safe_write_diff(id, hmac, &content, None)
                .await
                .unwrap();
        }
        first.sync_doc_v3(id).await.unwrap();
    }

    let request = GetDocLogRequest { id, after: 1 };
    let served = second
        .client
        .get_doc_log(second.get_account().unwrap(), request);
    let served: Vec<u64> = served.await.unwrap().iter().map(|at| at.seq).collect();
    assert_eq!(served, [2, 3, 4, 5]);

    second.pull_doc_v3(id).await.unwrap();
    assert_eq!(second.read_doc_v3(id).await.unwrap().1, content);
    let chunks = Path::new(&second.config.writeable_path)
        .join("documents_v3")
        .join(id.to_string())
        .join("chunks");
    assert_eq!(fs::read_dir(chunks).unwrap().count(), 1);

    content.extend_from_slice(b"six\n");
    let (hmac, _) = second.read_doc_v3(id).await.unwrap();
    second
        .safe_write_diff(id, hmac, &content, None)
        .await
        .unwrap();
    second.sync_doc_v3(id).await.unwrap();
    first.pull_doc_v3(id).await.unwrap();
    assert_eq!(first.read_doc_v3(id).await.unwrap().1, content);
}

#[tokio::test]
async fn a_late_pull_gets_the_entries_between_snapshots() {
    let first = test_core_with_account().await;
    let second = test_core_from(&first).await;
    a_device_that_missed_snapshots_gets_every_entry(first, second).await;
}

#[tokio::test]
async fn a_late_pull_over_the_network_gets_the_entries_between_snapshots() {
    if without_server() {
        return;
    }
    let first = http::test_core_with_account().await;
    let second = http::test_core_from(&first).await;
    a_device_that_missed_snapshots_gets_every_entry(first, second).await;
}

#[tokio::test]
async fn a_snapshot_totals_everything_stored_before_it() {
    let lb = test_core_with_account().await;
    let id = create_v3_document(&lb).await;
    let chunks = Path::new(&lb.config.writeable_path)
        .join("documents_v3")
        .join(id.to_string())
        .join("chunks");

    let mut content: Vec<u8> = (0..CHUNK_SIZE as u32 + 1000)
        .map(|i| (i.wrapping_mul(2654435761) >> 24) as u8)
        .collect();
    for snapshot in [false, true, false, false, true, true, false] {
        content.extend_from_slice(b"another line\n");
        if snapshot {
            lb.write_snapshot_v3(id, content.clone()).await.unwrap();
        } else {
            let (hmac, _) = lb.read_doc_v3(id).await.unwrap();
            lb.safe_write_diff(id, hmac, &content, None).await.unwrap();
        }
        lb.sync_doc_v3(id).await.unwrap();

        let request = GetDocLogRequest { id, after: 0 };
        let account = lb.get_account().unwrap();
        let entries = Server::get_doc_log(&lb.client, account, request)
            .await
            .unwrap();
        let size = |entry: &DocEntry| bincode::serialized_size(entry).unwrap();
        let logged: u64 = entries.iter().map(size).sum();
        let chunked: u64 = fs::read_dir(&chunks)
            .unwrap()
            .map(|chunk| chunk.unwrap().metadata().unwrap().len())
            .sum();

        assert_eq!(stored_bytes(&entries).unwrap(), logged + chunked);
        assert_eq!(stored_bytes(from_last_snapshot(&entries)).unwrap(), logged + chunked);
    }
    assert_eq!(fs::read_dir(chunks).unwrap().count(), 4);
}
