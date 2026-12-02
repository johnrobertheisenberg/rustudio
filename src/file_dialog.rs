//! Native file dialogs that don't block the UI thread.
//!
//! rfd's blocking `FileDialog` stalls the event loop for as long as the
//! dialog is open, so the window stops answering the compositor's pings and
//! the desktop offers to kill rustudio ("rustudio is not responding:
//! Terminate / Wait"). Here the dialog is rfd's `AsyncFileDialog`, created
//! on the UI thread (macOS needs that) and awaited on a worker thread; the
//! app keeps drawing and picks the answer up with [`Dialogs::poll`].

use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, TryRecvError};

use rbx_dom_weak::types::Ref;

/// What the chosen path is for.
#[derive(Clone, Debug, PartialEq)]
pub enum Purpose {
    OpenPlace,
    OpenFolder,
    SaveAs,
    InsertModel,
    /// The selection when the dialog opened.
    SaveSelection { selection: Vec<Ref>, document: u64 },
    ExportObj { selection: Vec<Ref>, document: u64 },
    ExportGltf { selection: Vec<Ref>, document: u64 },
    /// Plugins > Save as Local Plugin: the selection when the dialog opened.
    SaveLocalPlugin(Vec<Ref>),
    /// Save as Project Folder: the "Create in" folder.
    ProjectParent,
    /// Terrain Editor > Import: a heightmap (true) or colormap image.
    TerrainImage { height: bool },
    /// File Sync: the project to attach.
    FileSyncProject,
    /// Asset Manager > Import: one or more local files to import/upload.
    AssetManagerImport,
    /// Start Page > Open a Template > Edit: a place file to add as a template.
    TemplateAdd,
    /// … an image for one of the person's templates (by key).
    TemplateThumb(String),
    /// … another place file for one of the person's templates.
    TemplateReplace(String),
    /// A modular native plugin's file picker / save dialog (routed back to
    /// `NativePlugin::on_file_dialog(tag, path, ctx)`).
    NativePlugin { plugin_id: String, tag: String },
    /// Experience Settings > Basic Info > Upload Game Icon.
    GameSettingsIcon,
    /// Experience Settings > Basic Info > Add Screenshot.
    GameSettingsThumbnail,
}

pub enum Kind {
    PickFile,
    PickFolder,
    SaveFile,
}

#[derive(Default)]
pub struct Dialogs {
    pending: Option<(Purpose, Receiver<Option<PathBuf>>)>,
    pending_multi: Option<(Purpose, Receiver<Vec<PathBuf>>)>,
    #[cfg(target_arch = "wasm32")]
    pending_bytes: Option<(Purpose, Receiver<Option<(String, Vec<u8>)>>)>,
    /// Repainted when a dialog closes (the UI may be idle meanwhile).
    pub ctx: Option<egui::Context>,
}

impl Dialogs {
    pub fn new(ctx: egui::Context) -> Self {
        Self {
            pending: None,
            pending_multi: None,
            #[cfg(target_arch = "wasm32")]
            pending_bytes: None,
            ctx: Some(ctx),
        }
    }

    /// A dialog is open.
    pub fn busy(&self) -> bool {
        #[cfg(target_arch = "wasm32")]
        if self.pending_bytes.is_some() {
            return true;
        }
        self.pending.is_some() || self.pending_multi.is_some()
    }

