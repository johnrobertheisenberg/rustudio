//! RusTudio-only plugin storage. The index is the commit record; each value
//! is an immutable, content-addressed binary blob. No legacy settings change.
use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc};

use mlua::{Lua, MultiValue, Table, Value};
use rbx_dom_weak::types::Ref;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use rustudio_engine::runtime::{inst_value, opt_inst, security, world};

const SCHEMA: u32 = 1;
const QUOTA: usize = 50 * 1024 * 1024;
const MAX_KEYS: usize = 4096;
const MAX_KEY: usize = 256;
const MAX_INDEX: usize = 4 * 1024 * 1024;
const MAX_DEPTH: usize = 32;
const MAX_NODES: usize = 100_000;
static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StorageId {
    Cloud(u64),
    Named(String),
}

impl StorageId {
    pub(crate) fn named(kind: &str, identity: &[u8]) -> Self {
        Self::Named(format!("{kind}-{}", blake3::hash(identity).to_hex()))
    }
    fn path(&self, account: &Path) -> PathBuf {
        match self {
            Self::Cloud(id) => account.join("InstalledPlugins").join(id.to_string()).join("storage"),
            Self::Named(id) => account.join("PluginStorage").join(id).join("storage"),
        }
    }
}

#[derive(Debug)]
pub(crate) struct StorageError(&'static str, String);
type Result<T> = std::result::Result<T, StorageError>;
impl std::fmt::Display for StorageError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.0, self.1)
    }
}
impl From<StorageError> for mlua::Error {
    fn from(e: StorageError) -> Self { mlua::Error::runtime(e.to_string()) }
}
fn err(code: &'static str, message: impl Into<String>) -> StorageError { StorageError(code, message.into()) }
fn io_err(e: io::Error) -> StorageError {
    err(if e.kind() == io::ErrorKind::PermissionDenied { "PermissionDenied" } else { "StorageIO" }, e.to_string())
}
fn corrupt(e: impl std::fmt::Display) -> StorageError { err("Corrupted", e.to_string()) }
fn unsupported(e: impl std::fmt::Display) -> StorageError { err("UnsupportedType", e.to_string()) }
fn full() -> StorageError { err("StorageFull", "plugin storage quota or entry limit exceeded") }
fn denied() -> StorageError { err("PermissionDenied", "storage belongs to the calling plugin only") }

// The application data root is trusted; never follow symlinks inside the
// account/storage tree. Luau keys never become path components.
fn ensure_dir(path: &Path) -> Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() && !m.file_type().is_symlink() => Ok(()),
        Ok(_) => Err(denied()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            match fs::create_dir(path) {
                Ok(()) => Ok(()),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => ensure_dir(path),
                Err(e) => Err(io_err(e)),
            }
        }
        Err(e) => Err(io_err(e)),
    }
}
fn regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() && !m.file_type().is_symlink() => Ok(true),
        Ok(_) => Err(denied()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(io_err(e)),
    }
}
/// Account-wide lock lives outside the uninstallable directory, coordinating
/// edit/Play VMs, different editor processes, and Store::uninstall.
pub(crate) fn lock_account(root: &Path, user: u64) -> Result<File> {
    fs::create_dir_all(root).map_err(io_err)?;
    let account = root.join(user.to_string());
    ensure_dir(&account)?;
    let path = account.join(".plugin-storage.lock");
    regular(&path)?;
    let file = OpenOptions::new().create(true).truncate(false).read(true).write(true).open(path).map_err(io_err)?;
    file.lock().map_err(io_err)?;
    Ok(file)
}
fn read_limited(path: &Path, limit: usize) -> Result<Option<Vec<u8>>> {
    if !regular(path)? { return Ok(None); }
    let file = File::open(path).map_err(io_err)?;
    if file.metadata().map_err(io_err)?.len() > limit as u64 { return Err(corrupt("file exceeds size limit")); }
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1).read_to_end(&mut bytes).map_err(io_err)?;
    if bytes.len() > limit { return Err(corrupt("file exceeds size limit")); }
    Ok(Some(bytes))
}
fn sync_dir(dir: &Path) -> Result<()> {
    #[cfg(unix)]
    File::open(dir).and_then(|f| f.sync_all()).map_err(io_err)?;
    #[cfg(not(unix))]
    let _ = dir;
    Ok(())
}
fn atomic_write(path: &Path, bytes: &[u8]) -> Result<()> {
    regular(path)?;
    let dir = path.parent().ok_or_else(denied)?;
    let (tmp, mut file) = loop {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!(".tmp-{}-{seq}", std::process::id()));
        match OpenOptions::new().write(true).create_new(true).open(&tmp) {
            Ok(f) => break (tmp, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(io_err(e)),
        }
    };
    let written = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let committed = written.and_then(|_| fs::rename(&tmp, path));
    if let Err(e) = committed { let _ = fs::remove_file(&tmp); return Err(io_err(e)); }
    // If syncing the directory fails, do not garbage-collect old blobs.
    sync_dir(dir)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Kind { String, Json, Buffer, Instance, Instances }
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Entry { kind: Kind, blob: String, size: usize }
#[derive(Debug, Serialize, Deserialize)]
struct Index { schema_version: u32, entries: BTreeMap<String, Entry> }
impl Default for Index {
    fn default() -> Self { Self { schema_version: SCHEMA, entries: BTreeMap::new() } }
}
fn valid_digest(s: &str) -> bool { s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) }
fn key_ok(s: &str) -> bool { !s.is_empty() && s.len() <= MAX_KEY }
fn read_index(dir: &Path) -> Result<Index> {
    let Some(bytes) = read_limited(&dir.join("meta.json"), MAX_INDEX)? else { return Ok(Index::default()); };
    let index: Index = serde_json::from_slice(&bytes).map_err(corrupt)?;
    if index.schema_version != SCHEMA { return Err(corrupt("unsupported storage schema version")); }
    let total = index.entries.values().try_fold(0usize, |n, e| n.checked_add(e.size));
    if index.entries.len() > MAX_KEYS || total.is_none_or(|n| n > QUOTA)
        || index.entries.iter().any(|(k, e)| !key_ok(k) || !valid_digest(&e.blob)) {
        return Err(corrupt("invalid storage index"));
    }
    Ok(index)
}
fn blob_path(dir: &Path, digest: &str) -> PathBuf { dir.join(format!("{digest}.bin")) }
fn get_blob(dir: &Path, e: &Entry) -> Result<Vec<u8>> {
    let bytes = read_limited(&blob_path(dir, &e.blob), e.size)?.ok_or_else(|| corrupt("missing blob"))?;
    if bytes.len() != e.size || blake3::hash(&bytes).to_hex().as_str() != e.blob.as_str() {
        return Err(corrupt("blob checksum or length mismatch"));
    }
    Ok(bytes)
}
fn write_index(dir: &Path, index: &Index) -> Result<()> {
    let bytes = serde_json::to_vec(index).map_err(corrupt)?;
    if bytes.len() > MAX_INDEX { return Err(full()); }
    atomic_write(&dir.join("meta.json"), &bytes)?;
    // Garbage collection only after the new index is durable. Unknown files
    // are never removed. A crash between blob and index commits leaves an
    // unreferenced blob which the next successful mutation can reclaim.
    let keep: BTreeSet<&str> = index.entries.values().map(|e| e.blob.as_str()).collect();
    if let Ok(files) = fs::read_dir(dir) {
        for item in files.flatten() {
            let name = item.file_name();
            let Some(name) = name.to_str() else { continue; };
            let old_blob = name.strip_suffix(".bin").is_some_and(|h| valid_digest(h) && !keep.contains(h));
            let old_temp = name.strip_prefix(".tmp-").is_some_and(|s| {
                s.split_once('-').is_some_and(|(a,b)| !a.is_empty() && !b.is_empty() && a.bytes().all(|c| c.is_ascii_digit()) && b.bytes().all(|c| c.is_ascii_digit()))
            });
            if (old_blob || old_temp) && item.file_type().is_ok_and(|t| t.is_file()) {
                if let Err(e) = fs::remove_file(item.path()) { log::warn!("PluginStorage cleanup: {e}"); }
            }
        }
    }
    Ok(())
}
fn set_blob(dir: &Path, index: &mut Index, key: String, kind: Kind, bytes: &[u8]) -> Result<()> {
    let used: usize = index.entries.iter().filter(|(k, _)| **k != key).map(|(_, e)| e.size).sum();
    if bytes.len() > QUOTA.saturating_sub(used) || (!index.entries.contains_key(&key) && index.entries.len() >= MAX_KEYS) { return Err(full()); }
    let blob = blake3::hash(bytes).to_hex().to_string();
    let entry = Entry { kind, blob, size: bytes.len() };
    let path = blob_path(dir, &entry.blob);
    if regular(&path)? { get_blob(dir, &entry)?; } else { atomic_write(&path, bytes)?; }
    // An identical value does not require another durable index commit.
    // Verify the existing blob above even on the no-op path.
    if index.entries.get(&key).is_some_and(|old| old.kind == kind && old.blob == entry.blob && old.size == entry.size) {
        return Ok(());
    }
    index.entries.insert(key, entry);
    write_index(dir, index)
}
fn open_dir(root: &Path, user: u64, id: &StorageId) -> Result<PathBuf> {
    let account = root.join(user.to_string());
    if let StorageId::Cloud(asset_id) = id {
        if *asset_id == 0 { return Err(denied()); }
        let installed = account.join("InstalledPlugins");
        ensure_dir(&installed)?;
        if let Some(bytes) = read_limited(&installed.join("PluginMetadata.json"), MAX_INDEX)? {
            let meta: crate::plugin_store::Metadata = serde_json::from_slice(&bytes).map_err(corrupt)?;
            if meta.uninstalled.contains(asset_id) { return Err(denied()); }
        }
    }
    let dir = id.path(&account);
    let relative = dir.strip_prefix(&account).map_err(|_| denied())?;
    let mut current = account;
    for part in relative.components() {
        if !matches!(part, std::path::Component::Normal(_)) { return Err(denied()); }
        current.push(part.as_os_str());
        ensure_dir(&current)?;
    }
    Ok(dir)
}

