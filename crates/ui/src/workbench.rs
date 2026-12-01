//! The part workbench: one document, its regeneration, the 3D view, sketch mode and panels.
//!
//! Model edits go through the shared command registry (`tenon_io::cmd::run`), the same commands
//! the CLI and MCP server use. Regeneration runs on the worker thread; the last good scene stays on
//! screen while a new one is computed or when it fails.

use std::path::{Path, PathBuf};

use egui::{Frame, Ui};
use serde_json::{Value, json};
use tenon_kernel::{Kernel, MeshTol};
use tenon_model::worker::{Response, Worker};
use tenon_model::{Document, FeatureId, FeatureKind, FeatureStatus, PlaneRef, Scene, Session, regenerate_with, scene};

use crate::chrome::{Chrome, DOC_TABS_H, RIBBON_H, STATUS_H, TABS_H, TITLE_H};
use crate::commands;
use crate::panels::Panel;
use crate::print_dialog::MeshFile;
use crate::sketcher::SketchMode;
use crate::theme::{self, Tokens};
use crate::viewport::{View, VisualStyle};

/// Platform services the workbench may use (native file dialogs).
#[derive(Default)]
pub struct Services {
    /// Choose a project to open.
    pub pick_open: Option<Box<dyn Fn() -> Option<PathBuf>>>,
    /// Choose a file of another kind to read: `(extension without dot)`.
    pub pick_open_ext: Option<Box<dyn Fn(&str) -> Option<PathBuf>>>,
    /// Choose where to save: `(suggested file name, extension without dot)`.
    pub pick_save: Option<Box<dyn Fn(&str, &str) -> Option<PathBuf>>>,
    /// Choose where to save a file that can be of several kinds: `(suggested file name,
    /// extensions without dots)`. A name given without an extension takes the first.
    pub pick_save_of: Option<Box<dyn Fn(&str, &[&str]) -> Option<PathBuf>>>,
    /// Choose a program (Application Options: where Gmsh and CalculiX are).
    pub pick_program: Option<Box<dyn Fn() -> Option<PathBuf>>>,
}

/// Where geometry comes from.
pub(crate) enum Geo {
    /// A worker thread with its own kernel (the app).
    Worker(Worker),
    /// A kernel on this thread (tests, headless use).
    Sync(Box<dyn Kernel>),
    /// No kernel: the document can be edited but not shown in 3D.
    Off,
}

pub(crate) enum Mode {
    Model,
    Sketch(Box<SketchMode>),
    /// A 3D sketch is being worked in (DEC-136).
    Sketch3d(Box<crate::sketch3d::Sketch3dMode>),
}

/// Commands that replace the open document (or close the app), so ask to save it first.
const REPLACE_DOCUMENT: &[&str] = &[
    "file.new",
    "file.new_sheet_metal",
    "file.new_assembly",
    "file.new_drawing",
    "file.new_drawing_template",
    "file.open",
    "library.new",
    "app.exit",
];

/// Commands whose panels take clicks on the part, and which so have to leave a 2D sketch: a sketch's
/// clicks are its own. (Extrude and the others that make something of the sketch being drawn leave
/// it themselves, knowing which it was.)
const PICK_ON_THE_PART: &[&str] = &[
    "inspect.measure",
    "model.box",
    "model.cylinder",
    "model.sphere",
    "model.torus",
    "model.derive",
    "model.fillet",
    "model.face_fillet",
    "model.chamfer",
    "model.shell",
    "model.draft",
    "model.thread",
    "model.combine",
    "model.split",
    "model.pattern.rect",
    "model.pattern.circular",
    "model.mirror",
    "work.plane",
    "work.axis",
    "work.point",
    "work.ucs",
    "sheet.flange",
    "sheet.hem",
    "sheet.bend",
    "sheet.corner_round",
    "sheet.corner_chamfer",
    "sheet.corner_seam",
    "sheet.rip",
    "sheet.unfold",
    "sheet.refold",
    "sheet.a_side",
];

/// The part workbench.
pub struct Workbench {
    pub(crate) chrome: Chrome,
    /// The part being modelled (in an assembly: the part edited in place, or an empty one).
    pub(crate) session: Session,
    pub(crate) geo: Geo,
    pub(crate) scene: Scene,
    pub(crate) scene_seq: u64,
    /// The tree of boxes over the bodies shown, for finding what is under the pointer, and the
    /// scene it is of ([`Workbench::body_tree`]).
    pub(crate) pick_tree: std::cell::RefCell<Option<(u64, std::sync::Arc<tenon_render::pick::Bodies>)>>,
    pub(crate) shown: Option<Document>,
    /// Document revision and open panel the shown document was made from: when neither
    /// changed, nothing needs comparing.
    pub(crate) shown_key: Option<u64>,
    /// The open assembly, if the workbench is in the assembly environment.
    pub(crate) asm: Option<Box<crate::assembly::AsmDoc>>,
    /// The open drawing, if the workbench is in the drawing environment (or editing one of its
    /// models).
    pub(crate) drw: Option<Box<crate::drawing::DrwDoc>>,
    /// Rebuild All: the next regeneration starts from scratch.
    rebuild_all: bool,
    /// The document revision last sent to the worker (a change of it is an edit, not a preview).
    sent_revision: Option<u64>,
    seq: u64,
    pub(crate) waiting: bool,
    /// Scenes are kept between runs of the program ([`Workbench::keep_scenes`]).
    pub(crate) scenes_kept: bool,
    /// How many parts have been shown from what was kept of them (tests).
    pub(crate) early_scenes: u64,
    pub(crate) regen_note: Option<String>,
    /// The feature failure the status bar shows, until a rebuild without it.
    failure_shown: Option<String>,
    pub(crate) view: View,
    pub(crate) mode: Mode,
    pub(crate) panel: Option<Panel>,
    /// The Stress Analysis environment, while it is entered.
    pub(crate) analysis: Option<crate::analysis::Env>,
    pub(crate) status: String,
    pub(crate) status_error: bool,
    pub(crate) path: Option<PathBuf>,
    /// How far the work feature's panel had got when the status bar last said what to do.
    pub(crate) work_said: Option<(crate::work::WorkMethod, usize)>,
    pub(crate) services: Services,
    exit: bool,
    pub(crate) step_seq: u64,
    /// The control port, when it was asked for (`tenon --control`): a running Tenon driven
    /// from outside ([`crate::control`]).
    pub(crate) control: Option<crate::control::Control>,
    /// The number of the frame the control port's requests are being taken in.
    pub(crate) control_frame: u64,
    /// The frame in which a control port step last changed or opened an assembly or a drawing.
    pub(crate) control_touched: u64,
    step_export: Option<(u64, PathBuf)>,
    /// Mesh exports and print checks sent to the worker, by request.
    pub(crate) part_jobs: std::collections::BTreeMap<u64, crate::print_dialog::PartJob>,
    /// A study being worked out for the control port.
    pub(crate) port_run: Option<crate::results::PortRun>,
    /// As the last frame ended, a text field had the keys or a menu was open. (Asked of the frame
    /// before: by the time a frame begins, Esc has already taken the focus from a field.)
    pub(crate) keys_elsewhere: bool,
    /// What a shape of a study hangs on, of a revision of the part: `shape_basis`.
    pub(crate) shape_basis_memo: std::cell::Cell<Option<(u64, tenon_model::study::StudyId, u64)>>,
    /// What results hang on, at a revision.
    pub(crate) results_basis_memo: std::cell::Cell<Option<(u64, u64)>>,
    /// The last modelling or sketch command (for "Repeat").
    pub(crate) last_command: Option<&'static str>,
    /// OK, Cancel or Apply asked for from outside the open panel (properties, radial menu).
    pub(crate) panel_request: Option<crate::panels::PanelRequest>,
    /// A sketch tool to start once the sketch being created exists.
    pub(crate) pending_tool: Option<&'static str>,
    /// Start 2D Sketch is waiting for a plane or planar face to be picked.
    pub(crate) pick_plane: bool,
    /// Parameter values by name for the document revision they were computed at.
    pub(crate) param_env: (u64, std::sync::Arc<std::collections::BTreeMap<String, f64>>),
    /// Equations typed into the open feature panel's fields.
    pub(crate) panel_eqs: crate::properties::Equations,
    /// The Parameters dialog's list and the document revision it was made at.
    pub(crate) params_list: (u64, serde_json::Value),
    /// Regeneration checkpoints for the kernel on this thread (headless use).
    sync_cache: tenon_model::RegenCache,
    /// The part last regenerated on this thread (headless use), for measuring.
    sync_regen: tenon_model::Regen,
    /// Where unsaved work is kept against a crash (DEC-033), once the app gives a place.
    pub(crate) recovery: Option<crate::recovery::Recovery>,
    /// Work a Tenon that did not close properly left, offered back.
    pub(crate) recover_offer: Option<crate::recovery::Offer>,
    /// Seconds between autosaves.
    pub(crate) autosave_seconds: f64,
    /// A lost reference being repaired from the viewport (DEC-034).
    pub(crate) repair: Option<crate::repair_ui::RepairMode>,
    /// What the window has been asked to run (tests: what a click on an entry came to).
    #[cfg(test)]
    pub(crate) ran: Vec<String>,
}

