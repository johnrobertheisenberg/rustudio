//! Native editor export jobs. The DOM snapshot preserves instance references;
//! no live document, VM or GPU state is handed to the worker.
use std::{cell::RefCell, fs::{self, OpenOptions}, io::{self, Write}, path::{Path, PathBuf}, sync::{Arc, atomic::{AtomicBool, AtomicU64, Ordering}, mpsc}, time::{Duration, Instant}};
use rbx_dom_weak::types::Ref;
use rustudio_core::doc::Document;
use crate::mesh_export::{MeshExporter, ObjExporter, GltfExporter};

const CANCELLED: &str = "Export cancelled";
const LONG_JOB: Duration = Duration::from_secs(1);
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Copy)]
pub(crate) enum Format { Obj, Gltf, Roblox }
impl Format {
    fn label(self) -> &'static str { match self { Self::Obj => "OBJ", Self::Gltf => "glTF / GLB", Self::Roblox => "Roblox model" } }
}
#[derive(Clone)]
struct Progress { label: String, fraction: Option<f32>, detail: String }
struct Report { message: String, skipped: usize }
enum Event { Progress(Progress), Finished(Result<Report, String>) }
struct Reporter {
    tx: mpsc::Sender<Event>, ctx: egui::Context, cancel: Arc<AtomicBool>,
    last: Option<Instant>, progress: Progress,
}
thread_local! { static REPORTER: RefCell<Option<Reporter>> = const { RefCell::new(None) }; }

pub(crate) fn check() -> Result<(), String> {
    REPORTER.with(|slot| {
        if slot.borrow().as_ref().is_some_and(|r| r.cancel.load(Ordering::Relaxed)) { Err(CANCELLED.into()) } else { Ok(()) }
    })
}
fn due() -> bool {
    REPORTER.with(|s| s.borrow().as_ref().is_some_and(|r| r.last.is_none_or(|last| last.elapsed() >= Duration::from_millis(50))))
}
fn publish(r: &mut Reporter, force: bool) {
    let now = Instant::now();
    if force || r.last.is_none_or(|last| now.duration_since(last) >= Duration::from_millis(50)) {
        let _ = r.tx.send(Event::Progress(r.progress.clone()));
        r.last = Some(now);
        r.ctx.request_repaint();
    }
}
pub(crate) fn phase(label: &str, detail: &str) {
    REPORTER.with(|s| if let Some(r) = s.borrow_mut().as_mut() {
        let changed = r.last.is_none();
        r.progress = Progress { label: label.into(), fraction: None, detail: detail.into() };
        publish(r, changed);
    });
}
pub(crate) fn item(label: &str, detail: &str, done: usize, total: usize) {
    REPORTER.with(|s| if let Some(r) = s.borrow_mut().as_mut() {
        r.progress = Progress { label: label.into(), fraction: (total > 0).then(|| (done as f32 / total as f32).clamp(0.0, 1.0)), detail: format!("{detail} ({done}/{total})") };
        publish(r, false);
    });
}
pub(crate) fn active() -> bool { REPORTER.with(|s| s.borrow().is_some()) }

/// Bounded writes make cancellation effective during large output files, not
/// just between objects. The caller owns the temporary file and its cleanup.
pub(crate) struct CancelWriter<W> { inner: W, label: String, written: usize, total: Option<usize> }
impl<W> CancelWriter<W> {
    pub(crate) fn new(inner: W, label: String, total: Option<usize>) -> Self {
        if let Some(total) = total { item("Writing bytes", &label, 0, total); }
        else { phase("Writing", &label); }
        Self { inner, label, written: 0, total }
    }
}
impl<W: Write> Write for CancelWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        check().map_err(io::Error::other)?;
        let n = self.inner.write(&buf[..buf.len().min(CHUNK)])?;
        self.written = self.written.saturating_add(n);
        if due() {
            if let Some(total) = self.total { item("Writing bytes", &self.label, self.written, total); }
            else { phase("Writing", &format!("{} — {} bytes", self.label, self.written)); }
        }
        Ok(n)
    }
    fn flush(&mut self) -> io::Result<()> { check().map_err(io::Error::other)?; self.inner.flush() }
}

