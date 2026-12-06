# V3 documents: what is left before this merges

From a read of the branch on 2026-12-06. Nothing here has been confirmed by a test. Delete this file before merging.

## Bugs

- [ ] **A trim leaves the local position too high.** `DocState::apply` does not lower `head` on `Trimmed` (`io/documents/doc_log.rs`), and `Doc::next_seq` takes the higher of the base and local heads (`io/documents/document.rs`). After a pull that conflicts and merges to exactly the server's content, the local side is empty but its head still points past the base. The next diff then gets a position the server refuses as `Behind`. A pull finds nothing new, so `sync_doc_v3` fails after its 5 tries, every time, until a whole save. If other devices later fill the skipped positions, that diff is never rebased and is applied to content it was not made against.

  Example: the base is at 4. Local diffs 5 to 8 type two characters and delete them. Another device pushes one diff at 5. After the pull the base head is 5 and the local head is 8, so the next diff is 9 and the server wants 6.
- [ ] **iOS has no lock between two writers on one document.** db-rs takes no file lock on iOS, and every v3 operation opens its own log with no lock inside the process. A pull from the event worker and an editor save can interleave. Other platforms are serialized by the file lock.

## Takes effect as soon as this merges

- [ ] **Every app opens an event connection.** `setup_syncer` starts `doc_events_worker` whenever background work is on (not on wasm), although only the debug commands write v3 logs.
- [ ] **The server's v3 endpoints are open to any client.** Chunks and log entries are not counted against usage, and this branch sets no limit on how many entries one push or one log response carries. Nothing is ever deleted: not chunks, logs, a deleted document's folder, or `.pending` files left by a crash.
- [ ] **The server blocks its async threads.** The chunk and log endpoints use `std::fs` and db-rs directly inside async handlers, signatures are checked inline, and every on-disk push or log read reopens and replays the document's log. The server's log still flushes on every append; that is undecided.
- [ ] **Compression changes for v2.** `flate2` now uses `zlib-rs` for every document, not only v3 chunks. rayon is a new lb-rs dependency and has not been checked on wasm.
- [ ] **The formats have no version.** `DocOp` on disk and `DocEntry` on the wire carry no tag. A variant added later makes older builds fail to open that document's log. Once this is deployed, the debug commands write these to the real server.
- [ ] **Branch state.** The base, https://github.com/lockbook/lockbook/pull/5623 , is still open.

## Before v3 is turned on for real documents

- [ ] **Nothing creates a V3 meta.** The server refuses one, and `document_hmac`, `doc_size` and `set_hmac_and_size` are `todo!()` for it. The `_v3` functions do not check the meta version, so a v2 document can also have a v3 log.
- [ ] **Regular sync does not move v3 logs.** Only `debug doc sync` and the tests push. Reading a V3 document that has no local folder returns empty content instead of pulling.
- [ ] **Pulled data is not verified.** `apply_to_base` checks positions and base hmacs but not signatures. Fetched chunks are not checked against their hmac, and reads never compare content with the version's hmac. Only the server (on push) and `debug doc show` verify signatures. A server could reorder a snapshot's chunk list unnoticed.
- [ ] **The signature covers only `base` and `hmac`.** The position, document id, chunk list and chunk lengths are outside it. Reads size their buffer from the recorded lengths, so an absurd length makes the client try to allocate that much.
- [ ] **An unmergeable conflict lets local win silently.** The remote version stays in the log only. V2 keeps both by making a copy.
- [ ] **App saves are whole snapshots.** A snapshot replaces every unpushed diff, so that history never reaches the server. A push uploads all of a snapshot's chunks, including ones the server has (`ChunksMissing` is unused). Chunks are a fixed size, so an insert near the top renames every later chunk.
- [ ] **History before the latest snapshot is not served.** `entries_after` returns the latest snapshot and the diffs after it. Older entries survive only in log files, and only because nothing compacts a log: `generate_snapshot` writes just the latest snapshot and the diffs after it, and `history.rs` reads the latest log file. db-rs 0.4.6 can read from the oldest file (`Config::from_start`); nothing here uses it.
- [ ] **A damaged chunk is never repaired.** Writes, pulls and the server's put all skip a chunk whose file exists, whatever is in it.
- [ ] **The server sees more than in v2.** Chunk lengths give it the exact plaintext size, and it sees the size and time of every edit.
- [ ] **Diff cost.** The byte-level Myers diff reserves about 16 bytes per byte of old plus new middle. The gap buffer's first resize doubles the buffer, so a read that applies diffs peaks at twice the document. `hmac_at` scans the diff list once per local entry in `apply_to_base`, so applying n entries costs n squared steps.

## Tests

- [ ] Nothing covers the conflict path of `apply_to_base`, `check_entries` or `entries_after`. A test for the position bug above belongs here.

## Cleanup

- [ ] `decrypt_decompress_document` is `pub(crate)` but nothing outside its file calls it.
- [ ] There are two gap buffers: `Gap` in `diff.rs` and `Track` in `history.rs`.
- [ ] `diff.rs` has two `chunks_exact` clippy lints.
- [ ] The shared types live under `io/documents`, so `model/api.rs` and the server import from `io`.
- [ ] `/push-doc-entry` takes a list. The client ignores `PushDocResponse.head`, `GetDocLogResponse.head` and the head inside `Behind`.
- [ ] The event route is built by hand outside `core_req`, so it has no request metrics or span and does not record the client.