impl Workbench {
    fn with_geo(geo: Geo, services: Services) -> Self {
        Workbench {
            chrome: Chrome::default(),
            session: Session::default(),
            geo,
            scene: Scene::default(),
            scene_seq: 0,
            pick_tree: std::cell::RefCell::new(None),
            shown: None,
            shown_key: None,
            asm: None,
            drw: None,
            rebuild_all: false,
            sent_revision: None,
            seq: 0,
            waiting: false,
            scenes_kept: false,
            early_scenes: 0,
            regen_note: None,
            failure_shown: None,
            view: View::default(),
            mode: Mode::Model,
            panel: None,
            analysis: None,
            status: "Ready. Start 2D Sketch (S) to begin a part.".into(),
            status_error: false,
            path: None,
            work_said: None,
            services,
            exit: false,
            step_seq: 0,
            control: None,
            control_frame: 0,
            control_touched: 0,
            step_export: None,
            part_jobs: Default::default(),
            port_run: None,
            keys_elsewhere: false,
            shape_basis_memo: std::cell::Cell::new(None),
            results_basis_memo: std::cell::Cell::new(None),
            last_command: None,
            panel_request: None,
            pending_tool: None,
            pick_plane: false,
            param_env: (0, Default::default()),
            panel_eqs: Default::default(),
            params_list: (0, serde_json::Value::Null),
            sync_cache: Default::default(),
            sync_regen: Default::default(),
            recovery: None,
            recover_offer: None,
            autosave_seconds: crate::recovery::AUTOSAVE_SECONDS,
            repair: None,
            #[cfg(test)]
            ran: Vec::new(),
        }
    }

    /// The app: regeneration on a worker thread with the kernel `make_kernel` creates there.
    /// `waker` is called when results arrive (e.g. to repaint).
    pub fn new(make_kernel: impl FnOnce() -> Box<dyn Kernel> + Send + 'static, waker: Option<Box<dyn Fn() + Send>>, services: Services) -> Self {
        tenon_fea::tools::has_options();
        match Worker::spawn(make_kernel, MeshTol::default(), waker) {
            Ok(w) => Self::with_geo(Geo::Worker(w), services),
            Err(e) => {
                let mut wb = Self::with_geo(Geo::Off, services);
                wb.set_error(format!("cannot start the geometry thread: {e}"));
                wb
            }
        }
    }

    /// Regeneration on the calling thread (tests and tools).
    pub fn headless(kernel: Box<dyn Kernel>) -> Self {
        Self::with_geo(Geo::Sync(kernel), Services::default())
    }

    /// No geometry at all (UI tests without a kernel).
    pub fn without_kernel() -> Self {
        Self::with_geo(Geo::Off, Services::default())
    }

    pub fn document(&self) -> &Document {
        self.session.document()
    }
    pub fn scene(&self) -> &Scene {
        &self.scene
    }
    pub fn status(&self) -> &str {
        &self.status
    }
    pub fn exit_requested(&self) -> bool {
        self.exit
    }
    /// The UI colour scheme (Tools > Application Options).
    pub fn theme(&self) -> theme::ThemeName {
        self.chrome.theme
    }
    pub fn set_theme(&mut self, name: theme::ThemeName) {
        self.chrome.theme = name;
    }
    /// Keeps, in `dir`, what each part looks like when it has been rebuilt, and shows a part
    /// that is opened again at once from what was kept, while it is rebuilt behind that
    /// (DEC-091). Only with the kernel on its own thread, as the app has it.
    pub fn keep_scenes(&mut self, dir: &std::path::Path) {
        if let Geo::Worker(w) = &self.geo {
            w.keep_scenes(Box::new(tenon_io::scenes::SceneFiles::at(dir)));
            self.scenes_kept = true;
        }
    }

    /// [`Workbench::keep_scenes`], in the user's cache folder (where there is one).
    pub fn keep_scenes_in_cache(&mut self) {
        if let Some(dir) = tenon_io::scenes::SceneFiles::default_dir() {
            self.keep_scenes(&dir);
        }
    }

    /// Shows an error in the status bar.
    pub fn report_error(&mut self, message: impl Into<String>) {
        self.set_error(message);
    }
    /// True while regeneration or an export is running on the worker.
    pub fn is_busy(&self) -> bool {
        self.waiting
            || self.step_export.is_some()
            || !self.part_jobs.is_empty()
            || self.port_run.is_some()
            || self.asm.as_ref().is_some_and(|a| !a.jobs.is_empty())
            || self.drw.as_ref().is_some_and(|d| !d.jobs.is_empty())
    }
    /// Nothing is being computed and the view is at rest (for taking a picture of it).
    pub fn is_settled(&self) -> bool {
        // (A flat pattern that is shown but not worked out yet is asked for on a later frame.)
        let flat_due = self.chrome.sheet.flat_view && self.flat_now().is_none();
        !self.is_busy() && !flat_due && self.view.anim.is_none() && self.view.aim_at.is_none()
    }
    pub fn is_sketching(&self) -> bool {
        matches!(self.mode, Mode::Sketch(_))
    }

    pub(crate) fn set_status(&mut self, s: impl Into<String>) {
        self.status = s.into();
        self.status_error = false;
    }
    pub(crate) fn set_error(&mut self, s: impl Into<String>) {
        self.status = s.into();
        self.status_error = true;
    }

    /// Runs a registry command (model or file) on the document.
    pub fn exec(&mut self, id: &str, params: Value) -> Result<Value, String> {
        let kernel: Option<&mut dyn Kernel> = match &mut self.geo {
            Geo::Sync(k) => Some(k.as_mut()),
            _ => None,
        };
        tenon_io::cmd::run(&mut self.session, id, &params, kernel).map_err(|e| e.to_string())
    }

    /// Runs a command and reports failure in the status bar.
    pub(crate) fn exec_status(&mut self, id: &str, params: Value) -> Option<Value> {
        match self.exec(id, params) {
            Ok(v) => Some(v),
            Err(e) => {
                self.set_error(e);
                None
            }
        }
    }

