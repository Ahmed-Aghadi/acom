# Local tiny_http patch

Source: [tiny_http 0.12.0](https://crates.io/crates/tiny_http/0.12.0), upstream commit `212b1c45852fef2093dc1374875a9393c55eb4b9`.
Crate archive SHA-256: `389915df6413a2e74fb181895f933386023c71110878cd0825588928e64cdc82`.

The source tree, README and licenses are retained. Examples, benchmarks, integration-test assets and unused development dependencies are omitted. The manifest otherwise retains upstream dependencies/features; acom uses plain HTTP.

Runtime changes:

- `src/util/equal_reader.rs` discards unread request bodies through an 8 KiB scratch buffer instead of allocating the client-controlled remaining Content-Length.
- `src/request.rs` rejects EOF inside a nonzero chunk instead of accepting a truncated chunked body as complete. Its decoder wrapper preserves empty-buffer reads.
- `src/util/task_pool.rs` counts queued tasks as reservations of sleeping workers. New connections spawn a worker when all sleepers are already reserved, rather than waiting behind persistent connections that keep their workers busy.

Build-only cleanup removes the unused `SequentialWriter` re-export in `src/util/mod.rs` and allows dead code on the intentional `Server: Sync + Send` assertion in `src/lib.rs`. The writer implementation and thread-safety check remain intact.

Discard still waits for unread bytes or disconnection; these changes are not request timeouts, connection limits or general denial-of-service protection. Regressions cover bounded discard, exact body consumption, truncated/complete chunked bodies, empty-buffer reads and queued-worker reservations:

```sh
cargo test --locked --offline -p tiny_http --lib
```

The complete patched source files are pinned in `licenses/rust.json` under tiny_http's `source_sha256`. Run `node scripts/licenses.cjs --check` to verify those bytes alongside the locked dependencies and generated notices. Review code changes before updating the pins. The pre-patch upstream SHA-256 values are:

- `src/util/equal_reader.rs`: `7d7916b42316d745c12185509fa5719dd9a032fef1c19fe8057b154f48e8db55`
- `src/request.rs`: `ef8fcf8d36706a0e1a146f3262917b4631ecf8db925408d4b6959a0d7423695a`
- `src/util/task_pool.rs`: `08e3cc8139d1512bb751f828e9838579d8848607e7172ae41b4033d8ecc46fdb`

Upstream MIT/Apache-2.0 licensing is unchanged; acom's notices select MIT.
