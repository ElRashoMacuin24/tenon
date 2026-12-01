//! Window chrome: title bar (quick-access tools, title, command search), ribbon tabs and panels,
//! document tabs, status bar, file menu and small windows (about, mass properties, options).

use std::collections::BTreeSet;

use egui::{Align2, Color32, Frame, Pos2, Rect, Sense, Stroke, Ui, pos2, vec2};
use tenon_assembly::AsmSession;
use tenon_drawing::DrwModel;
use tenon_drawing::views::file_name;
use tenon_model::FeatureId;

use crate::Workbench;
use crate::assembly::AsmDoc;
use crate::commands::{self, ASM_RIBBON, DRW_RIBBON, FILE_MENU, QUICK_ACCESS, RIBBON, RibbonTab, Size, UiCommand};
use crate::drawing::DrwDoc;
use crate::icons::{self, Icon};
use crate::theme::{self, ThemeName, Tokens};

pub(crate) const TITLE_H: f32 = 32.0;
pub(crate) const TABS_H: f32 = 26.0;
pub(crate) const RIBBON_H: f32 = 98.0;
/// The arrows of a ribbon wider than the window.
const RIBBON_ARROW: f32 = 18.0;
pub(crate) const DOC_TABS_H: f32 = 26.0;
pub(crate) const STATUS_H: f32 = 22.0;

/// Under the menu whose Area has the id `menu`, and over all else: the press that closes the menu
/// lands here and ends, so a click meant only to dismiss it does not also run or select what is beneath.
pub(crate) fn press_ends_here(ctx: &egui::Context, menu: &str) {
    let order = egui::Order::Foreground;
    let whole = ctx.content_rect();
    let layer = egui::Area::new(egui::Id::new((menu, "press ends here"))).order(order).fixed_pos(whole.min).show(ctx, |ui| {
        ui.set_min_size(whole.size());
    });
    // (Pressed, this comes to the top of its order; the menu is kept directly above it.)
    ctx.set_sublayer(layer.response.layer_id, egui::LayerId::new(order, egui::Id::new(menu)));
}

/// Window-level state.
#[derive(Debug, Clone)]
pub(crate) struct Chrome {
    pub tab: usize,
    pub show_browser: bool,
    pub show_cube: bool,
    pub show_navbar: bool,
    /// The origin planes drawn in the view (View > Origin Planes), not only while a sketch's plane
    /// is being picked.
    pub show_origin_planes: bool,
    /// Work planes drawn in the view (View > Work Planes), those each shown on its own (DEC-106).
    pub show_work_planes: bool,
    pub origin_open: bool,
    pub bodies_open: bool,
    /// Browser rows opened to show their children (a feature's sketch).
    pub expanded: BTreeSet<FeatureId>,
    pub browser_filter: Option<String>,
    pub browser_menu: Option<Pos2>,
    pub file_menu: Option<Pos2>,
    pub about: bool,
    pub mass: bool,
    pub options: bool,
    /// Application Options: a new sketch on a face shows the face's edges as reference geometry.
    pub autoproject: bool,
    /// The Design Table dialog is open, and the parameters ticked in it for a new table.
    pub table: bool,
    pub table_pick: std::collections::BTreeSet<String>,
    /// The Standard Parts dialog is open, and the part and size picked in it.
    pub library: bool,
    pub library_pick: (String, String),
    /// Frames for which the dialog still brings the picked size into view.
    pub library_scroll: u8,
    /// The 3D Print Check window: what it checks against and what it last found.
    pub print: crate::print_dialog::PrintState,
    /// Sheet metal: its defaults dialog and the flat pattern view.
    pub sheet: crate::sheet::SheetUi,
    /// The Parameters dialog is open.
    pub params: bool,
    /// A browser row being dragged.
    pub browser_drag: Option<crate::browser::BrowserDrag>,
    pub radial: Option<crate::radial::Radial>,
    pub theme: ThemeName,
    /// The theme egui's own widgets were last styled with.
    pub applied_theme: Option<ThemeName>,
    pub search: String,
    pub search_pick: usize,
    /// As the last frame ended, the search box had the keys.
    pub search_had_keys: bool,
    /// A split button's drop-down: the button's id and where to open the list.
    pub dropdown: Option<(&'static str, Pos2)>,
    /// How far the ribbon is scrolled, and how wide its panels came to in the last frame: a
    /// window narrower than a tab's ribbon goes along it by the arrows at its ends.
    pub ribbon_scroll: f32,
    pub ribbon_width: f32,
    /// "Save changes?" waiting for an answer.
    pub save_prompt: Option<SavePrompt>,
    /// A file that a save would replace though it has changed on disk: what to do about it.
    pub overwrite_prompt: Option<std::path::PathBuf>,
    /// Application Options: where Gmsh and CalculiX are, as typed (empty: on the search path).
    pub programs: [String; 2],
    /// The report of the fault Tenon met last time, to tell of once.
    pub crash: Option<std::path::PathBuf>,
    /// The solid pointed at in the browser's Solid Bodies folder: lit in the view.
    pub body_lit: Option<usize>,
}

/// New, Open or Exit waiting on "Save changes?".
#[derive(Debug, Clone)]
pub(crate) struct SavePrompt {
    /// The command to run after Save or Don't Save.
    pub then: String,
    /// What would be lost: file names, the open document's first.
    pub files: Vec<String>,
    /// Save has been given the keyboard focus (it is the default button).
    pub focused: bool,
}

impl Default for Chrome {
    fn default() -> Self {
        Chrome {
            tab: 0,
            show_browser: true,
            show_cube: true,
            show_navbar: true,
            show_origin_planes: false,
            show_work_planes: true,
            origin_open: false,
            bodies_open: false,
            expanded: BTreeSet::new(),
            browser_filter: None,
            browser_menu: None,
            file_menu: None,
            about: false,
            mass: false,
            options: false,
            autoproject: true,
            programs: Default::default(),
            crash: None,
            body_lit: None,
            params: false,
            table: false,
            table_pick: Default::default(),
            library: false,
            library_pick: Default::default(),
            library_scroll: 0,
            print: Default::default(),
            sheet: Default::default(),
            browser_drag: None,
            radial: None,
            theme: ThemeName::default(),
            applied_theme: None,
            search: String::new(),
            search_pick: 0,
            search_had_keys: false,
            dropdown: None,
            ribbon_scroll: 0.0,
            ribbon_width: 0.0,
            save_prompt: None,
            overwrite_prompt: None,
        }
    }
}

/// What "<file> has changed on disk" was answered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OverwriteAnswer {
    Overwrite,
    SaveAs,
    Cancel,
}

/// The answers to "Save changes?".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SaveAnswer {
    Save,
    DontSave,
    Cancel,
}