// Weak keys bind host-created environments to the plugin's root. Checking
// the call environment prevents a leaked Plugin receiver or a forged script
// global from silently selecting another namespace. This is not a sandbox
// against arbitrary cross-plugin code execution in the shared Luau VM.
struct Environments(Table);
pub(crate) fn register_env(lua: &Lua, env: &Table, root: Ref) -> mlua::Result<()> {
    if lua.app_data_ref::<Environments>().is_none() {
        let table = lua.create_table()?;
        let mt = lua.create_table()?;
        mt.raw_set("__mode", "k")?;
        table.set_metatable(Some(mt))?;
        lua.set_app_data(Environments(table));
    }
    let table = lua.app_data_ref::<Environments>().ok_or_else(|| mlua::Error::from(denied()))?.0.clone();
    table.raw_set(env.clone(), inst_value(lua, root)?)
}
fn caller(lua: &Lua, this: Ref) -> Result<(u64, StorageId)> {
    let table = lua.app_data_ref::<Environments>().ok_or_else(denied)?.0.clone();
    let mut owner = None;
    for level in 0..32 {
        match lua.inspect_stack(level, |d| d.function().environment()) {
            Some(Some(env)) => {
                let v: Value = table.raw_get(env).map_err(|_| denied())?;
                if let Some(root) = opt_inst(&v) { owner = Some(root); break; }
            }
            Some(None) => (),
            None => break,
        }
    }
    if owner != Some(this) { return Err(denied()); }
    let vm = lua.app_data_ref::<super::vm::PluginVm>().ok_or_else(denied)?;
    let p = vm.by_root(this).ok_or_else(denied)?;
    if security::current(lua) != p.identity || p.storage_user != super::settings::user_id() { return Err(denied()); }
    Ok((p.storage_user, p.storage_id.clone().ok_or_else(denied)?))
}