    /// Runs a ribbon/menu command by id, reporting errors in the status bar.
    pub(crate) fn command(&mut self, id: &str) {
        #[cfg(test)]
        self.ran.push(id.to_owned());
        let repeatable = commands::find(id)
            // (Not what only shows something, or leaves: there is nothing in that to do again.)
            .filter(|c| {
                ["sketch.", "model.", "work.", "inspect."].iter().any(|p| c.id.starts_with(p))
                    && !["sketch.finish", "inspect.mass", "inspect.print", "model.rebuild"].contains(&c.id)
            })
            .or_else(|| {
                commands::find(id).filter(|c| ["asm.constrain", "asm.joint", "asm.place", "asm.pattern", "asm.mirror", "asm.copy"].contains(&c.id))
            })
            .map(|c| c.id);
        match self.run_ui(id) {
            Ok(()) => {
                if repeatable.is_some() {
                    self.last_command = repeatable;
                }
            }
            Err(e) => self.set_error(e),
        }
    }

    /// Opens sketch `name` of the open part for editing (the app's `--edit-sketch`).
    pub fn edit_sketch_named(&mut self, name: &str) -> Result<(), String> {
        let id = self
            .document()
            .features()
            .iter()
            .find(|f| f.name == name && matches!(f.kind, FeatureKind::Sketch { .. } | FeatureKind::Sketch3d { .. }))
            .map(|f| f.id)
            .ok_or_else(|| format!("the part has no sketch named `{name}`"))?;
        self.edit_feature(id)
    }

    /// Shows the ribbon tab called `name` (the app's `--tab`).
    pub fn show_tab(&mut self, name: &str) -> Result<(), String> {
        let tabs = if self.in_drawing() {
            commands::DRW_RIBBON
        } else if self.in_assembly() {
            commands::ASM_RIBBON
        } else {
            commands::RIBBON
        };
        // (Of a part, those that show come first: two are called View.)
        let shown = if self.in_drawing() || self.in_assembly() { Vec::new() } else { self.part_tabs() };
        let named = |i: &&usize| tabs.get(**i).is_some_and(|t| t.name.eq_ignore_ascii_case(name));
        self.chrome.tab = shown
            .iter()
            .find(named)
            .copied()
            .or_else(|| tabs.iter().position(|t| t.name.eq_ignore_ascii_case(name)))
            .ok_or_else(|| format!("there is no ribbon tab `{name}` here: {}", tabs.iter().map(|t| t.name).collect::<Vec<_>>().join(", ")))?;
        Ok(())
    }

    /// Ribbon, menu and toolbar commands. New, Open and Exit ask first when they would lose unsaved
    /// changes, and run once "Save changes?" is answered.
    pub fn run_ui(&mut self, id: &str) -> Result<(), String> {
        if REPLACE_DOCUMENT.contains(&id) && self.ask_to_save(id) {
            return Ok(());
        }
        self.run_unprompted(id)
    }

    /// The window is being closed: true when it may close now. With unsaved changes it shows
    /// "Save changes?" instead, and the app exits after Save or Don't Save (see
    /// [`Workbench::exit_requested`]).
    pub fn close_requested(&mut self) -> bool {
        self.exit || !self.ask_to_save("app.exit")
    }

    /// Shows "Save changes?" before `then` runs when anything has unsaved changes; false when
    /// nothing would be lost.
    fn ask_to_save(&mut self, then: &str) -> bool {
        let files = self.unsaved_files();
        if files.is_empty() {
            return false;
        }
        self.chrome.save_prompt = Some(crate::chrome::SavePrompt { then: then.to_owned(), files, focused: false });
        true
    }

    /// Save in "Save changes?": the open document from its top level, which saves everything
    /// changed in it (a drawing the models changed from it, an assembly its parts), the model or
    /// part being edited included. A document never saved asks where to save it.
    pub(crate) fn save_everything(&mut self) -> Result<(), String> {
        if self.drw.is_some() { self.save_drawing_ui(false) } else { self.run_unprompted("file.save") }
    }

    /// Where the user says to save a document. Its dialog has asked about a file already there.
    pub(crate) fn pick_where_to_save(&self, name: &str, extension: &str) -> Result<PathBuf, String> {
        let path = self.services.pick_save.as_ref().and_then(|f| f(name, extension)).ok_or("no file chosen")?;
        tenon_io::project::may_overwrite(&path);
        Ok(path)
    }

    /// Runs a command without asking to save first. One whose panel takes clicks on the part leaves
    /// a 2D sketch as it opens, and modelling from inside a 3D sketch leaves that; one that is
    /// refused leaves things as they were.
    pub(crate) fn run_unprompted(&mut self, id: &str) -> Result<(), String> {
        let leave = self.is_sketching() && PICK_ON_THE_PART.contains(&id);
        let leave3d = self.is_sketching3d()
            && id != "sketch.new_3d"
            && id != "model.rebuild"
            && ["sketch.", "model.", "work.", "sheet."].iter().any(|p| id.starts_with(p));
        self.run_here(id)?;
        if leave {
            self.leave_sketch_for_panel();
        }
        if leave3d && self.is_sketching3d() {
            let (said, error) = (self.status.clone(), self.status_error);
            self.finish_sketch3d();
            (self.status, self.status_error) = (said, error);
        }
        Ok(())
    }

    /// Out of a 2D sketch, for a panel that has just opened: what the panel asks for is what stays
    /// said, and the tab stays unless it is the sketch's own.
    fn leave_sketch_for_panel(&mut self) {
        let (said, error, tab) = (self.status.clone(), self.status_error, self.chrome.tab);
        self.finish_sketch();
        (self.status, self.status_error) = (said, error);
        if tab != commands::SKETCH_TAB {
            self.chrome.tab = tab;
        }
    }