// Use the existing Roblox serializers, with identical root selection and
// extension semantics, but stream to a temporary file instead of truncating
// the destination. No format or plugin API change.
fn roblox(doc: &Document, roots: &[Ref], path: &Path) -> Result<Report, String> {
    check()?;
    let roots = doc.top_level(roots);
    phase("Serializing Roblox model", "Preparing model data");
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let (temp, mut file) = loop {
        check()?;
        let p = path.with_file_name(format!(".rustudio_model_{}_{}.tmp", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
        match OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(f) => break (p, f),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    };
    struct Cleanup(PathBuf);
    impl Drop for Cleanup { fn drop(&mut self) { let _ = fs::remove_file(&self.0); } }
    let _cleanup = Cleanup(temp.clone());
    {
        let mut out = io::BufWriter::with_capacity(CHUNK, CancelWriter::new(&mut file, path.display().to_string(), None));
        if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rbxmx")) {
            rbx_xml::to_writer_default(&mut out, &doc.dom, &roots).map_err(|e| e.to_string())?;
        } else {
            rbx_binary::to_writer(&mut out, &doc.dom, &roots).map_err(|e| e.to_string())?;
        }
        out.flush().map_err(|e| e.to_string())?;
    }
    check()?;
    file.sync_all().map_err(|e| e.to_string())?;
    drop(file);
    check()?;
    fs::rename(&temp, path).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(Report { message: format!("Saved to '{}'", path.display()), skipped: 0 })
}

struct Job {
    rx: mpsc::Receiver<Event>, cancel: Arc<AtomicBool>, started: Instant,
    progress: Progress, format: Format, result: Option<Result<(), String>>,
}
#[derive(Default)]
pub(crate) struct ExportJobs { job: Option<Job> }
impl ExportJobs {
    pub(crate) fn busy(&self) -> bool { self.job.as_ref().is_some_and(|j| j.result.is_none()) }
    pub(crate) fn start(&mut self, doc: &Document, roots: Vec<Ref>, path: PathBuf, format: Format, ctx: egui::Context) -> Result<(), String> {
        if self.busy() { return Err("An export is already running".into()); }
        // WeakDom::clone keeps IDs and the shared property maps. Taking the
        // snapshot on the editor thread is required for a consistent revision.
        let dom = doc.dom.clone();
        let doc_path = doc.path.clone();
        let kind = doc.kind;
        let cloud = doc.cloud.clone();
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let worker_cancel = cancel.clone();
        let initial = Progress { label: "Preparing export".into(), fraction: None, detail: path.display().to_string() };
        let progress = initial.clone();
        std::thread::Builder::new().name("rustudio-export".into()).spawn(move || {
            REPORTER.with(|s| *s.borrow_mut() = Some(Reporter { tx: tx.clone(), ctx: ctx.clone(), cancel: worker_cancel.clone(), last: None, progress }));
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                check()?;
                let mut snapshot = Document::from_weak_dom(dom);
                snapshot.path = doc_path; snapshot.kind = kind; snapshot.cloud = cloud;
                let scale = |key| std::env::var(key).ok().map(|s| s.parse::<f32>().unwrap_or(f32::NAN)).unwrap_or(0.28);
                let report = match format {
                    Format::Obj => (ObjExporter { meters_per_stud: scale("RUSTUDIO_OBJ_METERS_PER_STUD") }).export(&snapshot, &roots, &path),
                    Format::Gltf => (GltfExporter { meters_per_stud: scale("RUSTUDIO_GLTF_METERS_PER_STUD") }).export(&snapshot, &roots, &path),
                    Format::Roblox => return roblox(&snapshot, &roots, &path),
                }?;
                Ok(Report { message: format!("Exported {} objects to {}", report.count, report.path.display()), skipped: report.skipped })
            })).unwrap_or_else(|_| Err("Export worker panicked".into()));
            // A completed atomic rename wins over a late cancellation request.
            let result = result.map_err(|e| if worker_cancel.load(Ordering::Relaxed) { CANCELLED.into() } else { e });
            REPORTER.with(|s| *s.borrow_mut() = None);
            let _ = tx.send(Event::Finished(result));
            ctx.request_repaint();
        }).map_err(|e| format!("Unable to start export worker: {e}"))?;
        self.job = Some(Job { rx, cancel, started: Instant::now(), progress: initial, format, result: None });
        Ok(())
    }
    pub(crate) fn poll(&mut self, ctx: &egui::Context) -> Option<Result<(String, usize), String>> {
        let job = self.job.as_mut()?;
        if job.result.is_some() { return None; }
        loop {
            match job.rx.try_recv() {
                Ok(Event::Progress(p)) => job.progress = p,
                Ok(Event::Finished(result)) => {
                    if let Ok(report) = &result { job.progress.detail = report.message.clone(); }
                    job.result = Some(result.as_ref().map(|_| ()).map_err(|e| e.clone()));
                    return Some(result.map(|r| (r.message, r.skipped)));
                }
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    let error = "Export worker disconnected".to_owned();
                    job.result = Some(Err(error.clone()));
                    return Some(Err(error));
                }
            }
        }
        ctx.request_repaint_after(LONG_JOB);
        None
    }
    fn content(job: &Job, ui: &mut egui::Ui) -> bool {
        let cancelling = job.cancel.load(Ordering::Relaxed);
        ui.label(egui::RichText::new(format!("{} export", job.format.label())).strong());
        match &job.result {
            Some(Ok(())) => { ui.label("Export completed"); ui.label(&job.progress.detail); ui.button("Dismiss").clicked() }
            Some(Err(e)) => {
                if e == CANCELLED { ui.label(CANCELLED); }
                else { ui.colored_label(ui.visuals().error_fg_color, e); }
                ui.button("Dismiss").clicked()
            }
            None => {
                ui.label(if cancelling { "Cancelling…" } else { &job.progress.label });
                ui.label(&job.progress.detail);
                let height = ui.spacing().interact_size.y;
                let radius = ui.visuals().widgets.inactive.corner_radius;
                if let Some(f) = job.progress.fraction {
                    ui.add(egui::ProgressBar::new(f).desired_height(height).corner_radius(radius)
                        .fill(rustudio_engine::theme::ACCENT).show_percentage());
                } else {
                    ui.horizontal(|ui| { ui.add(egui::Spinner::new().size(height)); ui.label("Working…"); });
                }
                if ui.add_enabled(!cancelling, egui::Button::new("Cancel")).clicked() { job.cancel.store(true, Ordering::Relaxed); ui.ctx().request_repaint(); }
                false
            }
        }
    }
    pub(crate) fn inline_visible(&self) -> bool { self.job.as_ref().is_some_and(|j| j.result.is_some() || j.started.elapsed() < LONG_JOB) }
    pub(crate) fn inline(&mut self, ui: &mut egui::Ui) {
        let Some(job) = self.job.as_ref() else { return; };
        if job.result.is_none() && job.started.elapsed() >= LONG_JOB { return; }
        ui.separator();
        if Self::content(job, ui) { self.job = None; }
    }
    pub(crate) fn modal(&mut self, ctx: &egui::Context, force: bool) {
        let Some(job) = self.job.as_ref() else { return; };
        if !force && (job.result.is_some() || job.started.elapsed() < LONG_JOB) { return; }
        let response = egui::Modal::new(egui::Id::new("export_progress")).show(ctx, |ui| {
            ui.set_min_width(ui.spacing().slider_width + ui.spacing().interact_size.x);
            Self::content(job, ui)
        });
        if response.inner { self.job = None; }
    }
}
impl Drop for ExportJobs {
    fn drop(&mut self) { if let Some(job) = &self.job { job.cancel.store(true, Ordering::Relaxed); } }
}