fn read_key(args: &MultiValue) -> Result<String> {
    let Some(Value::String(s)) = args.get(1) else { return Err(unsupported("key must be a UTF-8 string")); };
    let key = s.to_str().map_err(unsupported)?.to_string();
    if !key_ok(&key) { return Err(unsupported("key must contain 1–256 UTF-8 bytes")); }
    Ok(key)
}
struct Budget { nodes: usize, bytes: usize }
impl Budget {
    fn add(&mut self, bytes: usize) -> Result<()> {
        self.nodes += 1;
        self.bytes = self.bytes.checked_add(bytes).ok_or_else(full)?;
        if self.nodes > MAX_NODES || self.bytes > QUOTA { return Err(full()); }
        Ok(())
    }
}
fn json_value(v: Value, depth: usize, budget: &mut Budget) -> Result<Json> {
    if depth > MAX_DEPTH { return Err(unsupported("cyclic or deeply nested table")); }
    budget.add(16)?;
    match v {
        Value::Boolean(b) => Ok(Json::Bool(b)),
        Value::Integer(i) => Ok(Json::from(i)),
        Value::Number(n) => serde_json::Number::from_f64(n).map(Json::Number).ok_or_else(|| unsupported("non-finite number")),
        Value::String(s) => {
            let s = s.to_str().map_err(unsupported)?;
            budget.add(s.len())?;
            Ok(Json::String(s.to_string()))
        }
        Value::Table(t) => {
            let mut map = serde_json::Map::new();
            let mut array = BTreeMap::new();
            for pair in t.pairs::<Value, Value>() {
                let (k, v) = pair.map_err(unsupported)?;
                match k {
                    Value::String(s) => {
                        let s = s.to_str().map_err(unsupported)?;
                        budget.add(s.len())?;
                        map.insert(s.to_string(), json_value(v, depth + 1, budget)?);
                    }
                    Value::Integer(i) if i > 0 && i as u64 <= MAX_NODES as u64 => {
                        array.insert(i as usize, json_value(v, depth + 1, budget)?);
                    }
                    _ => return Err(unsupported("table keys must be strings or dense array indices")),
                }
            }
            if array.is_empty() { return Ok(Json::Object(map)); }
            if !map.is_empty() || array.keys().copied().ne(1..=array.len()) {
                return Err(unsupported("mixed or sparse tables are not supported"));
            }
            Ok(Json::Array(array.into_values().collect()))
        }
        _ => Err(unsupported(v.type_name())),
    }
}
struct LimitedBytes(Vec<u8>);
impl Write for LimitedBytes {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.len() > QUOTA.saturating_sub(self.0.len()) { return Err(io::Error::other("storage quota exceeded")); }
        self.0.extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> { Ok(()) }
}
fn serialize_instances(lua: &Lua, refs: &[Ref]) -> Result<Vec<u8>> {
    let w = world(lua).map_err(unsupported)?;
    let doc = w.d();
    let mut seen = HashSet::new();
    for &r in refs {
        let class = doc.class_of(r).ok_or_else(|| unsupported("destroyed instance"))?;
        if r == doc.dom.root_ref() || rustudio_core::doc::is_service(class.as_str()) || class.as_str() == "Plugin" {
            return Err(unsupported("DataModel, services and Plugin objects cannot be stored"));
        }
        if !seen.insert(r) { return Err(unsupported("duplicate instance roots")); }
    }
    // Nested roots would be serialized twice; reject instead of silently
    // changing the input array's shape or identity.
    for &r in refs {
        let mut parent = doc.dom.get_by_ref(r).ok_or_else(|| unsupported("missing instance"))?.parent();
        while let Some(i) = doc.dom.get_by_ref(parent) {
            if seen.contains(&parent) { return Err(unsupported("overlapping instance roots")); }
            parent = i.parent();
        }
    }
    let mut count = 0usize;
    for &r in refs {
        for i in doc.dom.descendants_of(r) {
            count += 1;
            if count > MAX_NODES { return Err(full()); }
            if i.class.as_str() == "Plugin" || rustudio_core::doc::is_service(i.class.as_str()) {
                return Err(unsupported("protected instance in subtree"));
            }
        }
    }
    let mut bytes = LimitedBytes(Vec::new());
    rbx_binary::to_writer(&mut bytes, &doc.dom, refs).map_err(|e| {
        if e.to_string().contains("storage quota exceeded") { full() } else { unsupported(e) }
    })?;
    Ok(bytes.0)
}
fn encode(lua: &Lua, v: Value) -> Result<(Kind, Vec<u8>)> {
    if let Some(r) = opt_inst(&v) { return Ok((Kind::Instance, serialize_instances(lua, &[r])?)); }
    match v {
        Value::String(s) => {
            let bytes = s.as_bytes();
            if bytes.len() > QUOTA { return Err(full()); }
            Ok((Kind::String, bytes.to_vec()))
        }
        Value::Buffer(b) => {
            if b.len() > QUOTA { return Err(full()); }
            Ok((Kind::Buffer, b.to_vec()))
        }
        Value::Table(ref t) if t.raw_len() > 0 && t.raw_get::<Value>(1).ok().as_ref().and_then(opt_inst).is_some() => {
            let n = t.raw_len();
            if n > MAX_NODES { return Err(full()); }
            let mut refs = Vec::with_capacity(n);
            for i in 1..=n {
                refs.push(opt_inst(&t.raw_get::<Value>(i).map_err(unsupported)?).ok_or_else(|| unsupported("expected dense Instance array"))?);
            }
            let mut count = 0;
            for pair in t.pairs::<Value, Value>() {
                let (k, _) = pair.map_err(unsupported)?;
                if !matches!(k, Value::Integer(i) if i > 0 && i as u64 <= n as u64) { return Err(unsupported("expected dense Instance array")); }
                count += 1;
            }
            if count != n { return Err(unsupported("expected dense Instance array")); }
            Ok((Kind::Instances, serialize_instances(lua, &refs)?))
        }
        v => {
            let j = json_value(v, 0, &mut Budget { nodes: 0, bytes: 0 })?;
            let mut out = LimitedBytes(Vec::new());
            serde_json::to_writer(&mut out, &j).map_err(|e| if e.is_io() { full() } else { unsupported(e) })?;
            Ok((Kind::Json, out.0))
        }
    }
}
fn decode(lua: &Lua, kind: Kind, bytes: Vec<u8>) -> mlua::Result<Value> {
    match kind {
        Kind::String => Ok(Value::String(lua.create_string(bytes)?)),
        Kind::Buffer => Ok(Value::Buffer(lua.create_buffer(bytes)?)),
        Kind::Json => {
            let j: Json = serde_json::from_slice(&bytes).map_err(corrupt)?;
            super::settings::from_json(lua, &j)
        }
        Kind::Instance | Kind::Instances => {
            let dom = rbx_binary::from_reader(std::io::Cursor::new(bytes)).map_err(corrupt)?;
            let roots = dom.root().children().to_vec();
            if roots.is_empty() || (matches!(kind, Kind::Instance) && roots.len() != 1) { return Err(corrupt("unexpected instance root count").into()); }
            if dom.descendants_of(dom.root_ref()).skip(1).take(MAX_NODES + 1).count() > MAX_NODES { return Err(full().into()); }
            if dom.descendants_of(dom.root_ref()).skip(1).any(|i| i.class.as_str() == "Plugin" || i.class.as_str() == "DataModel" || rustudio_core::doc::is_service(i.class.as_str())) {
                return Err(corrupt("protected instance in stored tree").into());
            }
            let copies = {
                let mut w = world(lua)?;
                let doc = w.dm();
                let refs = dom.clone_multiple_into_external(&roots, &mut doc.dom);
                for &r in &refs { doc.mark_tree(r); }
                refs
            };
            if matches!(kind, Kind::Instance) { return inst_value(lua, copies[0]); }
            let table = lua.create_table()?;
            for (i, r) in copies.into_iter().enumerate() { table.raw_set(i + 1, inst_value(lua, r)?)?; }
            Ok(Value::Table(table))
        }
    }
}