    fn run_here(&mut self, id: &str) -> Result<(), String> {
        let export_2d = matches!(id, "export.pdf" | "export.svg" | "export.dxf");
        if id.starts_with("drw.") || id == "file.new_drawing" || id == "file.new_drawing_template" || export_2d {
            return self.run_drw_ui(id);
        }
        if self.in_drawing() {
            match id {
                "edit.undo" | "edit.redo" => return self.drw_undo(id == "edit.undo"),
                "file.save" | "file.save_as" => return self.save_drawing_ui(id == "file.save_as"),
                "view.fit" | "view.home" => {
                    self.fit_sheet();
                    return Ok(());
                }
                "model.rebuild" => return self.run_drw_ui("drw.update"),
                "ui.cancel" => {
                    if let Some(d) = self.drw.as_mut() {
                        d.tool = None;
                    }
                    self.set_status("Ready");
                    return Ok(());
                }
                _ if ["sketch.", "model.", "work.", "asm.", "export."].iter().any(|p| id.starts_with(p))
                    || [
                        "inspect.measure",
                        "inspect.mass",
                        "inspect.print",
                        "tools.parameters",
                        "tools.table",
                        "tools.library",
                        "view.style",
                        "view.look_at",
                        "view.previous",
                    ]
                    .contains(&id) =>
                {
                    return Err("that works on a part or an assembly: select a view and use Open Model to edit its model".into());
                }
                _ => {}
            }
        }
        if id.starts_with("asm.") || id == "file.new_assembly" {
            return self.run_asm_ui(id);
        }
        // In an assembly (no part edited in place), part commands have nothing to work on.
        if self.in_assembly() {
            match id {
                "edit.undo" | "edit.redo" => {
                    let undo = id == "edit.undo";
                    let a = self.asm.as_mut().ok_or("no assembly")?;
                    // (Nothing to undo is not a fault: it is said, plainly, as in a part.)
                    if !(if undo { a.session.undo() } else { a.session.redo() }) {
                        self.set_status(if undo { "Nothing to undo." } else { "Nothing to redo." });
                        return Ok(());
                    }
                    a.selected.retain(|c| a.session.assembly().component(*c).is_some());
                    self.panel = None;
                    self.set_status(if undo { "Undone." } else { "Redone." });
                    return Ok(());
                }
                "export.step" => {
                    self.assembly_whole()?;
                    let name = format!("{}.step", self.asm.as_ref().map_or("Assembly1".into(), |a| a.session.assembly().name.clone()));
                    let path = self.services.pick_save.as_ref().and_then(|f| f(&name, "step")).ok_or("no file chosen")?;
                    return self.export_assembly_step(&path);
                }
                "export.stl" | "export.3mf" => {
                    self.assembly_whole()?;
                    let kind = if id == "export.stl" { MeshFile::Stl } else { MeshFile::Mf3 };
                    let name =
                        format!("{}.{}", self.asm.as_ref().map_or("Assembly1".into(), |a| a.session.assembly().name.clone()), kind.extension());
                    let path = self.services.pick_save.as_ref().and_then(|f| f(&name, kind.extension())).ok_or("no file chosen")?;
                    return self.export_assembly_mesh(&path, kind);
                }
                "model.rebuild" => return self.run_asm_ui("asm.update"),
                _ if ["sketch.", "model.", "work."].iter().any(|p| id.starts_with(p))
                    || id == "inspect.measure"
                    || id == "inspect.print"
                    || id == "tools.parameters"
                    || id == "tools.table" =>
                {
                    return Err("that works on a part: double-click a component to edit its part in place".into());
                }
                _ => {}
            }
        }
        if let Some(done) = self.analysis_command(id) {
            return done;
        }
        if self.flat_shown() && crate::sheet::on_the_folded_part(id) {
            return Err("That is on the folded part: Go to Folded Part first.".into());
        }
        if let Some(done) = self.sheet_command(id) {
            return done;
        }
        match id {
            "view.browser" => self.chrome.show_browser = !self.chrome.show_browser,
            "view.cube" => self.chrome.show_cube = !self.chrome.show_cube,
            "view.navbar" => self.chrome.show_navbar = !self.chrome.show_navbar,
            "view.origin_planes" => {
                self.chrome.show_origin_planes = !self.chrome.show_origin_planes;
                self.set_status(if self.chrome.show_origin_planes {
                    "Origin planes shown: a panel that takes a plane takes one clicked. View > Origin Planes hides them."
                } else {
                    "Origin planes hidden. View > Origin Planes shows them."
                });
            }
            "view.work_planes" => {
                self.chrome.show_work_planes = !self.chrome.show_work_planes;
                self.set_status(if self.chrome.show_work_planes {
                    "Work planes shown, but for those hidden from the browser."
                } else {
                    "Work planes hidden, but for one an open panel uses. View > Work Planes shows them."
                });
            }
            "view.style" => {
                self.view.style = match self.view.style {
                    VisualStyle::ShadedEdges => VisualStyle::Shaded,
                    VisualStyle::Shaded => VisualStyle::Wireframe,
                    VisualStyle::Wireframe => VisualStyle::ShadedEdges,
                };
            }
            "view.style.shaded_edges" => self.view.style = VisualStyle::ShadedEdges,
            "view.style.shaded" => self.view.style = VisualStyle::Shaded,
            "view.style.wireframe" => self.view.style = VisualStyle::Wireframe,
            "view.orthographic" => self.view.camera.projection = tenon_render::Projection::Orthographic,
            "view.perspective" => self.view.camera.projection = tenon_render::Projection::Perspective,
            "tools.options" => self.chrome.options = true,
            "model.rebuild" => {
                // What it derives from is read again: rebuilding takes what those files now hold.
                tenon_io::derive::reload(&mut self.session);
                // Forget what is shown so the whole tree regenerates, from scratch.
                self.shown = None;
                self.shown_key = None;
                self.rebuild_all = true;
                self.set_status("Rebuilding all features...");
            }
            "app.about" => self.chrome.about = true,
            "app.exit" => self.exit = true,
            "inspect.mass" => self.chrome.mass = true,
            "file.new" => {
                self.leave_drawing();
                self.leave_assembly();
                self.session.replace_document(Document::default(), None);
                self.path = None;
                self.mode = Mode::Model;
                self.panel = None;
                self.pick_plane = false;
                self.view = View::default();
                self.chrome.sheet = Default::default();
                self.stop_runs();
                self.analysis = None;
                self.set_status("New part.");
            }
            "file.open" => {
                let p = self.services.pick_open.as_ref().and_then(|f| f()).ok_or("no file chosen")?;
                self.open(&p)?;
            }
            "file.save" | "file.save_as" if self.asm.is_some() => {
                let (saved, name) = self.asm.as_ref().map(|a| (a.path.clone(), a.session.assembly().name.clone())).unwrap_or_default();
                let path = match (saved, id) {
                    (Some(p), "file.save") => p,
                    _ => {
                        let file = format!("{name}.{}", tenon_io::asm::EXTENSION);
                        self.pick_where_to_save(&file, tenon_io::asm::EXTENSION)?
                    }
                };
                self.save_assembly(&path)?;
            }
            "file.save" | "file.save_as" => {
                let path = match (&self.path, id) {
                    (Some(p), "file.save") => p.clone(),
                    _ => {
                        let name = format!("{}.tenon", self.document().name);
                        self.pick_where_to_save(&name, "tenon")?
                    }
                };
                self.save(&path)?;
            }
            "export.step" => {
                let name = format!("{}.step", self.document().name);
                let path = self.services.pick_save.as_ref().and_then(|f| f(&name, "step")).ok_or("no file chosen")?;
                self.export_step(&path)?;
            }
            "export.stl" | "export.3mf" => {
                let kind = if id == "export.stl" { MeshFile::Stl } else { MeshFile::Mf3 };
                let name = format!("{}.{}", self.document().name, kind.extension());
                let path = self.services.pick_save.as_ref().and_then(|f| f(&name, kind.extension())).ok_or("no file chosen")?;
                self.export_mesh(&path, kind)?;
            }
            // (Undo with a feature's panel open leaves the panel, as Cancel does, and goes no
            // further: the change before it is not taken back unseen.)
            "edit.undo" | "edit.redo" if self.panel.is_some() && self.has_properties() => {
                self.panel = None;
                self.set_status("Left the panel without a change. Undo again to take back the last change.");
            }
            // (Nothing to undo is not a fault: it is said, plainly.)
            "edit.undo" => {
                if !self.session.undo() {
                    self.set_status("Nothing to undo.");
                    return Ok(());
                }
                self.after_undo();
                self.set_status("Undone.");
            }
            "edit.redo" => {
                if !self.session.redo() {
                    self.set_status("Nothing to redo.");
                    return Ok(());
                }
                self.after_undo();
                self.set_status("Redone.");
            }
            "sketch.new" => self.new_sketch()?,
            "sketch.new_3d" => self.new_sketch3d()?,
            "sketch.finish" if !self.is_sketching() && !self.is_sketching3d() => self.set_status("No sketch is open."),
            "sketch.finish" => self.finish_sketch(),
            "model.box" | "model.cylinder" | "model.sphere" | "model.torus" => {
                self.open_primitive(crate::primitive::Shape::of_command(id).ok_or("not a primitive")?)?
            }
            "model.extrude" => self.open_extrude(None)?,
            "model.revolve" => self.open_revolve(None)?,
            "model.fillet" => self.open_modify("fillet", None)?,
            "model.face_fillet" => self.open_modify("face_fillet", None)?,
            "model.chamfer" => self.open_modify("chamfer", None)?,
            "model.shell" => self.open_modify("shell", None)?,
            "model.hole" => self.open_hole(None)?,
            "model.rib" => self.open_rib(None)?,
            "model.sweep" => self.open_sweep(None)?,
            "model.coil" => self.open_coil(None)?,
            "model.loft" => self.open_loft(None)?,
            "model.draft" => self.open_draft(None)?,
            "model.split" => self.open_split(None)?,
            "model.combine" => self.open_combine(None)?,
            "model.thread" => self.open_thread(None)?,
            "model.emboss" => self.open_emboss(None)?,
            "model.derive" => self.open_derive(None)?,
            "model.pattern.rect" => self.open_pattern(crate::panels::CopyKind::Rect, None)?,
            "model.pattern.circular" => self.open_pattern(crate::panels::CopyKind::Circular, None)?,
            "model.mirror" => self.open_pattern(crate::panels::CopyKind::Mirror, None)?,
            "tools.parameters" => self.chrome.params = !self.chrome.params,
            "tools.table" => self.chrome.table = !self.chrome.table,
            "tools.library" => self.chrome.library = !self.chrome.library,
            "inspect.print" => self.chrome.print.open = !self.chrome.print.open,
            // A new part from the standard part picked in the Standard Parts dialog.
            "library.new" => {
                let (part, size) = self.chrome.library_pick.clone();
                let doc = tenon_io::cmd::standard_part(&part, Some(size.as_str()).filter(|s| !s.is_empty())).map_err(|e| e.0)?;
                self.leave_drawing();
                self.leave_assembly();
                let name = doc.name.clone();
                self.session.replace_document(doc, None);
                self.path = None;
                self.mode = Mode::Model;
                self.panel = None;
                self.pick_plane = false;
                self.view = View::default();
                self.chrome.sheet = Default::default();
                self.stop_runs();
                self.analysis = None;
                self.chrome.library = false;
                self.set_status(format!("New part from {name}, {size}: save it under a name of its own."));
            }
            "inspect.measure" => {
                self.panel = Some(Panel::Measure(Box::default()));
                self.set_status("Measure: click a face, edge or work feature, then another for the distance and angle.");
            }
            "work.plane" => self.open_work(crate::work::WorkMethod::Offset, None)?,
            "work.axis" => self.open_work(crate::work::WorkMethod::Along, None)?,
            "work.point" => self.open_work(crate::work::WorkMethod::Center, None)?,
            "work.ucs" => self.open_work(crate::work::WorkMethod::UcsOffset, None)?,
            "ui.ok" | "ui.cancel" => {
                if id == "ui.cancel" && std::mem::take(&mut self.chrome.sheet.pick_a_side) {
                    self.set_status("Ready");
                    return Ok(());
                }
                let ok = id == "ui.ok";
                if self.panel.is_some() {
                    self.panel_request = Some(if ok { crate::panels::PanelRequest::Ok } else { crate::panels::PanelRequest::Cancel });
                } else if let Mode::Sketch(s) = &mut self.mode {
                    // Ends the running sketch tool, like Esc.
                    s.clicks.clear();
                    s.picks.clear();
                    s.tool = crate::sketcher::Tool::Select;
                    self.set_status("Ready");
                } else if self.is_sketching3d() {
                    self.sketch3d_escape();
                }
            }
            "ui.repeat" => {
                let last = self.last_command.ok_or("there is no command to repeat")?;
                self.run_ui(last)?;
            }
            "view.home" | "view.fit" if self.flat_shown() => self.fit_flat(),
            "view.home" => self.home_view(),
            "view.fit" => self.zoom_all(),
            "view.previous" => self.previous_view()?,
            "view.look_at" => self.look_at()?,
            "view.orbit" | "view.pan" | "view.zoom" => self.view.toggle_nav(id),
            _ if id.starts_with("sketch.") => self.sketch_tool(id)?,
            _ if id.starts_with("sketch3d.") => self.sketch3d_tool(id)?,
            _ => return Err(format!("unknown command `{id}`")),
        }
        Ok(())
    }

