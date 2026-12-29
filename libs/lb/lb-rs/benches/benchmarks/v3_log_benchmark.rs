use std::path::{Path, PathBuf};

use criterion::{BenchmarkId, Criterion, criterion_group};
use db_rs::View;
use db_rs::config::Config;
use lb_rs::io::documents::diff::DiffOp;
use lb_rs::io::documents::doc_journal::DocJournal;
use lb_rs::io::documents::doc_log::{DocLog, LogOp};
use lb_rs::io::documents::snapshot::{CHUNK_SIZE, Chunk};
use lb_rs::io::documents::store::write_chunk;
use lb_rs::io::documents::version::Version;
use lb_rs::model::clock::get_time;
use lb_rs::model::crypto::AESKey;
use lb_rs::model::doc_entry::{Change, DocEntry, after};
use lb_rs::model::{compression_service, pubkey, symkey};
use test_utils::lockbook_server_lib::document_service::{DocumentService, OnDiskDocuments};
use test_utils::lockbook_server_lib::in_process::InMemoryServer;
use uuid::Uuid;

const LENGTHS: [usize; 3] = [1_000, 10_000, 100_000];
const SINCE_SNAPSHOT: usize = 128;

struct Doc {
    files: tempfile::TempDir,
    id: Uuid,
    key: AESKey,
}

impl Doc {
    fn new(lines: usize, snapshot: bool) -> Self {
        let doc = Self {
            files: tempfile::tempdir().unwrap(),
            id: Uuid::new_v4(),
            key: symkey::generate_key(),
        };
        let account = pubkey::generate_key();
        let signer = pubkey::PublicKey::from_secret_key(&account);
        let version = Version { base: Some([1; 32]), hmac: [1; 32] };
        let version = pubkey::sign(&account, &signer, version, get_time).unwrap();
        let mut log = DocLog::init(doc.dir(), Config::default(), true).unwrap();
        let (mut content, mut ops) = (vec![], vec![]);
        for seq in 1..=lines {
            let bytes = line(seq);
            let ops_added = vec![DiffOp::Insert { at: content.len(), bytes: bytes.clone() }];
            content.extend_from_slice(&bytes);
            let change = if snapshot && seq == lines - SINCE_SNAPSHOT {
                ops.clear();
                Change::Snapshot(
                    content
                        .chunks(CHUNK_SIZE)
                        .map(|part| doc.store(part))
                        .collect(),
                )
            } else {
                let ops = symkey::encrypt(&doc.key, &ops_added).unwrap();
                Change::Diff { doc_id: doc.id, ops }
            };
            let entry = DocEntry { seq: seq as u64, version: version.clone(), change };
            ops.push(LogOp::Base(entry));
        }
        let tx = log.write_tx().unwrap();
        log.push(ops);
        tx.end_tx(&mut log).unwrap();
        doc
    }

    fn dir(&self) -> PathBuf {
        self.files.path().join("v3").join(self.id.to_string())
    }

    fn store(&self, part: &[u8]) -> Chunk {
        let hmac = std::array::from_fn(|_| rand::random());
        let compressed = compression_service::compress(part).unwrap();
        write_chunk(&self.dir(), &hmac, &symkey::encrypt(&self.key, &compressed).unwrap()).unwrap();
        Chunk { hmac, len: part.len() }
    }

    fn read(&self) -> usize {
        let log = DocLog::init(self.dir(), Config::default().no_flush(), false).unwrap();
        log.read(&self.key).unwrap().len()
    }
}

fn line(seq: usize) -> Vec<u8> {
    let words: String = (0..12).map(|_| Uuid::new_v4().to_string() + " ").collect();
    format!("{{\"seq\":{seq},\"text\":\"{words}\"}}\n").into_bytes()
}

fn server(files: &Path) -> OnDiskDocuments {
    let mut config = InMemoryServer::in_memory().config;
    config.files.path = files.into();
    OnDiskDocuments::from(&config)
}

fn v3_log_benchmark(c: &mut Criterion) {
    for lines in LENGTHS {
        let (whole, snapshotted) = (Doc::new(lines, false), Doc::new(lines, true));
        let server = server(snapshotted.files.path());
        let head = lines as u64;

        for (name, seq) in [("v3_fetch_nothing", head), ("v3_fetch_one", head - 1)] {
            let mut group = c.benchmark_group(name);
            group.bench_function(BenchmarkId::new("whole_log", lines), |b| {
                b.iter(|| after(&DocJournal::open(&whole.dir()).unwrap().pushed(), seq).len())
            });
            group.bench_function(BenchmarkId::new("since_snapshot", lines), |b| {
                b.iter(|| {
                    let served = server.entries(snapshotted.id, seq, false);
                    served.unwrap_or_else(|_| panic!("not served")).len()
                })
            });
            group.finish();
        }

        let mut group = c.benchmark_group("v3_read");
        group.bench_function(BenchmarkId::new("whole_log", lines), |b| b.iter(|| whole.read()));
        group.bench_function(BenchmarkId::new("since_snapshot", lines), |b| {
            b.iter(|| snapshotted.read())
        });
        group.finish();

        let size = |entries: &[DocEntry]| bincode::serialized_size(entries).unwrap() / 1024;
        let chunks = std::fs::read_dir(snapshotted.dir().join("chunks")).unwrap();
        let chunks: u64 = chunks.map(|c| c.unwrap().metadata().unwrap().len()).sum();
        let whole = DocJournal::open(&whole.dir()).unwrap().pushed();
        let current = server.entries(snapshotted.id, 0, false);
        let current = current.unwrap_or_else(|_| panic!("not served"));
        println!(
            "v3_first_pull/{lines}: whole log {} KiB, since snapshot {} KiB",
            size(&whole),
            size(&current) + chunks / 1024
        );
    }
}

fn benchmark_config() -> Criterion {
    Criterion::default()
        .sample_size(10)
        .warm_up_time(std::time::Duration::from_millis(200))
        .measurement_time(std::time::Duration::from_secs(1))
}

criterion_group! {
    name = benches;
    config = benchmark_config();
    targets = v3_log_benchmark
}
