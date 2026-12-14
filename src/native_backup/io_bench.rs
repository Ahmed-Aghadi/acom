//! Opt-in synthetic measurement of native capture and alternative boundaries.
use super::*;
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::MetadataExt;

#[derive(Clone, Copy, Default)]
struct ProcIo {
    rchar: u64,
    wchar: u64,
    syscr: u64,
    syscw: u64,
    read_bytes: u64,
    write_bytes: u64,
    cancelled_write_bytes: u64,
}

impl ProcIo {
    fn now() -> Self {
        let text = fs::read_to_string("/proc/self/io").unwrap();
        let mut fields = HashMap::new();
        for line in text.lines() {
            let (key, value) = line.split_once(':').unwrap();
            fields.insert(key, value.trim().parse::<u64>().unwrap());
        }
        Self {
            rchar: fields["rchar"],
            wchar: fields["wchar"],
            syscr: fields["syscr"],
            syscw: fields["syscw"],
            read_bytes: fields["read_bytes"],
            write_bytes: fields["write_bytes"],
            cancelled_write_bytes: fields["cancelled_write_bytes"],
        }
    }

    fn delta(self, before: Self) -> serde_json::Value {
        json!({
            "rchar":self.rchar-before.rchar,
            "wchar":self.wchar-before.wchar,
            "syscr":self.syscr-before.syscr,
            "syscw":self.syscw-before.syscw,
            "read_bytes":self.read_bytes-before.read_bytes,
            "write_bytes":self.write_bytes-before.write_bytes,
            "cancelled_write_bytes":self.cancelled_write_bytes-before.cancelled_write_bytes,
        })
    }
}

fn cpu_us() -> u64 {
    let mut usage = std::mem::MaybeUninit::<libc::rusage>::uninit();
    assert_eq!(
        unsafe { libc::getrusage(libc::RUSAGE_SELF, usage.as_mut_ptr()) },
        0
    );
    let usage = unsafe { usage.assume_init() };
    let micros = |v: libc::timeval| v.tv_sec as u64 * 1_000_000 + v.tv_usec as u64;
    micros(usage.ru_utime) + micros(usage.ru_stime)
}

struct Model {
    previous: HashSet<Vec<u8>>,
    versions: Vec<HashSet<Vec<u8>>>,
    compressed: HashMap<Vec<u8>, usize>,
}

impl Model {
    fn new() -> Self {
        Self {
            previous: HashSet::new(),
            versions: Vec::new(),
            compressed: HashMap::new(),
        }
    }

    fn observe(&mut self, source: &[u8], cdc: bool, append: bool) -> serde_json::Value {
        let started = Instant::now();
        let mut current = HashSet::new();
        let mut changed_payload = 0;
        let mut changed_chunks = 0;
        let boundaries = if cdc {
            cdc_boundaries(source)
        } else {
            (CHUNK..source.len())
                .step_by(CHUNK)
                .chain(std::iter::once(source.len()))
                .collect()
        };
        let mut start = 0;
        for end in boundaries {
            let chunk = &source[start..end];
            let hash = digest(&SHA256, chunk).as_ref().to_vec();
            if !self.previous.contains(&hash) {
                changed_chunks += 1;
                changed_payload += crate::compression::compress(chunk, 3).unwrap().len();
            }
            if !self.compressed.contains_key(&hash) {
                let size = crate::compression::compress(chunk, 3).unwrap().len();
                self.compressed.insert(hash.clone(), size);
            }
            current.insert(hash);
            start = end;
        }
        self.previous = current.clone();
        if append {
            self.versions.pop();
        }
        self.versions.push(current);
        let retained: HashSet<_> = self.versions.iter().flat_map(|v| v.iter()).collect();
        let payload: usize = retained.iter().map(|hash| self.compressed[*hash]).sum();
        let references: usize = self.versions.iter().map(HashSet::len).sum();
        json!({
            "changed_chunks":changed_chunks,"changed_payload_bytes":changed_payload,
            "retained_payload_bytes":payload,"references_all_versions":references,
            "estimated_metadata_bytes":references*96,
            "estimated_net_bytes":payload+references*96,
            "model_cpu_wall_us":started.elapsed().as_micros(),
        })
    }
}

// Boundary is decided by each complete record's own bytes, independent of its
// absolute offset. This is a model, not an alternative recovery implementation.
fn cdc_boundaries(source: &[u8]) -> Vec<usize> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut record_start = 0;
    for (i, &byte) in source.iter().enumerate() {
        if byte != b'\n' {
            continue;
        }
        let end = i + 1;
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for &b in &source[record_start..end] {
            hash = (hash ^ b as u64).wrapping_mul(0x1000_0000_01b3);
        }
        let size = end - start;
        if size >= CHUNK / 2 && (hash & 2047 == 0 || size >= CHUNK * 2) {
            out.push(end);
            start = end;
        }
        record_start = end;
    }
    if start < source.len() {
        out.push(source.len());
    }
    out
}