    fn after_undo(&mut self) {
        // The sketch being edited may be gone.
        if let Mode::Sketch(s) = &self.mode
            && self.document().sketch(s.feature).is_none()
        {
            self.mode = Mode::Model;
        }
        if let Mode::Sketch3d(s) = &self.mode
            && self.document().sketch3d(s.feature).is_none()
        {
            self.mode = Mode::Model;
            self.chrome.tab = self.home_tab();
        }
        // (A chain of lines goes on from a point that may be gone.)
        if let Mode::Sketch3d(s) = &mut self.mode {
            s.clicks.clear();
            s.picks.clear();
        }
        self.panel = None;
    }

    /// Opens a part (`.tenon`), an assembly (`.tenonasm`) or a drawing (`.tenondrw`).
    pub fn open(&mut self, path: &Path) -> Result<(), String> {
        if path.extension().is_some_and(|e| e == tenon_io::asm::EXTENSION) {
            return self.open_assembly(path);
        }
        if path.extension().is_some_and(|e| e == tenon_io::drw::EXTENSION) {
            return self.open_drawing(path);
        }
        // Read first: a file that cannot be opened leaves the assembly as it was.
        tenon_io::project::open(path).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        self.leave_drawing();
        self.leave_assembly();
        self.exec("file.open", json!({ "path": path.to_string_lossy() })).map_err(|e| format!("cannot open {}: {e}", path.display()))?;
        self.path = Some(path.to_path_buf());
        self.mode = Mode::Model;
        self.panel = None;
        self.pick_plane = false;
        self.view = View::default();
        self.chrome.sheet = Default::default();
        self.stop_runs();
        self.analysis = None;
        self.chrome.tab = self.home_tab();
        self.set_status(format!("Opened {}", path.display()));
        Ok(())
    }

    pub fn save(&mut self, path: &Path) -> Result<(), String> {
        let r = self.exec("file.save", json!({ "path": path.to_string_lossy() }))?;
        self.path = Some(path.to_path_buf());
        self.set_status(format!("Saved {}{}", path.display(), kept_note(&r)));
        Ok(())
    }

    /// Asks for a measurement of the open Measure panel's picks.
    pub(crate) fn request_measure(&mut self) {
        let Some(Panel::Measure(m)) = &self.panel else { return };
        let entity = |p: &crate::viewport::Pick| match *p {
            crate::viewport::Pick::Face { body, face } => tenon_model::measure::Entity::Face { body, face },
            crate::viewport::Pick::Edge { body, edge } => tenon_model::measure::Entity::Edge { body, edge },
        };
        let Some(a) = m.work_a.as_ref().map(|w| w.0).or_else(|| m.a.as_ref().map(entity)) else { return };
        let b = m.work_b.as_ref().map(|w| w.0).or_else(|| m.b.as_ref().map(entity));
        self.step_seq += 1;
        let id = self.step_seq;
        let result = match &mut self.geo {
            Geo::Worker(w) => {
                w.measure(id, a, b);
                None
            }
            Geo::Sync(k) => Some(tenon_model::measure::measure(k.as_mut(), &self.sync_regen, a, b)),
            Geo::Off => Some(Err("there is no geometry kernel".into())),
        };
        if let Some(Panel::Measure(m)) = &mut self.panel {
            m.pending = result.is_none().then_some(id);
            m.result = result;
        }
    }