/// A drawing's file name (a drawing never saved: its name).
fn drw_file(d: &DrwDoc) -> String {
    d.path
        .as_ref()
        .and_then(|p| p.file_name())
        .map_or_else(|| format!("{}.{}", d.session.drawing().name, tenon_io::drw::EXTENSION), |n| n.to_string_lossy().into_owned())
}

/// An assembly's file name (an assembly never saved: its name).
fn asm_file(a: &AsmDoc) -> String {
    a.path
        .as_ref()
        .and_then(|p| p.file_name())
        .map_or_else(|| format!("{}.{}", a.session.assembly().name, tenon_io::asm::EXTENSION), |n| n.to_string_lossy().into_owned())
}

/// An assembly's `file` and its changed parts, when anything in it changed. `in_place`: the part
/// edited in place (its session is the workbench's while it is) and whether it changed.
fn asm_changes(s: &AsmSession, file: String, in_place: Option<(&str, bool)>) -> Vec<String> {
    let parts: Vec<String> = s
        .parts
        .iter()
        .filter(|(key, p)| match in_place {
            Some((k, changed)) if k == key.as_str() => changed,
            _ => p.session.is_dirty(),
        })
        .map(|(key, _)| file_name(key).to_owned())
        .collect();
    if !s.is_dirty() && parts.is_empty() {
        return Vec::new();
    }
    std::iter::once(file).chain(parts).collect()
}

/// Text width in `font`.
pub(crate) fn text_width(ui: &Ui, text: &str, font: egui::FontId) -> f32 {
    ui.painter().layout_no_wrap(text.to_owned(), font, Color32::WHITE).size().x
}

pub(crate) fn tooltip(cmd: &UiCommand) -> String {
    let key = cmd.key.map(|k| format!(" ({k})")).unwrap_or_default();
    format!("{}{key}\n{}", cmd.name(), cmd.tip)
}

/// A small downward triangle (drop-down marker).
fn caret(ui: &Ui, at: Pos2, color: Color32) {
    ui.painter().add(egui::Shape::convex_polygon(vec![at + vec2(-3.0, -1.5), at + vec2(3.0, -1.5), at + vec2(0.0, 2.0)], color, Stroke::NONE));
}

/// What a click on a split button hit.
#[derive(PartialEq)]
enum Hit {
    None,
    Main,
    Arrow(Pos2),
}

/// A ribbon button. Large: icon over one or two label lines; small: icon then label; icon: icon
/// only. Buttons with a drop-down list have an arrow part (below for large, right for small).
fn ribbon_button(ui: &Ui, rect: Rect, cmd: &UiCommand, active: bool, t: &Tokens) -> Hit {
    // (Tests press a ribbon button by its command, as a user by its picture.)
    crate::drawing::remember(ui, &format!("ribbon {}", cmd.id), rect);
    let has_more = !cmd.more.is_empty();
    let arrow_zone = match cmd.size {
        Size::Large if has_more => Some(Rect::from_min_max(pos2(rect.left(), rect.bottom() - 18.0), rect.max)),
        Size::Small if has_more => Some(Rect::from_min_max(pos2(rect.right() - 13.0, rect.top()), rect.max)),
        _ => None,
    };
    let resp = ui.interact(rect, ui.id().with(cmd.id), Sense::CLICK);
    let p = ui.painter();
    if active || resp.is_pointer_button_down_on() {
        p.rect_filled(rect, 3.0, t.pressed);
    } else if resp.hovered() {
        p.rect_filled(rect, 3.0, t.hover);
        if let Some(z) = arrow_zone {
            p.rect_stroke(rect, 3.0, Stroke::new(1.0, t.pressed), egui::StrokeKind::Inside);
            let line = if cmd.size == Size::Large { [z.left_top(), z.right_top()] } else { [z.left_top(), z.left_bottom()] };
            p.line_segment(line, Stroke::new(1.0, t.pressed));
        }
    }
    match cmd.size {
        Size::Large => {
            let ir = Rect::from_center_size(pos2(rect.center().x, rect.top() + 19.0), vec2(30.0, 30.0));
            icons::paint_colored(p, ir, cmd.icon, t.icon, t, true);
            let lines: Vec<&str> = cmd.label.split('\n').collect();
            for (i, line) in lines.iter().enumerate() {
                let y = rect.top() + 38.0 + i as f32 * 13.0;
                let last = i + 1 == lines.len();
                // (A label of one line has its arrow below it, drawn after this.)
                if last && has_more && lines.len() > 1 {
                    let w = text_width(ui, line, theme::small());
                    p.text(pos2(rect.center().x - 5.0, y), Align2::CENTER_TOP, *line, theme::small(), t.text);
                    caret(ui, pos2(rect.center().x + w / 2.0, y + 7.0), t.text);
                } else {
                    p.text(pos2(rect.center().x, y), Align2::CENTER_TOP, *line, theme::small(), t.text);
                }
            }
            if has_more && lines.len() == 1 {
                caret(ui, pos2(rect.center().x, rect.top() + 58.0), t.text);
            }
        }
        Size::Small => {
            let ir = Rect::from_min_size(pos2(rect.left() + 3.0, rect.center().y - 8.0), vec2(16.0, 16.0));
            icons::paint_colored(p, ir, cmd.icon, t.icon, t, true);
            p.text(pos2(ir.right() + 5.0, rect.center().y), Align2::LEFT_CENTER, cmd.name(), theme::small(), t.text);
            if has_more {
                caret(ui, pos2(rect.right() - 6.0, rect.center().y), t.text);
            }
        }
        Size::Icon => {
            icons::paint_colored(p, rect.shrink(3.0), cmd.icon, t.icon, t, true);
        }
    }
    let resp = resp.on_hover_text(tooltip(cmd));
    if !resp.clicked() {
        return Hit::None;
    }
    match (arrow_zone, resp.interact_pointer_pos()) {
        (Some(z), Some(at)) if z.contains(at) => Hit::Arrow(pos2(rect.left(), rect.bottom() + 2.0)),
        _ => Hit::Main,
    }
}

/// An icon-only button (quick access, navigation bar). Returns true when clicked.
pub(crate) fn icon_button(ui: &Ui, rect: Rect, cmd: &UiCommand, active: bool, t: &Tokens) -> bool {
    let resp = ui.interact(rect, ui.id().with(cmd.id), Sense::CLICK);
    if active {
        ui.painter().rect_filled(rect, 3.0, t.pressed);
    } else if resp.hovered() {
        ui.painter().rect_filled(rect, 3.0, t.hover);
    }
    icons::paint_colored(ui.painter(), rect.shrink(rect.width() * 0.18), cmd.icon, t.icon, t, true);
    resp.on_hover_text(tooltip(cmd)).clicked()
}