fn fixture_bytes() -> Vec<u8> {
    let mut bytes = Vec::new();
    let mut state = 0x1234_5678_9abc_def0u64;
    let alphabet = b"0123456789abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ+/";
    let mut row = 0;
    while bytes.len() < 6 * 1024 * 1024 {
        bytes.extend_from_slice(format!("{{\"seq\":{row},\"payload\":\"").as_bytes());
        for _ in 0..240 {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            bytes.push(alphabet[(state as usize) & 63]);
        }
        bytes.extend_from_slice(b"\"}\n");
        row += 1;
    }
    bytes
}

// Only ask the kernel to discard clean pages belonging to this disposable fixture.
// The advice is best effort. ProcIo reports the reads actually charged to this process.
fn advise_cold(path: &Path) {
    let file = File::open(path).unwrap();
    file.sync_all().unwrap();
    let result = unsafe { libc::posix_fadvise(file.as_raw_fd(), 0, 0, libc::POSIX_FADV_DONTNEED) };
    assert_eq!(result, 0, "{}", io::Error::from_raw_os_error(result));
}

#[test]
#[ignore = "disk-backed synthetic native insertion and I/O measurement"]
fn benchmark_native_boundary_io() {
    let cold = std::env::var("ACOM_BENCH_COLD").as_deref() == Ok("1");
    for repeat in 0..3 {
        let tmp = Stage::new(&std::env::temp_dir()).unwrap();
        let home = tmp.0.join("project");
        let provider_home = tmp.0.join("synthetic-provider");
        let main = "sessions/2026/01/02/rollout-2026-01-02T12-00-00-test-session.jsonl";
        let source_path = provider_home.join(main);
        fs::create_dir_all(source_path.parent().unwrap()).unwrap();
        fs::create_dir_all(home.join("native")).unwrap();
        let store = path(&home, 1);
        let mut fixed = Model::new();
        let mut cdc = Model::new();
        let mut data = fixture_bytes();
        let mut versions = Vec::new();
        let mut previous_allocation = 0;
        for stage in [
            "initial",
            "append",
            "early_insert",
            "early_rewrite",
            "truncation",
        ] {
            match stage {
                "append" => {
                    data.extend_from_slice(b"{\"seq\":999999,\"payload\":\"synthetic tail\"}\n")
                }
                "early_insert" => {
                    let after = data.iter().position(|b| *b == b'\n').unwrap() + 1;
                    data.splice(
                        after..after,
                        b"{\"seq\":-1,\"payload\":\"synthetic inserted record\"}\n"
                            .iter()
                            .copied(),
                    );
                }
                "early_rewrite" => data[100] = if data[100] == b'!' { b'?' } else { b'!' },
                "truncation" => {
                    let offset = data.len() - 1024 * 1024;
                    let end = offset + data[offset..].iter().position(|b| *b == b'\n').unwrap() + 1;
                    data.truncate(end);
                }
                _ => {}
            }
            let mut source = File::create(&source_path).unwrap();
            source.write_all(&data).unwrap();
            source.sync_all().unwrap();
            drop(source);
            let src = Source {
                root: File::open(&provider_home).unwrap(),
                provider: "codex",
                session: "test-session",
                main,
                project: "/synthetic",
            };
            if cold {
                advise_cold(&source_path);
                if store.exists() {
                    advise_cold(&store);
                }
            }
            let before = ProcIo::now();
            let cpu_before = cpu_us();
            let started = Instant::now();
            capture(&store, &src, true).unwrap();
            let wall_us = started.elapsed().as_micros();
            let cpu = cpu_us() - cpu_before;
            let io = ProcIo::now().delta(before);
            let db = db_at(&store, false).unwrap();
            let current: i64 = db
                .query_row(
                    "SELECT coalesce(sum(length(data)),0) FROM chunks",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let history: i64 = db
                .query_row(
                    "SELECT coalesce(sum(length(data)),0) FROM history_blobs",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let revision: i64 = db
                .query_row("SELECT max(id) FROM revisions", [], |r| r.get(0))
                .unwrap();
            let meta = fs::metadata(&store).unwrap();
            let allocation = meta.blocks() * 512;
            let fixed_measure = fixed.observe(&data, false, stage == "append");
            let cdc_measure = cdc.observe(&data, true, stage == "append");
            eprintln!(
                "native-boundary {}",
                json!({
                    "repeat":repeat,"stage":stage,"cold_advice":cold,"source_bytes":data.len(),"capture_wall_us":wall_us,
                    "capture_cpu_us":cpu,"io":io,"db_file_bytes":meta.len(),"db_allocated_bytes":allocation,
                    "db_allocated_delta_bytes":allocation-previous_allocation,
                    "current_payload_bytes":current,"history_payload_bytes":history,
                    "fixed_model":fixed_measure,"cdc_model":cdc_measure,
                })
            );
            previous_allocation = allocation;
            if versions.last().is_some_and(|(id, _)| *id == revision) {
                versions.pop();
            }
            versions.push((revision, data.clone()));
        }
        validate_snapshot(&store).unwrap();
        for (i, (revision, expected)) in versions.iter().enumerate() {
            let out = tmp.0.join(format!("recovered-{i}"));
            recover_revision(&home, 1, "test-session", *revision, &out).unwrap();
            let recovered = fs::read(out.join(main)).unwrap();
            assert!(
                recovered == *expected,
                "revision {revision} differs at recovery"
            );
        }
    }
}