// Only owned Rust data crosses the worker boundary. Lua values, the live DOM,
// and the plugin VM always stay on the editor thread.
struct Request {
    root: PathBuf,
    user: u64,
    id: StorageId,
    op: Operation,
}
enum Operation {
    Set(String, Kind, Vec<u8>),
    Remove(String),
    Get(String),
    Keys,
    Clear,
}
enum Reply {
    Empty,
    Missing,
    Value(Kind, Vec<u8>),
    Keys(Vec<String>),
}

fn prepare(lua: &Lua, this: Ref, name: &str, args: &MultiValue) -> mlua::Result<Request> {
    let (user, id) = caller(lua, this)?;
    let op = match name {
        "SetStorage" => {
            let key = read_key(args)?;
            let value = args.get(2).cloned().unwrap_or(Value::Nil);
            if value.is_nil() { Operation::Remove(key) }
            else {
                let (kind, bytes) = encode(lua, value)?;
                Operation::Set(key, kind, bytes)
            }
        }
        "RemoveStorage" => Operation::Remove(read_key(args)?),
        "GetStorage" => Operation::Get(read_key(args)?),
        "GetStorageKeys" => Operation::Keys,
        "ClearStorage" => Operation::Clear,
        _ => return Err(unsupported("unknown storage operation").into()),
    };
    Ok(Request { root: super::settings::data_root(), user, id, op })
}