    fn export_step(&mut self, path: &Path) -> Result<(), String> {
        match &mut self.geo {
            Geo::Worker(w) => {
                // Separate numbering: regeneration results are matched against `seq`.
                self.step_seq += 1;
                w.export_step(self.step_seq, self.session.document().clone());
                self.step_export = Some((self.step_seq, path.to_path_buf()));
                self.set_status("Exporting STEP...");
                Ok(())
            }
            Geo::Sync(_) => {
                self.exec("export.step", json!({ "path": path.to_string_lossy() }))?;
                self.set_status(format!("Exported {}", path.display()));
                Ok(())
            }
            Geo::Off => Err("no geometry kernel".into()),
        }
    }

    /// Sends the shown document (or the assembly's parts) for regeneration when it changed;
    /// takes finished results.
    fn sync_geometry(&mut self) {
        if !self.in_assembly() && !self.in_drawing() {
            self.sync_part();
        }
        let mut responses = Vec::new();
        if let Geo::Worker(w) = &self.geo {
            while let Some(r) = w.try_recv() {
                responses.push(r);
            }
        }
        let assembly = self.in_assembly();
        for r in responses {
            match r {
                Response::Scene { slot, revision, scene } if slot != 0 => {
                    self.asm_rebuilt(slot);
                    self.asm_scene(slot, revision, *scene);
                }
                // What was kept of a part from when it was last rebuilt: shown at once, and
                // still waited for (commands that need the solid wait for the rebuild, which
                // confirms what is shown or sends another scene).
                Response::Early { slot, revision, scene } if slot != 0 => self.asm_early(slot, revision, *scene),
                Response::Confirmed { slot, .. } if slot != 0 => self.asm_rebuilt(slot),
                Response::Early { revision, scene, .. } if revision == self.seq && !assembly => {
                    self.early_scenes += 1;
                    self.set_scene(*scene);
                }
                Response::Confirmed { slot: 0, revision } if revision == self.seq && !assembly => {
                    self.waiting = false;
                }
                Response::Scene { revision, scene, .. } if revision == self.seq && !assembly => {
                    self.waiting = false;
                    self.set_scene(*scene);
                }
                Response::Failed { slot, revision, message } if slot == 0 && revision == self.seq && !assembly => {
                    self.waiting = false;
                    self.regen_note = Some(message);
                }
                Response::Failed { slot, message, .. } if slot != 0 => {
                    self.asm_rebuilt(slot);
                    self.regen_note = Some(message);
                }
                Response::Step { request, result } => {
                    if let Some((id, path)) = self.step_export.take() {
                        if id != request {
                            self.step_export = Some((id, path));
                            continue;
                        }
                        match result.and_then(|bytes| std::fs::write(&path, bytes).map_err(|e| e.to_string())) {
                            Ok(()) => self.set_status(format!("Exported {}", path.display())),
                            Err(e) => self.set_error(format!("STEP export failed: {e}")),
                        }
                    }
                }
                Response::Measure { request, result } => {
                    if let Some(Panel::Measure(m)) = &mut self.panel
                        && m.pending == Some(request)
                    {
                        m.pending = None;
                        m.result = Some(result);
                    }
                }
                Response::Job { request, result } => {
                    // (A job Tenon failed in: whoever waits for it is told as of any job that
                    // failed, and then the status bar says what failed.)
                    let fault = result.downcast_ref::<tenon_model::worker::Panicked>().map(|p| p.0.clone());
                    if let Err(result) = self.control_job_done(request, result) {
                        if self.owns_drw_job(request) {
                            self.drw_job(request, result);
                        } else if let Err(result) = self.part_job_done(request, result) {
                            self.asm_job(request, result);
                        }
                    }
                    if let Some(message) = fault {
                        self.set_error(message);
                    }
                }
                _ => {}
            }
        }
        if self.asm.is_some() {
            self.sync_assembly();
        }
        self.sync_drawing();
    }