    /// Opens `dialog`; false (and nothing happens) while another is open.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start(&mut self, purpose: Purpose, dialog: rfd::AsyncFileDialog, kind: Kind) -> bool {
        if self.busy() {
            return false;
        }
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        type Fut = std::pin::Pin<Box<dyn std::future::Future<Output = Option<rfd::FileHandle>> + Send>>;
        let fut: Fut = match kind {
            Kind::PickFile => Box::pin(dialog.pick_file()),
            Kind::PickFolder => Box::pin(dialog.pick_folder()),
            Kind::SaveFile => Box::pin(dialog.save_file()),
        };
        let spawned = std::thread::Builder::new().name("file-dialog".into()).spawn(move || {
            let path = pollster::block_on(fut).map(|h| h.path().to_path_buf());
            let _ = tx.send(path);
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
        if spawned.is_err() {
            return false;
        }
        self.pending = Some((purpose, rx));
        true
    }

    /// Opens a browser file picker on `wasm32`, reading the selected file's bytes.
    #[cfg(target_arch = "wasm32")]
    pub fn start(&mut self, purpose: Purpose, dialog: rfd::AsyncFileDialog, kind: Kind) -> bool {
        if self.busy() || !matches!(kind, Kind::PickFile) {
            return false;
        }
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let picked = match dialog.pick_file().await {
                Some(handle) => {
                    let name = handle.file_name();
                    let bytes = handle.read().await;
                    Some((name, bytes))
                }
                None => None,
            };
            let _ = tx.send(picked);
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
        self.pending_bytes = Some((purpose, rx));
        true
    }

    /// Opens a multi-file picker dialog.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_multi(&mut self, purpose: Purpose, dialog: rfd::AsyncFileDialog) -> bool {
        if self.busy() {
            return false;
        }
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        let spawned = std::thread::Builder::new().name("file-dialog-multi".into()).spawn(move || {
            let paths = pollster::block_on(dialog.pick_files())
                .map(|hs| hs.into_iter().map(|h| h.path().to_path_buf()).collect())
                .unwrap_or_default();
            let _ = tx.send(paths);
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
        if spawned.is_err() {
            return false;
        }
        self.pending_multi = Some((purpose, rx));
        true
    }

    #[cfg(target_arch = "wasm32")]
    pub fn start_multi(&mut self, _purpose: Purpose, _dialog: rfd::AsyncFileDialog) -> bool {
        false
    }

    #[cfg(target_arch = "wasm32")]
    pub fn start_dropped(&mut self, file: std::sync::Arc<dyn egui::DroppedFile + Send + Sync>) {
        if self.busy() {
            return;
        }
        let (tx, rx) = channel();
        let ctx = self.ctx.clone();
        wasm_bindgen_futures::spawn_local(async move {
            let name = file
                .path()
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "place.rbxl".to_string());
            let picked = match file.bytes_async().await {
                Ok(bytes) => Some((name, bytes)),
                Err(_) => None,
            };
            let _ = tx.send(picked);
            if let Some(c) = ctx {
                c.request_repaint();
            }
        });
        self.pending_bytes = Some((Purpose::OpenPlace, rx));
    }

    #[cfg(target_arch = "wasm32")]
    pub fn poll_bytes(&mut self) -> Option<(Purpose, Option<(String, Vec<u8>)>)> {
        let (_, rx) = self.pending_bytes.as_ref()?;
        let got = match rx.try_recv() {
            Ok(v) => v,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.pending_bytes.take().map(|(purpose, _)| (purpose, got))
    }

    /// The finished dialog's purpose and path (None: cancelled).
    pub fn poll(&mut self) -> Option<(Purpose, Option<PathBuf>)> {
        let (_, rx) = self.pending.as_ref()?;
        let path = match rx.try_recv() {
            Ok(p) => p,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => None,
        };
        self.pending.take().map(|(purpose, _)| (purpose, path))
    }

    /// The finished multi-file dialog's purpose and chosen paths (empty: cancelled).
    pub fn poll_multi(&mut self) -> Option<(Purpose, Vec<PathBuf>)> {
        let (_, rx) = self.pending_multi.as_ref()?;
        let paths = match rx.try_recv() {
            Ok(p) => p,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Vec::new(),
        };
        self.pending_multi.take().map(|(purpose, _)| (purpose, paths))
    }
}

#[cfg(target_arch = "wasm32")]
pub fn download_bytes(filename: &str, bytes: &[u8]) {
    use wasm_bindgen::JsCast;
    let Some(window) = web_sys::window() else { return };
    let Some(document) = window.document() else { return };
    let array = js_sys::Uint8Array::from(bytes);
    let parts = js_sys::Array::new();
    parts.push(&array.buffer());
    let bag = web_sys::BlobPropertyBag::new();
    bag.set_type("application/octet-stream");
    let Ok(blob) = web_sys::Blob::new_with_u8_array_sequence_and_options(&parts, &bag) else {
        return;
    };
    let Ok(url) = web_sys::Url::create_object_url_with_blob(&blob) else {
        return;
    };
    if let Ok(el) = document.create_element("a") {
        if let Ok(anchor) = el.dyn_into::<web_sys::HtmlAnchorElement>() {
            anchor.set_href(&url);
            anchor.set_download(filename);
            anchor.click();
        }
    }
    let _ = web_sys::Url::revoke_object_url(&url);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poll_hands_back_purpose_and_path_once() {
        let mut d = Dialogs::default();
        let (tx, rx) = channel();
        d.pending = Some((Purpose::SaveAs, rx));
        assert!(d.busy() && d.poll().is_none(), "still open");
        tx.send(Some(PathBuf::from("/tmp/x.rbxl"))).unwrap();
        assert_eq!(d.poll(), Some((Purpose::SaveAs, Some(PathBuf::from("/tmp/x.rbxl")))));
        assert!(!d.busy() && d.poll().is_none());
        // A worker that died counts as cancelled.
        let (tx, rx) = channel::<Option<PathBuf>>();
        d.pending = Some((Purpose::OpenPlace, rx));
        drop(tx);
        assert_eq!(d.poll(), Some((Purpose::OpenPlace, None)));
    }
}