fn execute(request: Request) -> Result<Reply> {
    let Request { root, user, id, op } = request;
    let _lock = lock_account(&root, user)?;
    let dir = open_dir(&root, user, &id)?;
    let mut index = read_index(&dir)?;
    match op {
        Operation::Set(key, kind, bytes) => {
            set_blob(&dir, &mut index, key, kind, &bytes)?;
            Ok(Reply::Empty)
        }
        Operation::Remove(key) => {
            if index.entries.remove(&key).is_some() { write_index(&dir, &index)?; }
            Ok(Reply::Empty)
        }
        Operation::Get(key) => {
            let Some(e) = index.entries.get(&key) else { return Ok(Reply::Missing); };
            Ok(Reply::Value(e.kind, get_blob(&dir, e)?))
        }
        Operation::Keys => Ok(Reply::Keys(index.entries.into_keys().collect())),
        Operation::Clear => {
            if !index.entries.is_empty() {
                index.entries.clear();
                write_index(&dir, &index)?;
            }
            Ok(Reply::Empty)
        }
    }
}

fn reply_value(lua: &Lua, reply: Reply) -> mlua::Result<Value> {
    match reply {
        Reply::Empty | Reply::Missing => Ok(Value::Nil),
        Reply::Value(kind, bytes) => decode(lua, kind, bytes),
        Reply::Keys(keys) => Ok(Value::Table(lua.create_sequence_from(keys)?)),
    }
}