#[cfg(test)]
pub(crate) fn with_test_reporter<T>(cancel: Arc<AtomicBool>, f: impl FnOnce() -> T) -> T {
    let (tx, _rx) = mpsc::channel();
    REPORTER.with(|s| *s.borrow_mut() = Some(Reporter { tx, ctx: egui::Context::default(), cancel, last: None, progress: Progress { label: String::new(), fraction: None, detail: String::new() } }));
    struct Reset;
    impl Drop for Reset { fn drop(&mut self) { REPORTER.with(|s| *s.borrow_mut() = None); } }
    let _reset = Reset;
    f()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn export_writer_checks_cancel_between_chunks() {
        let cancel = Arc::new(AtomicBool::new(false));
        with_test_reporter(cancel.clone(), || {
            let mut data = Vec::new();
            let mut writer = CancelWriter::new(&mut data, "test".into(), Some(CHUNK * 2));
            assert_eq!(writer.write(&vec![1; CHUNK * 2]).unwrap(), CHUNK);
            cancel.store(true, Ordering::Relaxed);
            assert!(writer.write_all(b"not written").is_err());
            drop(writer);
            assert_eq!(data.len(), CHUNK);
        });
    }
    #[test] fn export_roblox_model_cancel_does_not_replace_destination() {
        let path = std::env::temp_dir().join(format!("rustudio-export-cancel-{}-{}.rbxmx", std::process::id(), rbx_dom_weak::types::Ref::new()));
        fs::write(&path, b"existing").unwrap();
        let cancel = Arc::new(AtomicBool::new(true));
        let doc = Document::empty();
        with_test_reporter(cancel, || assert!(roblox(&doc, &[], &path).is_err()));
        assert_eq!(fs::read(&path).unwrap(), b"existing");
        fs::remove_file(path).unwrap();
    }
}