    /// Sends the part document for regeneration when it changed.
    fn sync_part(&mut self) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        self.session.revision().hash(&mut h);
        format!("{:?}", self.panel).hash(&mut h);
        // Opening or finishing a sketch changes what is shown (see SketchMode::base).
        match &self.mode {
            Mode::Sketch(s) => Some(s.feature).hash(&mut h),
            Mode::Sketch3d(s) => Some(s.feature).hash(&mut h),
            Mode::Model => None::<FeatureId>.hash(&mut h),
        }
        let key = h.finish();
        let changed = self.shown_key != Some(key);
        self.shown_key = Some(key);
        let doc = if changed {
            let mut d = self.preview_document().unwrap_or_else(|| self.session.document().clone());
            // While a sketch is open the part shows it as it was opened (see SketchMode::base).
            if let Mode::Sketch(s) = &self.mode
                && let (Some(base), Some(sk)) = (&s.base, d.sketch_mut(s.feature))
            {
                *sk = base.clone();
            }
            if let Mode::Sketch3d(s) = &self.mode {
                s.as_opened(&mut d);
            }
            Some(d)
        } else {
            None
        };
        if let Some(doc) = doc.filter(|d| self.shown.as_ref() != Some(d)) {
            self.seq += 1;
            let fresh = std::mem::take(&mut self.rebuild_all);
            match &mut self.geo {
                Geo::Worker(w) => {
                    // The document itself unchanged (a value being dragged or typed into a
                    // panel): a preview, which does not cut short the one being computed.
                    let edit = self.sent_revision != Some(self.session.revision());
                    // A part as it is on disk (just opened, nothing being set up): what was
                    // kept of it is shown at once, and what it comes to is kept.
                    let as_saved = self.scenes_kept
                        && self.path.is_some()
                        && !self.session.is_dirty()
                        && self.panel.is_none()
                        && matches!(self.mode, Mode::Model);
                    if edit && !fresh && as_saved {
                        w.regenerate_kept(0, self.seq, doc.clone());
                    } else if edit || fresh {
                        w.regenerate(self.seq, doc.clone(), fresh);
                    } else {
                        w.preview(self.seq, doc.clone());
                    }
                    self.sent_revision = Some(self.session.revision());
                    self.waiting = true;
                }
                Geo::Sync(k) => {
                    if fresh {
                        self.sync_cache.release(k.as_mut());
                    }
                    let r = regenerate_with(&doc, k.as_mut(), Some(&mut self.sync_cache));
                    let s = scene(&r, k.as_mut(), &MeshTol::default());
                    // Kept for measuring, like the worker keeps its result.
                    let mut old = std::mem::replace(&mut self.sync_regen, r);
                    old.release(k.as_mut());
                    match s {
                        Ok(s) => self.set_scene(s),
                        Err(e) => self.regen_note = Some(e),
                    }
                }
                Geo::Off => {}
            }
            self.shown = Some(doc);
        }
    }

    fn set_scene(&mut self, s: Scene) {
        // Projected geometry follows the part: the sketches take up where this regeneration
        // found their edges (DEC-055). When that moves more than the sketches, the revision
        // says so and the part is sent again.
        if !self.in_assembly() && !self.in_drawing() {
            self.session.follow_projections(&s.sketches);
            self.session.follow_links(&s.sketches3d);
        }
        self.scene = s;
        self.scene_seq += 1;
        self.regen_note = None;
        // (Not while a primitive is being sized by the pointer: the view must stay where it is
        // under the clicks. The first solid is fitted once it is made.)
        // (Nor while a 3D sketch is being drawn by the pointer. One with no solid is fitted when it is left.)
        let to_see = !self.scene.bodies.is_empty() || (!self.is_sketching3d() && self.sketch3d_box().is_some());
        if !self.view.fitted && to_see && !matches!(self.panel, Some(Panel::Primitive(_))) {
            self.fit_view();
            self.view.fitted = true;
        }
        let errors: Vec<String> = self
            .scene
            .status
            .iter()
            .filter_map(|(f, st)| match st {
                FeatureStatus::Error { message } => Some(format!("{}: {message}", self.feature_name(*f))),
                _ => None,
            })
            .collect();
        match errors.first() {
            Some(e) => {
                self.set_error(e.clone());
                self.failure_shown = Some(e.clone());
            }
            // The failure it showed is gone (fixed or undone): so is its message, unless
            // something else has been said since.
            None => {
                if self.failure_shown.take().is_some_and(|m| m == self.status) {
                    self.set_status("Ready");
                }
            }
        }
        self.view.selection.retain(|p| p.valid_in(&self.scene));
        self.view.hover = None;
    }

    pub(crate) fn feature_name(&self, id: FeatureId) -> String {
        // (A feature not in the part is the one a panel shows as it would be.)
        self.document().feature(id).map_or_else(|| "The feature being set up".to_owned(), |f| f.name.clone())
    }

    /// Draws the whole window. `render` is the wgpu state when the app renders with wgpu.
    pub fn ui(&mut self, ui: &mut Ui, render: Option<&egui_wgpu::RenderState>) {
        // While "Save changes?" or "Recover unsaved work?" is open, keys are for it alone (Delete
        // must not delete what it asks about); they are handed back just before the prompts are
        // drawn.
        let held: Vec<egui::Event> = if self.chrome.save_prompt.is_some() || self.chrome.overwrite_prompt.is_some() || self.recover_offer.is_some() {
            ui.input_mut(|i| {
                let (keys, rest) =
                    std::mem::take(&mut i.events).into_iter().partition(|e| matches!(e, egui::Event::Key { .. } | egui::Event::Text(_)));
                i.events = rest;
                keys
            })
        } else {
            Vec::new()
        };
        self.view.now = ui.input(|i| i.time);
        self.sync_geometry();
        self.serve_control();
        if self.in_assembly() {
            self.refresh_dof();
        }
        // Parameter values, for value fields that take equations.
        if self.param_env.0 != self.session.revision() {
            self.param_env = (self.session.revision(), std::sync::Arc::new(self.document().parameter_values()));
        }
        crate::properties::set_param_env(ui.ctx(), self.param_env.1.clone());
        self.keep_tab_shown();
        self.study_keys(ui);
        self.esc_leaves(ui);
        self.shortcuts(ui);
        let theme = self.chrome.theme;
        if self.chrome.applied_theme != Some(theme) {
            theme::apply_theme(ui.ctx(), theme);
            self.chrome.applied_theme = Some(theme);
        }
        let t = Tokens::of(theme);
        egui::Panel::top("tn_title").exact_size(TITLE_H).frame(Frame::NONE.fill(t.title_bar)).show(ui, |ui| self.title_bar(ui, &t));
        egui::Panel::top("tn_tabs").exact_size(TABS_H).frame(Frame::NONE.fill(t.tab_strip)).show(ui, |ui| self.ribbon_tabs(ui, &t));
        egui::Panel::top("tn_ribbon").exact_size(RIBBON_H).frame(Frame::NONE.fill(t.ribbon)).show(ui, |ui| self.ribbon(ui, &t));
        egui::Panel::bottom("tn_status").exact_size(STATUS_H).frame(Frame::NONE.fill(t.status_bar)).show(ui, |ui| self.status_bar(ui, &t));
        egui::Panel::bottom("tn_docs").exact_size(DOC_TABS_H).frame(Frame::NONE.fill(t.tab_strip)).show(ui, |ui| self.doc_tabs(ui, &t));
        // Left column: the properties panel of a running feature command above the browser.
        let props = self.has_properties();
        if self.chrome.show_browser || props {
            egui::Panel::left("tn_browser").default_size(262.0).size_range(200.0..=480.0).resizable(true).frame(Frame::NONE.fill(t.panel)).show(
                ui,
                |ui| {
                    let full = ui.max_rect();
                    let split = match (props, self.chrome.show_browser) {
                        // Rather more than half for the panel, and what it needs to show whole when
                        // that is more, as long as the browser keeps a few rows.
                        (true, true) => {
                            let need: f32 = ui.ctx().data(|d| d.get_temp(egui::Id::new(crate::properties::PROPS_NEED))).unwrap_or(0.0);
                            full.top() + (full.height() * 0.58).max(need.min(full.height() - 150.0))
                        }
                        (true, false) => full.bottom(),
                        _ => full.top(),
                    };
                    if props {
                        let r = egui::Rect::from_min_max(full.min, egui::pos2(full.right(), split));
                        ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                            ui.set_clip_rect(r);
                            self.properties(ui, &t);
                        });
                    }
                    if self.chrome.show_browser {
                        let r = egui::Rect::from_min_max(egui::pos2(full.left(), split), full.max);
                        ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                            ui.set_clip_rect(r);
                            if self.in_drawing() {
                                self.drw_browser(ui, &t);
                            } else if self.in_assembly() {
                                self.asm_browser(ui, &t);
                            } else if self.in_analysis() {
                                self.study_browser(ui, &t);
                            } else {
                                self.browser(ui, &t);
                            }
                        });
                    }
                },
            );
        }
        egui::CentralPanel::default().frame(Frame::NONE.fill(t.viewport_bottom)).show(ui, |ui| self.viewport(ui, render, &t));
        self.file_menu(ui, &t);
        self.dropdown(ui, &t);
        self.panels(ui);
        self.windows(ui);
        self.asm_windows(ui);
        self.drw_windows(ui);
        self.radial_ui(ui, &t);
        ui.input_mut(|i| i.events.extend(held));
        self.save_prompt(ui);
        self.overwrite_prompt(ui);
        self.recover_prompt(ui);
        self.autosave();
        self.keys_elsewhere = ui.ctx().egui_wants_keyboard_input() || egui::Popup::is_any_open(ui.ctx());
        // (Requests of the control port that wait for the geometry thread are looked at again
        // every frame.)
        if self.waiting || self.is_busy() || self.control_busy() {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
        }
    }

    /// Which commands are the ones for here.
    pub(crate) fn command_env(&self) -> commands::Env {
        if self.in_drawing() {
            commands::Env::Drawing
        } else if self.in_assembly() {
            commands::Env::Assembly
        } else if self.is_sketching3d() {
            commands::Env::Sketch3d
        } else {
            commands::Env::Part { sketching: self.is_sketching() }
        }
    }

    fn shortcuts(&mut self, ui: &Ui) {
        if ui.ctx().egui_wants_keyboard_input() {
            return;
        }
        let (cmd, shift) = ui.input(|i| (i.modifiers.command, i.modifiers.shift));
        let pressed = |k: egui::Key| ui.input(|i| i.key_pressed(k));
        if pressed(egui::Key::F5) {
            self.command("view.previous");
        } else if pressed(egui::Key::F6) {
            self.command("view.home");
        }
        if cmd {
            if pressed(egui::Key::Z) {
                self.command(if shift { "edit.redo" } else { "edit.undo" });
            } else if pressed(egui::Key::Y) {
                self.command("edit.redo");
            } else if pressed(egui::Key::S) {
                self.command("file.save");
            } else if pressed(egui::Key::O) {
                self.command("file.open");
            } else if pressed(egui::Key::N) {
                self.command("file.new");
            }
        } else {
            // Single-letter shortcuts (E extrude, S sketch, L line, D dimension, ...).
            let letter = ui.input(|i| {
                i.events.iter().find_map(|e| match e {
                    egui::Event::Key { key, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none() => Some(*key),
                    _ => None,
                })
            });
            if let Some(k) = letter
                && let Some(c) = commands::for_key(k.name(), self.command_env())
            {
                self.command(c.id);
            }
        }
    }

    /// Opens a feature for editing: a sketch in sketch mode, others in their panel.
    pub(crate) fn edit_feature(&mut self, id: FeatureId) -> Result<(), String> {
        self.open_feature(id)?;
        // (A panel opened over a sketch has the same clicks to take as one opened from the ribbon,
        // and one opened over the flat pattern has a part to show.)
        if self.is_sketching() && self.panel.is_some() {
            self.leave_sketch_for_panel();
        }
        if self.flat_shown() && self.panel.is_some() {
            self.chrome.sheet.flat_view = false;
            self.chrome.tab = self.home_tab();
        }
        Ok(())
    }

    fn open_feature(&mut self, id: FeatureId) -> Result<(), String> {
        match self.document().feature(id).map(|f| &f.kind) {
            Some(FeatureKind::Sketch { .. }) => self.enter_sketch(id),
            Some(FeatureKind::Sketch3d { .. }) => self.enter_sketch3d(id),
            Some(FeatureKind::Extrude(_)) => self.open_extrude(Some(id)),
            Some(FeatureKind::Revolve(_)) => self.open_revolve(Some(id)),
            Some(FeatureKind::Fillet(_)) => self.open_modify("fillet", Some(id)),
            Some(FeatureKind::Chamfer(_)) => self.open_modify("chamfer", Some(id)),
            Some(FeatureKind::Shell(_)) => self.open_modify("shell", Some(id)),
            Some(FeatureKind::Hole(_)) => self.open_hole(Some(id)),
            Some(FeatureKind::Rib(_)) => self.open_rib(Some(id)),
            Some(FeatureKind::Sweep(_)) => self.open_sweep(Some(id)),
            Some(FeatureKind::Coil(_)) => self.open_coil(Some(id)),
            Some(FeatureKind::Loft(_)) => self.open_loft(Some(id)),
            Some(FeatureKind::Draft(_)) => self.open_draft(Some(id)),
            Some(FeatureKind::Split(_)) => self.open_split(Some(id)),
            Some(FeatureKind::Combine(_)) => self.open_combine(Some(id)),
            Some(FeatureKind::Thread(_)) => self.open_thread(Some(id)),
            Some(FeatureKind::Emboss(_)) => self.open_emboss(Some(id)),
            Some(FeatureKind::Derive(_)) => self.open_derive(Some(id)),
            Some(FeatureKind::SheetFace(_)) => self.open_sheet_face(Some(id)),
            Some(FeatureKind::Flange(_)) => self.open_flange(Some(id)),
            Some(FeatureKind::Hem(_)) => self.open_hem(Some(id)),
            Some(FeatureKind::ContourFlange(_)) => self.open_contour(Some(id)),
            Some(FeatureKind::CornerSeam(_) | FeatureKind::CornerRip(_)) => self.open_corner_seam(Some(id)),
            Some(FeatureKind::Bend(_) | FeatureKind::SharpBend(_)) => self.open_bend(Some(id)),
            Some(FeatureKind::Fold(_)) => self.open_fold(Some(id)),
            Some(FeatureKind::Rip(_)) => self.open_rip(Some(id)),
            Some(FeatureKind::Unfold(_)) => self.open_unfold(Some(id)),
            Some(FeatureKind::Refold(_)) => self.open_refold(Some(id)),
            Some(FeatureKind::ContourRoll(_)) => self.open_contour_roll(Some(id)),
            Some(FeatureKind::LoftedFlange(_)) => self.open_lofted_flange(Some(id)),
            Some(FeatureKind::Punch(_)) => self.open_punch(Some(id)),
            Some(FeatureKind::CutAcrossBend(_) | FeatureKind::CutNormal(_)) => self.open_sheet_cut(Some(id)),
            Some(FeatureKind::PatternRect(_)) => self.open_pattern(crate::panels::CopyKind::Rect, Some(id)),
            Some(FeatureKind::PatternCircular(_)) => self.open_pattern(crate::panels::CopyKind::Circular, Some(id)),
            Some(FeatureKind::Mirror(_)) => self.open_pattern(crate::panels::CopyKind::Mirror, Some(id)),
            Some(FeatureKind::WorkPlane(_) | FeatureKind::WorkAxis(_) | FeatureKind::WorkPoint(_) | FeatureKind::Ucs(_)) => {
                self.open_work(crate::work::WorkMethod::Offset, Some(id))
            }
            None => Err(format!("{id} does not exist")),
        }
    }

    /// Creates a sketch with `params` (plane or face) and starts editing it.
    pub(crate) fn create_sketch(&mut self, mut params: Value) -> Result<(), String> {
        // On a face, the face's edges are shown in the new sketch (Application Options).
        if self.chrome.autoproject
            && params.get("geometry").is_none()
            && let Some(face) = params.get("face").and_then(|f| serde_json::from_value::<tenon_model::FaceRef>(f.clone()).ok())
            && let Some((edges, geometry)) = self.face_outline(&face)
            && !edges.is_empty()
        {
            params["edges"] = json!(edges);
            params["geometry"] = json!(geometry);
        }
        let r = self.exec("sketch.create", params)?;
        let id = r["feature"].as_u64().and_then(|v| u32::try_from(v).ok()).ok_or("internal: no feature id")?;
        self.panel = None;
        self.pick_plane = false;
        self.enter_sketch(FeatureId(id))?;
        if let Some(tool) = self.pending_tool.take() {
            self.sketch_tool(tool)?;
        }
        Ok(())
    }

    fn new_sketch(&mut self) -> Result<(), String> {
        // (A sketch being drawn is finished first: its clicks are its own, as a plane is asked for.)
        if self.is_sketching() {
            self.finish_sketch();
        }
        if let Some(face_ref) = self.selected_face_ref() {
            // (The face is used up by the sketch on it: it is not still selected for the next
            // command.)
            self.view.selection.clear();
            return self.create_sketch(json!({ "face": face_ref }));
        }
        // Show the origin planes in the viewport and wait for a plane or planar face.
        self.panel = None;
        self.pick_plane = true;
        self.chrome.origin_open = true;
        self.set_status("Select a plane to create a sketch on, or a planar face of the part (Esc cancels).");
        Ok(())
    }

    /// The plane frame of a sketch feature (from the last regeneration, or the origin plane).
    pub(crate) fn sketch_frame(&self, id: FeatureId) -> Option<tenon_geom::Frame> {
        if let Some(f) = self.scene.sketch_frames.get(&id) {
            return Some(*f);
        }
        match &self.document().feature(id)?.kind {
            FeatureKind::Sketch { plane: PlaneRef::Origin(p), .. } => Some(p.frame()),
            _ => None,
        }
    }

    /// Ids of the sketches in the document, most recent last.
    pub(crate) fn sketches(&self) -> Vec<(FeatureId, String)> {
        self.document().features().iter().filter(|f| matches!(f.kind, FeatureKind::Sketch { .. })).map(|f| (f.id, f.name.clone())).collect()
    }
}

/// " Kept the version-1 original as plate.v1.tenon." when a save upgraded a file from format
/// version 1 (older Tenon builds can still open the copy), from a save command's result.
pub(crate) fn kept_note(r: &Value) -> String {
    let names: Vec<String> = r["kept_version_1"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|p| Path::new(p).file_name().map_or_else(|| p.to_owned(), |n| n.to_string_lossy().into_owned()))
        .collect();
    match names.as_slice() {
        [] => String::new(),
        [one] => format!(". Kept the version-1 original as {one}"),
        many => format!(". Kept the version-1 originals as {}", many.join(", ")),
    }
}