pub(crate) fn call(lua: &Lua, this: Ref, name: &str, args: &MultiValue) -> mlua::Result<MultiValue> {
    let reply = execute(prepare(lua, this, name, args)?)?;
    if matches!(&reply, Reply::Empty) { return Ok(MultiValue::new()); }
    Ok(MultiValue::from_iter([reply_value(lua, reply)?]))
}

// A bounded number of pending operations, including completed replies not
// yet consumed by Luau. Dropping a coroutine releases its half of the permit;
// the worker retains the other until its disk transaction finishes.
const MAX_ASYNC_JOBS: usize = 8;
static ASYNC_JOBS: AtomicUsize = AtomicUsize::new(0);
struct JobPermit;
impl JobPermit {
    fn acquire() -> Result<Arc<Self>> {
        ASYNC_JOBS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |n| {
            (n < MAX_ASYNC_JOBS).then_some(n + 1)
        }).map_err(|_| err("StorageBusy", "too many pending storage operations"))?;
        Ok(Arc::new(Self))
    }
}
impl Drop for JobPermit {
    fn drop(&mut self) { ASYNC_JOBS.fetch_sub(1, Ordering::AcqRel); }
}

fn start_async(lua: &Lua, name: &str, args: MultiValue) -> mlua::Result<mlua::Function> {
    let this = args.get(0).and_then(opt_inst).ok_or_else(denied)?;
    let permit = JobPermit::acquire()?;
    let request = prepare(lua, this, name, &args)?;
    let user = request.user;
    let id = request.id.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    let worker_permit = Arc::clone(&permit);
    std::thread::Builder::new().name("plugin-storage".into()).spawn(move || {
        let _permit = worker_permit;
        let _ = tx.send(execute(request));
    }).map_err(io_err)?;
    let permit = std::cell::RefCell::new(Some(permit));
    lua.create_function(move |lua, ()| {
        // Recheck authority before exposing a completed read to Lua.
        if caller(lua, this)? != (user, id.clone()) { return Err(denied().into()); }
        match rx.try_recv() {
            Ok(result) => {
                permit.borrow_mut().take();
                Ok((true, reply_value(lua, result?)?))
            }
            Err(mpsc::TryRecvError::Empty) => Ok((false, Value::Nil)),
            Err(mpsc::TryRecvError::Disconnected) => {
                permit.borrow_mut().take();
                Err(err("StorageIO", "storage worker disconnected").into())
            }
        }
    })
}

// Use the host's existing yielding-method mechanism. No scheduler, runtime,
// VM or engine changes: task.wait() returns control to the editor each frame.
const ASYNC_CODE: &str = r#"
local start = ...
local wait = task.wait
local function method(name)
    return function(self, ...)
        local poll = start(name, self, ...)
        while true do
            local done, value = poll()
            if done then return value end
            wait()
        end
    end
end
local M = __rs_lua_methods
M.SetStorageAsync = method("SetStorage")
M.GetStorageAsync = method("GetStorage")
M.RemoveStorageAsync = method("RemoveStorage")
M.GetStorageKeysAsync = method("GetStorageKeys")
M.ClearStorageAsync = method("ClearStorage")
"#;