impl Workbench {
    /// The ribbon of the environment: drawing, assembly, or part (also while a part is edited in
    /// place or from a drawing).
    pub(crate) fn ribbon_def(&self) -> &'static [RibbonTab] {
        if self.in_drawing() {
            DRW_RIBBON
        } else if self.in_assembly() {
            ASM_RIBBON
        } else {
            RIBBON
        }
    }

    /// The Return button at the end of the ribbon: back to the assembly from a part edited in
    /// place, or back to the drawing from its model.
    fn return_command(&self) -> Option<&'static UiCommand> {
        if self.editing_in_place() {
            Some(&commands::RETURN)
        } else if self.editing_from_drawing() {
            Some(&commands::DRW_RETURN)
        } else {
            None
        }
    }

    /// The open document's file name and whether it has unsaved changes.
    fn document_label(&self) -> (String, bool) {
        if let Some(d) = &self.drw {
            let file = drw_file(d);
            let models_dirty = d.session.models.values().any(DrwModel::is_dirty);
            return match &d.editing {
                Some(key) => {
                    (format!("{file} > {}", file_name(key)), self.session.is_dirty() || self.asm.as_ref().is_some_and(|a| a.session.is_dirty()))
                }
                None => (file, d.session.is_dirty() || models_dirty),
            };
        }
        if let Some(a) = &self.asm {
            let file = match &a.editing {
                Some(e) => format!("{} > {}", asm_file(a), a.name(e.component)),
                None => asm_file(a),
            };
            return (file, a.session.is_dirty() || self.session.is_dirty());
        }
        (self.part_file(), self.session.is_dirty())
    }

    /// The part's file name (a part never saved: its name).
    fn part_file(&self) -> String {
        self.path
            .as_ref()
            .and_then(|p| p.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| format!("{}.tenon", self.session.document().name))
    }

    /// What New, Open or Exit would lose: the files with unsaved changes, the open document's
    /// first; empty when everything is saved. Under a drawing come the models changed from it,
    /// under an assembly its changed parts, the model or part being edited included.
    pub(crate) fn unsaved_files(&self) -> Vec<String> {
        // The workbench's part: alone, edited in place in an assembly, or edited from a drawing.
        let part_dirty = self.session.is_dirty();
        let asm = self.asm.as_ref().map(|a| asm_changes(&a.session, asm_file(a), a.editing.as_ref().map(|e| (e.key.as_str(), part_dirty))));
        if let Some(d) = &self.drw {
            let editing = d.editing.as_deref();
            let mut models = Vec::new();
            for (key, m) in &d.session.models {
                let edited = editing == Some(key.as_str());
                match m {
                    DrwModel::Part(_) if edited => models.extend(part_dirty.then(|| file_name(key).to_owned())),
                    DrwModel::Assembly(_) if edited => models.extend(asm.clone().unwrap_or_default()),
                    DrwModel::Part(s) => models.extend(s.is_dirty().then(|| file_name(key).to_owned())),
                    DrwModel::Assembly(a) => models.extend(asm_changes(a, file_name(key).to_owned(), None)),
                    DrwModel::Missing(_) => {}
                }
            }
            if !d.session.is_dirty() && models.is_empty() {
                return Vec::new();
            }
            return std::iter::once(drw_file(d)).chain(models).collect();
        }
        match asm {
            Some(files) => files,
            None if part_dirty => vec![self.part_file()],
            None => Vec::new(),
        }
    }

    /// "Save changes to <file>?" with Save, Don't Save and Cancel, over everything else. Enter
    /// answers Save (the default button), Esc Cancel.
    pub(crate) fn save_prompt(&mut self, ui: &Ui) {
        let Some(p) = self.chrome.save_prompt.as_mut() else { return };
        let focus = !std::mem::replace(&mut p.focused, true);
        let files = p.files.clone();
        let mut answer = None;
        egui::Modal::new(egui::Id::new("tn_save_prompt")).show(ui.ctx(), |ui| {
            ui.set_width(360.0);
            let (first, rest) = files.split_first().map_or(("", &[][..]), |(f, r)| (f.as_str(), r));
            ui.label(egui::RichText::new(format!("Save changes to {first}?")).font(theme::body()).strong());
            if !rest.is_empty() {
                ui.add_space(4.0);
                ui.label(egui::RichText::new("With the changed files it uses:").font(theme::small()));
                for f in rest {
                    ui.label(egui::RichText::new(format!("    {f}")).font(theme::small()));
                }
            }
            ui.add_space(12.0);
            // Three buttons of one width at the right, in the order Tab visits them.
            let size = vec2(88.0, 24.0);
            ui.horizontal(|ui| {
                ui.add_space(ui.available_width() - 3.0 * size.x - 2.0 * ui.spacing().item_spacing.x);
                for (label, key, a) in [
                    ("Save", "tn_save_save", SaveAnswer::Save),
                    ("Don't Save", "tn_save_discard", SaveAnswer::DontSave),
                    ("Cancel", "tn_save_cancel", SaveAnswer::Cancel),
                ] {
                    let r = ui.add_sized(size, egui::Button::new(label));
                    crate::drawing::remember(ui, key, r.rect);
                    if focus && a == SaveAnswer::Save {
                        r.request_focus();
                    }
                    if r.clicked() {
                        answer = Some(a);
                    }
                }
            });
        });
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            answer = Some(SaveAnswer::Cancel);
        }
        if let Some(a) = answer {
            self.answer_save_prompt(a);
        }
    }

    /// "<file> has changed on disk": a save was refused because another window or program saved it
    /// since it was opened here. Overwrite, Save As or Cancel; Esc is Cancel, and it is the
    /// button Enter answers, since the other two lose or scatter someone's work.
    pub(crate) fn overwrite_prompt(&mut self, ui: &Ui) {
        if let Some(path) = tenon_io::project::take_refused_save() {
            self.chrome.overwrite_prompt = Some(path);
        }
        let Some(path) = self.chrome.overwrite_prompt.clone() else { return };
        let mut answer = None;
        egui::Modal::new(egui::Id::new("tn_overwrite_prompt")).show(ui.ctx(), |ui| {
            ui.set_width(420.0);
            let name = path.file_name().map_or_else(|| path.display().to_string(), |n| n.to_string_lossy().into_owned());
            ui.label(egui::RichText::new(format!("{name} has changed on disk")).font(theme::body()).strong());
            ui.add_space(4.0);
            ui.label(
                egui::RichText::new("Another window or program has saved it since it was opened here. Overwriting replaces what it saved.")
                    .font(theme::small()),
            );
            ui.add_space(12.0);
            let size = vec2(88.0, 24.0);
            ui.horizontal(|ui| {
                ui.add_space(ui.available_width() - 3.0 * size.x - 2.0 * ui.spacing().item_spacing.x);
                for (label, key, a) in [
                    ("Overwrite", "tn_overwrite_yes", OverwriteAnswer::Overwrite),
                    ("Save As", "tn_overwrite_as", OverwriteAnswer::SaveAs),
                    ("Cancel", "tn_overwrite_cancel", OverwriteAnswer::Cancel),
                ] {
                    let r = ui.add_sized(size, egui::Button::new(label));
                    crate::drawing::remember(ui, key, r.rect);
                    if a == OverwriteAnswer::Cancel && !ui.ctx().memory(|m| m.focused().is_some()) {
                        r.request_focus();
                    }
                    if r.clicked() {
                        answer = Some(a);
                    }
                }
            });
        });
        if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            answer = Some(OverwriteAnswer::Cancel);
        }
        let Some(answer) = answer else { return };
        self.chrome.overwrite_prompt = None;
        let done = match answer {
            OverwriteAnswer::Cancel => Ok(()),
            OverwriteAnswer::Overwrite => {
                tenon_io::project::may_overwrite(&path);
                self.save_everything()
            }
            OverwriteAnswer::SaveAs => self.run_unprompted("file.save_as"),
        };
        if let Err(e) = done {
            self.set_error(format!("Not saved: {e}"));
        }
    }

    /// Cancel leaves everything as it was. Save saves (a document never saved asks where); then,
    /// as after Don't Save, the waiting command runs. A save that fails or is not given a file
    /// stops there, with nothing lost.
    pub(crate) fn answer_save_prompt(&mut self, answer: SaveAnswer) {
        let Some(p) = self.chrome.save_prompt.take() else { return };
        if answer == SaveAnswer::Cancel {
            return;
        }
        if answer == SaveAnswer::Save
            && let Err(e) = self.save_everything()
        {
            self.set_error(format!("Not saved: {e}"));
            return;
        }
        if let Err(e) = self.run_unprompted(&p.then) {
            self.set_error(e);
        }
    }

    pub(crate) fn title_bar(&mut self, ui: &mut Ui, t: &Tokens) {
        let r = ui.max_rect();
        // Tenon's mark: a tenon in its mortise.
        let mark = Rect::from_min_size(pos2(r.left() + 8.0, r.center().y - 10.0), vec2(20.0, 20.0));
        ui.painter().rect_filled(mark, 4.0, t.accent);
        ui.painter().rect_filled(Rect::from_center_size(mark.center() + vec2(0.0, 2.0), vec2(6.0, 12.0)), 1.0, t.title_bar);
        let mut x = mark.right() + 12.0;
        let mut clicked = None;
        for (gi, group) in QUICK_ACCESS.iter().enumerate() {
            if gi > 0 {
                ui.painter().vline(x + 2.0, (r.top() + 8.0)..=(r.bottom() - 8.0), Stroke::new(1.0, t.separator));
                x += 7.0;
            }
            for cmd in *group {
                let br = Rect::from_min_size(pos2(x, r.center().y - 12.0), vec2(24.0, 24.0));
                if icon_button(ui, br, cmd, false, t) {
                    clicked = Some(cmd.id);
                }
                x += 26.0;
            }
        }
        let (file, dirty) = self.document_label();
        let dirty = if dirty { " *" } else { "" };
        ui.painter().text(r.center(), Align2::CENTER_CENTER, format!("Tenon     {file}{dirty}"), theme::body(), t.text_dim);

        // Help, then command search to its left.
        let help = Rect::from_min_size(pos2(r.right() - 32.0, r.center().y - 11.0), vec2(22.0, 22.0));
        let hresp = ui.interact(help, ui.id().with("help"), Sense::CLICK);
        if hresp.hovered() {
            ui.painter().rect_filled(help, 3.0, t.hover);
        }
        ui.painter().circle_stroke(help.center(), 8.0, Stroke::new(1.3, t.icon));
        ui.painter().text(help.center(), Align2::CENTER_CENTER, "?", theme::small(), t.icon);
        if hresp.on_hover_text("About Tenon").clicked() {
            clicked = Some("app.about");
        }
        let search = Rect::from_min_size(pos2(help.left() - 246.0, r.center().y - 11.0), vec2(238.0, 22.0));
        self.command_search(ui, search, t);
        if let Some(id) = clicked {
            self.command(id);
        }
    }

    /// The search box: type part of a command's name; arrows choose, Enter runs.
    fn command_search(&mut self, ui: &mut Ui, rect: Rect, t: &Tokens) {
        let id = egui::Id::new("tn_search");
        let focused = ui.memory(|m| m.has_focus(id));
        // Esc in the box is for the box, and not for a panel that is open: what was typed goes. (By
        // now the box has lost the keys to it: asked of the last frame.)
        if self.chrome.search_had_keys && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
            self.chrome.search.clear();
        }
        let results: Vec<&'static UiCommand> = commands::search(&self.chrome.search, self.command_env()).into_iter().take(12).collect();
        if focused && !results.is_empty() {
            let n = results.len();
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowDown)) {
                self.chrome.search_pick = (self.chrome.search_pick + 1) % n;
            }
            if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::ArrowUp)) {
                self.chrome.search_pick = (self.chrome.search_pick + n - 1) % n;
            }
        }
        self.chrome.search_pick = self.chrome.search_pick.min(results.len().saturating_sub(1));
        ui.painter().rect_filled(rect, 3.0, t.field);
        ui.painter().rect_stroke(rect, 3.0, Stroke::new(1.0, if focused { t.accent } else { t.border }), egui::StrokeKind::Inside);
        icons::paint(ui.painter(), Rect::from_min_size(rect.left_top() + vec2(5.0, 4.0), vec2(14.0, 14.0)), Icon::Search, t.text_dim);
        let edit = egui::TextEdit::singleline(&mut self.chrome.search)
            .id(id)
            .hint_text("Search commands...")
            .frame(Frame::NONE)
            .font(theme::body())
            .text_color(t.text)
            .desired_width(rect.width() - 28.0);
        let resp = ui.put(Rect::from_min_max(rect.min + vec2(22.0, 3.0), rect.max - vec2(4.0, 1.0)), edit);
        // Only a click puts the cursor in the search box: Tab is for the value boxes.
        if resp.gained_focus() && !resp.clicked() && !ui.input(|i| i.pointer.any_pressed()) {
            resp.surrender_focus();
        }
        if resp.changed() {
            self.chrome.search_pick = 0;
        }
        // (Enter here is for the search, whatever it finds, and not for a panel that is open.)
        let enter = resp.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Enter));
        let mut run: Option<&'static str> = None;
        if enter {
            run = results.get(self.chrome.search_pick).map(|c| c.id);
            if results.is_empty() && !self.chrome.search.trim().is_empty() {
                self.set_status(format!("No command is called \"{}\".", self.chrome.search.trim()));
            }
        }
        // Left with nothing found: what was typed goes, so that the next search starts afresh.
        if resp.lost_focus() && results.is_empty() {
            self.chrome.search.clear();
        }
        if (focused || resp.has_focus()) && !results.is_empty() {
            egui::Area::new(egui::Id::new("tn_search_results")).order(egui::Order::Foreground).fixed_pos(rect.left_bottom() + vec2(0.0, 2.0)).show(
                ui.ctx(),
                |ui| {
                    Frame::menu(ui.style()).fill(t.panel).show(ui, |ui| {
                        ui.set_width(rect.width() + 60.0);
                        for (i, c) in results.iter().enumerate() {
                            let (row, rresp) = ui.allocate_exact_size(vec2(ui.available_width(), 34.0), Sense::CLICK);
                            if i == self.chrome.search_pick || rresp.hovered() {
                                ui.painter().rect_filled(row, 3.0, t.hover);
                            }
                            icons::paint_colored(
                                ui.painter(),
                                Rect::from_min_size(row.left_top() + vec2(4.0, 8.0), vec2(18.0, 18.0)),
                                c.icon,
                                t.icon,
                                t,
                                true,
                            );
                            let key = c.key.map(|k| format!("   {k}")).unwrap_or_default();
                            ui.painter().text(
                                row.left_top() + vec2(28.0, 3.0),
                                Align2::LEFT_TOP,
                                format!("{}{key}", c.name()),
                                theme::body(),
                                t.text,
                            );
                            let place = commands::location(c.id).unwrap_or_else(|| "Menus and toolbars".into());
                            ui.painter().text(row.left_top() + vec2(28.0, 18.0), Align2::LEFT_TOP, place, theme::small(), t.text_dim);
                            if rresp.clicked() {
                                run = Some(c.id);
                            }
                        }
                    });
                },
            );
        }
        self.chrome.search_had_keys = resp.has_focus();
        if let Some(id) = run {
            self.chrome.search.clear();
            ui.memory_mut(|m| m.surrender_focus(egui::Id::new("tn_search")));
            self.command(id);
        }
    }

    pub(crate) fn ribbon_tabs(&mut self, ui: &mut Ui, t: &Tokens) {
        let r = ui.max_rect();
        let file = Rect::from_min_size(pos2(r.left() + 6.0, r.top() + 3.0), vec2(48.0, r.height() - 3.0));
        let resp = ui.interact(file, ui.id().with("file"), Sense::CLICK);
        crate::drawing::remember(ui, "tn_file_tab", file);
        ui.painter().rect_filled(
            file,
            egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 },
            if resp.hovered() { t.accent.gamma_multiply(1.15) } else { t.accent },
        );
        ui.painter().text(file.center(), Align2::CENTER_CENTER, "File", theme::body(), t.accent_text);
        if resp.clicked() {
            self.chrome.file_menu = Some(file.left_bottom() + vec2(0.0, 2.0));
        }
        let mut x = file.right() + 6.0;
        let sketching = self.is_sketching();
        // A part shows the tabs that go with what it is (sheet metal or not, folded or flat).
        let part = !self.in_assembly() && !self.in_drawing();
        let order: Vec<usize> = if part { self.part_tabs() } else { (0..self.ribbon_def().len()).collect() };
        for i in order {
            let Some(tab) = self.ribbon_def().get(i) else { continue };
            let w = text_width(ui, tab.name, theme::body()) + 22.0;
            let tr = Rect::from_min_size(pos2(x, r.top() + 3.0), vec2(w, r.height() - 3.0));
            let resp = ui.interact(tr, ui.id().with(("tab", i)), Sense::CLICK);
            let active = i == self.chrome.tab;
            if active {
                ui.painter().rect_filled(tr, egui::CornerRadius { nw: 3, ne: 3, sw: 0, se: 0 }, t.ribbon);
                let s = Stroke::new(1.0, t.border);
                ui.painter().line_segment([tr.left_bottom(), tr.left_top()], s);
                ui.painter().line_segment([tr.left_top(), tr.right_top()], s);
                ui.painter().line_segment([tr.right_top(), tr.right_bottom()], s);
            } else if resp.hovered() {
                ui.painter().rect_filled(tr, 3.0, t.hover);
            }
            // While sketching, the Sketch tab is the contextual one.
            let contextual = (sketching && i == commands::SKETCH_TAB) || i == commands::SKETCH3D_TAB;
            let color = if active || (contextual && !self.in_assembly()) { t.text } else { t.text_dim };
            ui.painter().text(tr.center(), Align2::CENTER_CENTER, tab.name, theme::body(), color);
            if resp.clicked() {
                self.chrome.tab = i;
            }
            x += w + 1.0;
        }
        ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, t.border));
    }

    pub(crate) fn ribbon(&mut self, ui: &mut Ui, t: &Tokens) {
        let r = ui.max_rect();
        let Some(tab) = self.ribbon_def().get(self.chrome.tab).or_else(|| self.ribbon_def().first()) else {
            return;
        };
        let back = self.return_command();
        let return_panel = back.map(|c| [commands::RibbonPanel { title: "Return", commands: std::slice::from_ref(c) }]);
        let return_panel: &[commands::RibbonPanel] = return_panel.as_ref().map_or(&[], |p| &p[..]);
        let editing = back.is_some();
        let title_h = 17.0;
        let top = r.top() + 4.0;
        let content_h = r.height() - title_h - 8.0;
        let reach = (self.chrome.ribbon_width - r.width()).max(0.0);
        let scroll = self.chrome.ribbon_scroll.clamp(0.0, reach);
        let mut x = r.left() + 6.0 - scroll;
        let mut clicked = None;
        let active_tool = self.active_tool_id();
        let panels: Vec<&commands::RibbonPanel> = tab.panels.iter().chain(if editing { return_panel } else { &[] }).collect();
        for panel in panels {
            let start = x;
            let mut hit = |h: Hit, id: &'static str| match h {
                Hit::Main => clicked = Some((id, None)),
                Hit::Arrow(at) => clicked = Some((id, Some(at))),
                Hit::None => {}
            };
            // Buttons in the order the panel lists them, in runs of one size: large ones side
            // by side, small ones and icon-only ones three to a column.
            let row_h = content_h / 3.0;
            let mut rest: &[UiCommand] = panel.commands;
            while let Some(first) = rest.first() {
                let n = rest.iter().take_while(|c| c.size == first.size).count();
                let (run, after) = rest.split_at(n);
                rest = after;
                match first.size {
                    Size::Large => {
                        for cmd in run {
                            // (Some buttons read differently as the part changes.)
                            let shown = UiCommand { label: self.ribbon_label(cmd.id, cmd.label), ..*cmd };
                            let cmd = &shown;
                            let w = cmd.label.split('\n').map(|l| text_width(ui, l, theme::small())).fold(0.0, f32::max)
                                + if cmd.more.is_empty() { 12.0 } else { 20.0 };
                            let w = w.max(44.0);
                            hit(
                                ribbon_button(ui, Rect::from_min_size(pos2(x, top), vec2(w, content_h)), cmd, active_tool == Some(cmd.id), t),
                                cmd.id,
                            );
                            x += w + 2.0;
                        }
                    }
                    Size::Small => {
                        for column in run.chunks(3) {
                            let w = column
                                .iter()
                                .map(|c| text_width(ui, &c.name(), theme::small()) + if c.more.is_empty() { 30.0 } else { 42.0 })
                                .fold(0.0, f32::max);
                            for (row, cmd) in column.iter().enumerate() {
                                let br = Rect::from_min_size(pos2(x, top + row as f32 * row_h), vec2(w, row_h - 1.0));
                                // (A style toggle lights while it is on.)
                                let lit = active_tool == Some(cmd.id)
                                    || (cmd.id == "sketch.center_point"
                                        && matches!(&self.mode, crate::workbench::Mode::Sketch(s) if s.center_points));
                                hit(ribbon_button(ui, br, cmd, lit, t), cmd.id);
                            }
                            x += w + 3.0;
                        }
                    }
                    Size::Icon => {
                        for column in run.chunks(3) {
                            for (row, cmd) in column.iter().enumerate() {
                                let br = Rect::from_min_size(pos2(x, top + row as f32 * row_h + (row_h - 22.0) / 2.0), vec2(22.0, 22.0));
                                hit(ribbon_button(ui, br, cmd, active_tool == Some(cmd.id), t), cmd.id);
                            }
                            x += 24.0;
                        }
                    }
                }
            }
            // (As wide as its title, when that is wider than its buttons.)
            x = x.max(start + text_width(ui, panel.title, theme::small()) + 4.0);
            let title = Rect::from_min_max(pos2(start, r.bottom() - title_h - 1.0), pos2(x, r.bottom() - 1.0));
            ui.painter().text(title.center(), Align2::CENTER_CENTER, panel.title, theme::small(), t.text_dim);
            x += 5.0;
            ui.painter().vline(x, (r.top() + 6.0)..=(r.bottom() - 4.0), Stroke::new(1.0, t.separator));
            x += 6.0;
        }
        ui.painter().hline(r.x_range(), r.bottom() - 0.5, Stroke::new(1.0, t.border));
        self.chrome.ribbon_width = x + scroll - r.left();
        // What does not fit is reached by an arrow at the end it lies beyond, over the buttons
        // there; a step at a time, or by the wheel.
        let reach = (self.chrome.ribbon_width - r.width()).max(0.0);
        let step = (r.width() * 0.6).max(120.0);
        let mut scrolled = scroll;
        for (key, shown, rect, way) in [
            ("tn_ribbon_back", scroll > 0.0, Rect::from_min_size(r.left_top(), vec2(RIBBON_ARROW, r.height() - 1.0)), -1.0),
            ("tn_ribbon_on", scroll < reach, Rect::from_min_size(pos2(r.right() - RIBBON_ARROW, r.top()), vec2(RIBBON_ARROW, r.height() - 1.0)), 1.0),
        ] {
            if !shown {
                continue;
            }
            let resp = ui.interact(rect, egui::Id::new(key), Sense::CLICK);
            crate::drawing::remember(ui, key, rect);
            ui.painter().rect_filled(rect, 0.0, if resp.hovered() { t.hover } else { t.ribbon });
            let c = rect.center();
            let tip = pos2(c.x + way * 4.0, c.y);
            let back = |dy: f32| pos2(c.x - way * 4.0, c.y + dy);
            ui.painter().add(egui::Shape::convex_polygon(vec![tip, back(-6.0), back(6.0)], t.text, Stroke::NONE));
            if resp.on_hover_text("More of the ribbon: the window is narrower than it").clicked() {
                scrolled += way * step;
            }
        }
        if reach > 0.0 && ui.rect_contains_pointer(r) {
            let (dx, dy) = ui.input(|i| (i.smooth_scroll_delta.x, i.smooth_scroll_delta.y));
            scrolled -= if dx != 0.0 { dx } else { dy };
        }
        self.chrome.ribbon_scroll = scrolled.clamp(0.0, reach);
        match clicked {
            Some((id, Some(at))) => self.chrome.dropdown = Some((id, at)),
            Some((id, None)) => self.command(id),
            None => {}
        }
    }

    /// The list under a split button's arrow.
    pub(crate) fn dropdown(&mut self, ui: &Ui, t: &Tokens) {
        let Some((id, at)) = self.chrome.dropdown else { return };
        let Some(cmd) = commands::find(id) else {
            self.chrome.dropdown = None;
            return;
        };
        press_ends_here(ui.ctx(), "tn_dropdown");
        let mut chosen = None;
        // As wide as its longest row, so that it covers no more than it must and rarely has to move
        // for the window's edge.
        let rows: Vec<&UiCommand> = cmd.more.iter().filter_map(|m| commands::find(m)).collect();
        let width = rows.iter().map(|c| text_width(ui, &c.name(), theme::body()) + 40.0).fold(130.0, f32::max);
        let shown = egui::Area::new(egui::Id::new("tn_dropdown")).order(egui::Order::Foreground).fixed_pos(at).show(ui.ctx(), |ui| {
            Frame::menu(ui.style())
                .fill(t.panel)
                .show(ui, |ui| {
                    ui.set_width(width);
                    for c in &rows {
                        let (row, resp) = ui.allocate_exact_size(vec2(width, 26.0), Sense::CLICK);
                        crate::drawing::remember(ui, &format!("list {}", c.id), row);
                        if resp.hovered() {
                            ui.painter().rect_filled(row, 3.0, t.hover);
                        }
                        icons::paint_colored(
                            ui.painter(),
                            Rect::from_min_size(row.left_top() + vec2(4.0, 4.0), vec2(18.0, 18.0)),
                            c.icon,
                            t.icon,
                            t,
                            true,
                        );
                        ui.painter().text(row.left_center() + vec2(28.0, 0.0), Align2::LEFT_CENTER, c.name(), theme::body(), t.text);
                        if resp.on_hover_text(tooltip(c)).clicked() {
                            chosen = Some(c.id);
                        }
                    }
                })
                .response
                .rect
        });
        // (Where the list is drawn: where it was asked to open, less what the window's edge moved it.)
        let outside = ui.input(|i| i.pointer.any_pressed() && !i.pointer.interact_pos().is_some_and(|p| shown.inner.contains(p)));
        if let Some(id) = chosen {
            self.chrome.dropdown = None;
            self.command(id);
        } else if outside || ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.chrome.dropdown = None;
        }
    }

    pub(crate) fn doc_tabs(&mut self, ui: &mut Ui, t: &Tokens) {
        let r = ui.max_rect();
        let (label, _) = self.document_label();
        let w = text_width(ui, &label, theme::small()) + 34.0;
        let tab = Rect::from_min_size(pos2(r.left() + 8.0, r.top()), vec2(w, r.height()));
        ui.painter().rect_filled(tab, 0.0, t.panel);
        ui.painter().hline(tab.x_range(), tab.top() + 0.5, Stroke::new(2.0, t.accent));
        icons::paint_colored(
            ui.painter(),
            Rect::from_min_size(pos2(tab.left() + 6.0, tab.center().y - 7.0), vec2(14.0, 14.0)),
            if self.in_drawing() {
                Icon::Drawing
            } else if self.asm.is_some() {
                Icon::Assembly
            } else {
                Icon::Part
            },
            t.icon,
            t,
            true,
        );
        ui.painter().text(pos2(tab.left() + 24.0, tab.center().y), Align2::LEFT_CENTER, label, theme::small(), t.text);
        ui.painter().hline(r.x_range(), r.top() + 0.5, Stroke::new(1.0, t.border));
    }

    pub(crate) fn status_bar(&mut self, ui: &mut Ui, t: &Tokens) {
        let r = ui.max_rect();
        let color = if self.status_error { t.history_marker } else { t.text_dim };
        let status = if self.status.is_empty() { "Ready".to_owned() } else { self.status.clone() };
        let mut right = Vec::new();
        // (An agent may drive this window: said for as long as it may.)
        if let Some((port, _)) = self.control_address() {
            right.push(format!("Control port {port} open"));
        }
        if let Some(d) = self.drw_status() {
            right.push(d);
        }
        if let Some(a) = self.asm_status() {
            right.push(a);
        }
        if let Some(d) = self.sketch_dof_text() {
            right.push(d);
        }
        if self.waiting {
            right.push("Updating...".into());
        } else if self.scene_seq > 0 && !self.in_assembly() && !self.in_drawing() {
            right.push(format!("{:.0} ms", self.scene.regen_ms + self.scene.mesh_ms));
        }
        right.push("mm".to_owned());
        let right = right.join("      ");
        let width = ui.painter().layout_no_wrap(right.clone(), theme::small(), t.text_dim).size().x;
        ui.painter().text(pos2(r.right() - 10.0, r.center().y), Align2::RIGHT_CENTER, right, theme::small(), t.text_dim);
        // What is said, its first line as far as there is room, and all of it to read under the
        // pointer. (Long ones would run under the counts and off the window, and more lines than
        // the bar holds would show as pieces of the middle ones.)
        let room = Rect::from_min_max(r.min, pos2((r.right() - 18.0 - width).max(r.left()), r.max.y));
        let first = status.lines().next().unwrap_or_default().to_owned();
        let said = ui.painter().layout_no_wrap(first.clone(), theme::small(), color).size().x;
        ui.painter().with_clip_rect(room).text(pos2(r.left() + 8.0, r.center().y), Align2::LEFT_CENTER, first.clone(), theme::small(), color);
        if said + 8.0 > room.width() || first.len() < status.trim_end().len() {
            ui.interact(room, egui::Id::new("tn_status_said"), Sense::hover()).on_hover_text(status);
        }
        if !self.is_sketching() {
            return;
        }
        // While sketching: how dimensions read, and whether constraint symbols show. Each is a
        // button to the left of the counts.
        let mut edge = r.right() - 10.0 - width - 18.0;
        let mut button = |ui: &mut Ui, key: &str, label: String, tip: &str| -> bool {
            let w = ui.painter().layout_no_wrap(label.clone(), theme::small(), t.text).size().x + 14.0;
            let br = Rect::from_min_size(pos2(edge - w, r.top() + 2.0), vec2(w, r.height() - 4.0));
            edge = br.left() - 6.0;
            let resp = ui.interact(br, ui.id().with(key), Sense::CLICK);
            ui.painter().rect_filled(br, 3.0, if resp.hovered() { t.hover } else { t.field });
            ui.painter().text(br.center(), Align2::CENTER_CENTER, label, theme::small(), t.text);
            crate::drawing::remember(ui, key, br);
            resp.on_hover_text(tip).clicked()
        };
        let display = self.view.dim_display;
        if button(
            ui,
            "tn_status_dimensions",
            format!("Dimensions: {}", display.label()),
            "How dimensions read in the sketch: their value, their parameter's name, or both. Click to change.",
        ) {
            self.view.dim_display = display.next();
        }
        let shown = self.view.show_constraints;
        if button(
            ui,
            "tn_status_constraints",
            format!("Constraints: {}", if shown { "shown" } else { "hidden" }),
            "Show or hide the constraint symbols beside the sketch's geometry (F8 shows them, F9 hides them).",
        ) {
            self.view.show_constraints = !shown;
        }
    }

    pub(crate) fn file_menu(&mut self, ui: &mut Ui, t: &Tokens) {
        let Some(at) = self.chrome.file_menu else {
            return;
        };
        press_ends_here(ui.ctx(), "tn_file_menu");
        let mut chosen = None;
        let entries = if self.in_drawing() { commands::DRW_FILE_MENU } else { FILE_MENU };
        let shown = egui::Area::new(egui::Id::new("tn_file_menu")).order(egui::Order::Foreground).fixed_pos(at).show(ui.ctx(), |ui| {
            Frame::menu(ui.style())
                .fill(t.panel)
                .show(ui, |ui| {
                    ui.set_min_width(190.0);
                    for (label, id) in entries {
                        if crate::drawing::button(ui, label, id).clicked() {
                            chosen = Some(*id);
                        }
                    }
                    ui.separator();
                    for (label, id) in [("Options...", "tools.options"), ("About Tenon", "app.about"), ("Exit", "app.exit")] {
                        if crate::drawing::button(ui, label, id).clicked() {
                            chosen = Some(id);
                        }
                    }
                })
                .response
                .rect
        });
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.chrome.file_menu = None;
        }
        // A press anywhere else closes it, as it does a list.
        if ui.input(|i| i.pointer.any_pressed() && !i.pointer.interact_pos().is_some_and(|p| shown.inner.contains(p))) {
            self.chrome.file_menu = None;
        }
        if let Some(id) = chosen {
            self.chrome.file_menu = None;
            self.command(id);
        }
    }

    /// Esc leaves what is on the screen: the topmost window closes, as its X or Cancel does. With none
    /// open, the navigation bar goes back to Select and Free Rotate stops. A study being worked out
    /// comes first, as its words say, and a menu or a prompt that is open has it for itself.
    pub(crate) fn esc_leaves(&mut self, ui: &Ui) {
        let pressed =
            ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Escape, pressed: true, repeat: false, .. })));
        let c = &self.chrome;
        let menu = c.file_menu.is_some() || c.browser_menu.is_some() || c.dropdown.is_some() || c.radial.is_some();
        let prompt = c.save_prompt.is_some() || c.overwrite_prompt.is_some() || self.recover_offer.is_some();
        let running = self.port_run.is_some() || self.analysis.as_ref().is_some_and(|e| e.running.is_some() || e.shaping.is_some());
        if !pressed || self.keys_elsewhere || menu || prompt || running {
            return;
        }
        type Shut = fn(&mut Workbench);
        let (a, d) = (self.asm.as_deref(), self.drw.as_deref());
        let windows: [(&str, bool, Shut); 16] = [
            ("About Tenon", c.about, |w| w.chrome.about = false),
            ("Application Options", c.options, |w| w.chrome.options = false),
            ("Tenon met a fault", c.crash.is_some(), |w| w.chrome.crash = None),
            ("Parameters", c.params, |w| w.chrome.params = false),
            ("Properties", c.mass, |w| w.chrome.mass = false),
            ("Design Table", c.table, |w| w.chrome.table = false),
            ("Standard Parts", c.library, |w| w.chrome.library = false),
            ("3D Print Check", c.print.open, |w| w.chrome.print.open = false),
            ("Sheet Metal Defaults", c.sheet.defaults.is_some(), |w| w.chrome.sheet.defaults = None),
            ("Punch Library", matches!(&self.panel, Some(crate::panels::Panel::Punch(p)) if p.library), |w| {
                if let Some(crate::panels::Panel::Punch(p)) = &mut w.panel {
                    p.library = false;
                }
            }),
            ("Bill of Materials", a.is_some_and(|a| a.bom), |w| {
                if let Some(a) = w.asm.as_mut() {
                    a.bom = false;
                }
            }),
            ("Interference", a.is_some_and(|a| a.clashes.is_some()), |w| {
                if let Some(a) = w.asm.as_mut() {
                    a.clashes = None;
                }
            }),
            ("Drawing View", d.is_some_and(|d| d.base_dialog.is_some()), |w| {
                if let Some(d) = w.drw.as_mut() {
                    d.base_dialog = None;
                }
            }),
            ("Edit View", d.is_some_and(|d| d.view_dialog.is_some()), |w| {
                if let Some(d) = w.drw.as_mut() {
                    d.view_dialog = None;
                }
            }),
            ("Text", d.is_some_and(|d| d.text_dialog.is_some()), |w| {
                if let Some(d) = w.drw.as_mut() {
                    d.text_dialog = None;
                }
            }),
            ("Suggested Dimensions", d.is_some_and(|d| d.suggest_dialog.is_some()), |w| {
                if let Some(d) = w.drw.as_mut() {
                    d.suggest_dialog = None;
                }
            }),
        ];
        // The one on top: the last in egui's order, of those it has drawn.
        let order: Vec<egui::LayerId> = ui.ctx().memory(|m| m.layer_ids().collect());
        let height = |title: &str| order.iter().position(|l| l.id == egui::Id::new(title));
        let top = windows.iter().filter(|w| w.1).max_by_key(|w| height(w.0)).map(|w| w.2);
        let rotating = a.is_some_and(|a| a.rotate);
        let nav = self.view.nav != crate::viewport::Nav::Select;
        if let Some(shut) = top {
            shut(self);
        } else if nav {
            self.view.nav = crate::viewport::Nav::Select;
            self.set_status("Ready");
        } else if rotating {
            if let Some(a) = self.asm.as_mut() {
                a.rotate = false;
            }
            self.set_status("Dragging moves components again.");
        } else {
            return;
        }
        // (Nothing else is to take it for itself.)
        ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
    }

    pub(crate) fn windows(&mut self, ui: &mut Ui) {
        let mut about = self.chrome.about;
        egui::Window::new("About Tenon").open(&mut about).collapsible(false).resizable(false).default_width(420.0).show(ui.ctx(), |ui| {
            ui.heading(concat!("Tenon ", env!("CARGO_PKG_VERSION")));
            ui.label("Free, open-source parametric 3D CAD.");
            ui.add_space(6.0);
            ui.label("Licence: MIT OR Apache-2.0.");
            ui.label("Geometry kernel: OpenCASCADE Technology 8 (LGPL-2.1 with the Open CASCADE exception), dynamically linked.");
            ui.label("Forked from CADCraft (MIT OR Apache-2.0). See NOTICE.");
            ui.label("The other software Tenon is built with, and its licences: licenses/THIRD-PARTY.txt beside the program.");
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.hyperlink_to("Getting started", "https://github.com/ElRashoMacuin24/tenon/blob/main/docs/user-guide.md");
                ui.label("·");
                ui.hyperlink_to("Report a problem", crate::crash::ISSUES);
            });
            ui.add_space(6.0);
            ui.small("Tenon is not affiliated with any CAD vendor.");
        });
        self.chrome.about = about;

        let mut options = self.chrome.options;
        egui::Window::new("Application Options")
            .open(&mut options)
            .collapsible(false)
            .resizable(false)
            .default_width(320.0)
            .default_pos([300.0, 170.0])
            .show(ui.ctx(), |ui| {
                ui.strong("Colors");
                ui.horizontal(|ui| {
                    ui.label("UI theme");
                    ui.radio_value(&mut self.chrome.theme, ThemeName::Light, "Light");
                    ui.radio_value(&mut self.chrome.theme, ThemeName::Dark, "Dark");
                });
                ui.add_space(6.0);
                ui.strong("Display");
                ui.checkbox(&mut self.chrome.show_cube, "Orientation cube");
                ui.checkbox(&mut self.chrome.show_navbar, "Navigation bar");
                ui.checkbox(&mut self.chrome.show_origin_planes, "Origin planes");
                ui.checkbox(&mut self.chrome.show_work_planes, "Work planes");
                ui.checkbox(&mut self.chrome.show_browser, "Model browser");
                ui.add_space(6.0);
                ui.strong("Sketch");
                let r = ui.checkbox(&mut self.chrome.autoproject, "Autoproject edges for sketch creation and edit");
                crate::drawing::remember(ui, "tn_options_autoproject", r.rect);
                r.on_hover_text(
                    "A new sketch on a face shows the face's edges as reference geometry: dimension and constrain to them, or use them as a profile",
                );
                ui.add_space(6.0);
                self.program_options(ui);
            });
        self.chrome.options = options;
        self.crash_window(ui);

        let t = crate::theme::Tokens::of(self.chrome.theme);
        self.parameters_window(ui, &t);
        self.part_properties_window(ui, &t);
        self.design_table_window(ui, &t);
        self.sheet_defaults_window(ui, &t);
        self.library_window(ui, &t);
        self.punch_library_window(ui, &t);
        self.print_window(ui, &t);
    }
}