pub(crate) fn install(lua: &Lua) -> mlua::Result<()> {
    if lua.globals().get::<Value>("__rs_lua_methods")?.is_table() {
        let start = lua.create_function(|lua, mut args: MultiValue| {
            let Some(Value::String(name)) = args.pop_front() else { return Err(denied().into()); };
            let name = name.to_str()?;
            start_async(lua, &name, args)
        })?;
        lua.load(ASYNC_CODE).set_name("=rustudio.plugin_storage_async").call::<()>(start)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_root(label: &str) -> PathBuf {
        let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("rustudio-storage-{label}-{}-{n}", std::process::id()))
    }

    #[test]
    fn plugin_storage_disk_round_trip_and_corruption() {
        let root = test_root("roundtrip");
        let a = StorageId::named("local", b"/plugins/a.lua");
        let b = StorageId::named("local", b"/plugins/b.lua");
        let lock = lock_account(&root, 42).unwrap();
        let da = open_dir(&root, 42, &a).unwrap();
        let db = open_dir(&root, 42, &b).unwrap();
        assert_ne!(da, db);
        let mut ia = read_index(&da).unwrap();
        let mut ib = read_index(&db).unwrap();
        set_blob(&da, &mut ia, "foo".into(), Kind::Json, b"123").unwrap();
        set_blob(&db, &mut ib, "foo".into(), Kind::Json, b"456").unwrap();
        let data = (0..1024 * 1024).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        set_blob(&da, &mut ia, "bytes".into(), Kind::Buffer, &data).unwrap();
        drop(lock);
        let lock = lock_account(&root, 42).unwrap();
        let ia = read_index(&da).unwrap();
        let ib = read_index(&db).unwrap();
        assert_eq!(get_blob(&da, &ia.entries["foo"]).unwrap(), b"123");
        assert_eq!(get_blob(&db, &ib.entries["foo"]).unwrap(), b"456");
        assert_eq!(get_blob(&da, &ia.entries["bytes"]).unwrap(), data);
        fs::write(blob_path(&da, &ia.entries["foo"].blob), b"124").unwrap();
        assert_eq!(get_blob(&da, &ia.entries["foo"]).unwrap_err().0, "Corrupted");
        fs::write(da.join("meta.json"), b"{invalid").unwrap();
        assert_eq!(read_index(&da).unwrap_err().0, "Corrupted");
        drop(lock);
        fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn plugin_storage_identical_write_skips_index_replacement() {
        let root = test_root("no-op");
        let lock = lock_account(&root, 0).unwrap();
        let dir = open_dir(&root, 0, &StorageId::named("local", b"no-op")).unwrap();
        let mut index = Index::default();
        set_blob(&dir, &mut index, "key".into(), Kind::String, b"same").unwrap();
        // Retain a hard link to the original index. Atomic replacement would
        // change its inode rather than update this link.
        let meta = dir.join("meta.json");
        let link = dir.join("index-test-link");
        fs::hard_link(&meta, &link).unwrap();
        set_blob(&dir, &mut index, "key".into(), Kind::String, b"same").unwrap();
        #[cfg(unix)] {
            use std::os::unix::fs::MetadataExt;
            assert_eq!(fs::metadata(&meta).unwrap().ino(), fs::metadata(&link).unwrap().ino());
        }
        assert_eq!(get_blob(&dir, &index.entries["key"]).unwrap(), b"same");
        drop(lock);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn plugin_storage_quota_and_atomic_replacement() {
        let root = test_root("quota");
        let lock = lock_account(&root, 0).unwrap();
        let dir = open_dir(&root, 0, &StorageId::named("local", b"test")).unwrap();
        let mut index = Index::default();
        set_blob(&dir, &mut index, "key".into(), Kind::String, b"old").unwrap();
        let old = blob_path(&dir, &index.entries["key"].blob);
        set_blob(&dir, &mut index, "key".into(), Kind::String, b"new").unwrap();
        assert!(!old.exists());
        index.entries.insert("large".into(), Entry { kind: Kind::Buffer, blob: "0".repeat(64), size: QUOTA - 3 });
        assert_eq!(set_blob(&dir, &mut index, "key".into(), Kind::String, b"too long").unwrap_err().0, "StorageFull");
        let mut reopened = read_index(&dir).unwrap();
        assert_eq!(get_blob(&dir, &reopened.entries["key"]).unwrap(), b"new");
        reopened.entries.clear();
        write_index(&dir, &reopened).unwrap();
        assert!(read_index(&dir).unwrap().entries.is_empty());
        drop(lock);
        fs::remove_dir_all(root).unwrap();
    }
}
