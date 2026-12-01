//! The 3D viewport: drawing (GPU or software), navigation, picking, orientation cube, navigation
//! bar and axis triad.

use std::hash::{Hash, Hasher};

use egui::{Align2, Color32, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use serde_json::json;
use tenon_geom::{Aabb3, Vec3};
use tenon_kernel::Placed;
use tenon_kernel::SurfaceKind;
use tenon_model::{FaceRef, Fingerprint, OriginPlane, Scene};
use tenon_render::detail::{Detail, detail};
use tenon_render::gpu::{Body, BodyColors, Viewport};
use tenon_render::pick::{pick_edge_in, pick_face_in};
use tenon_render::raster::{self, Style};
use tenon_render::{Camera, Projection};

use crate::chrome::icon_button;
use crate::commands::NAV_BAR;
use crate::theme::{self, Tokens};
use crate::workbench::{Mode, Workbench};

/// Something picked in the 3D view.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Pick {
    Face { body: usize, face: u32 },
    Edge { body: usize, edge: u32 },
}

impl Pick {
    pub(crate) fn valid_in(&self, s: &Scene) -> bool {
        match self {
            Pick::Face { body, face } => s.bodies.get(*body).is_some_and(|b| (*face as usize) < b.faces.len()),
            Pick::Edge { body, edge } => s.bodies.get(*body).is_some_and(|b| b.mesh.edges.iter().any(|e| e.edge == *edge)),
        }
    }
}

/// What the left mouse button does in the viewport.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Nav {
    Select,
    Orbit,
    Pan,
    Zoom,
}

struct Gpu {
    viewport: Viewport,
    texture: Option<egui::TextureId>,
}

/// How a sketch dimension reads (the status bar's Dimensions button, while sketching).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum DimDisplay {
    /// "40".
    #[default]
    Value,
    /// "d0": the parameter's name, to use in other dimensions' equations.
    Name,
    /// "d0 = 40", or "d1 = d0 / 2" for one driven by an equation.
    Expression,
}

impl DimDisplay {
    pub(crate) fn label(self) -> &'static str {
        match self {
            DimDisplay::Value => "Value",
            DimDisplay::Name => "Name",
            DimDisplay::Expression => "Expression",
        }
    }
    pub(crate) fn next(self) -> DimDisplay {
        match self {
            DimDisplay::Value => DimDisplay::Name,
            DimDisplay::Name => DimDisplay::Expression,
            DimDisplay::Expression => DimDisplay::Value,
        }
    }
}

/// How the model is drawn (View > Visual Style).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) enum VisualStyle {
    #[default]
    ShadedEdges,
    Shaded,
    Wireframe,
}

impl VisualStyle {
    fn faces(self) -> bool {
        self != VisualStyle::Wireframe
    }
    fn edges(self) -> bool {
        self != VisualStyle::Shaded
    }
}

/// A camera move in progress (view changes glide rather than jump).
#[derive(Clone, Copy, Debug)]
pub(crate) struct ViewAnim {
    pub from: Camera,
    pub to: Camera,
    pub start: f64,
}

/// Length of a view transition in seconds.
pub(crate) const VIEW_TRANSITION: f64 = 0.3;
/// Views remembered for "Previous View".
const VIEW_HISTORY: usize = 30;

/// View state of the workbench.
pub(crate) struct View {
    pub camera: Camera,
    pub fitted: bool,
    pub nav: Nav,
    pub hover: Option<Pick>,
    /// The origin plane under the pointer while picking a sketch plane.
    pub plane_hover: Option<OriginPlane>,
    /// The work plane, axis or point under the pointer, when it can be picked.
    pub work_hover: Option<tenon_model::FeatureId>,
    /// The plane, axis or origin of a UCS under the pointer, when it can be picked.
    pub ucs_hover: Option<crate::work::Reference>,
    /// Where the pointer was as the open panel last looked (which end of an edge it is at).
    pub pointer: Option<Pos2>,
    pub selection: Vec<Pick>,
    pub anim: Option<ViewAnim>,
    pub style: VisualStyle,
    /// Where a selection box started.
    pub box_start: Option<Pos2>,
    /// Home orientation: yaw, pitch, roll.
    pub home: (f64, f64, f64),
    /// Earlier views, most recent last.
    pub previous: Vec<Camera>,
    /// The view to return to when the sketch being edited is finished.
    pub sketch_return: Option<Camera>,
    /// A sketch entered before its plane was known: the view turns to it when it is.
    pub aim_at: Option<tenon_model::FeatureId>,
    /// Input time of the current frame (seconds).
    pub now: f64,
    gpu: Option<Gpu>,
    /// How each body of the scene was drawn last (level of detail), and the scene it was.
    detail: (u64, Vec<Detail>),
    /// What the GPU holds: (geometry and base colours, highlights) keys.
    uploaded: Option<(u64, u64)>,
    soft: Option<(egui::TextureHandle, u64)>,
    /// How sketch dimensions read: their value, their name, or both.
    pub dim_display: DimDisplay,
    /// Constraint symbols are drawn beside sketch geometry (F8 shows them, F9 hides them).
    pub show_constraints: bool,
    /// Last viewport rectangle (points).
    pub rect: Rect,
}

impl Default for View {
    fn default() -> Self {
        let c = Camera::default();
        View {
            camera: c,
            fitted: false,
            nav: Nav::Select,
            hover: None,
            plane_hover: None,
            work_hover: None,
            ucs_hover: None,
            pointer: None,
            selection: Vec::new(),
            anim: None,
            style: VisualStyle::default(),
            box_start: None,
            dim_display: DimDisplay::Value,
            show_constraints: true,
            home: (c.yaw, c.pitch, c.roll),
            previous: Vec::new(),
            sketch_return: None,
            aim_at: None,
            now: 0.0,
            gpu: None,
            detail: (0, Vec::new()),
            uploaded: None,
            soft: None,
            rect: Rect::from_min_size(Pos2::ZERO, vec2(800.0, 600.0)),
        }
    }
}

/// The selection rectangle: solid when dragged left to right (window: what is fully inside),
/// dashed right to left (crossing: whatever it touches).
fn draw_selection_box(ui: &Ui, a: Pos2, b: Pos2) {
    let r = Rect::from_two_pos(a, b);
    let crossing = b.x < a.x;
    let color = if crossing { Color32::from_rgb(0x6c, 0xd0, 0x7a) } else { Color32::from_rgb(0x5a, 0xa8, 0xf0) };
    let p = ui.painter();
    p.rect_filled(r, 0.0, color.gamma_multiply(0.12));
    let stroke = Stroke::new(1.0, color);
    if crossing {
        let pts = vec![r.left_top(), r.right_top(), r.right_bottom(), r.left_bottom(), r.left_top()];
        p.extend(Shape::dashed_line(&pts, stroke, 5.0, 3.0));
    } else {
        p.rect_stroke(r, 0.0, stroke, egui::StrokeKind::Inside);
    }
}

fn smoothstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

impl View {
    pub(crate) fn toggle_nav(&mut self, id: &str) {
        let n = match id {
            "view.orbit" => Nav::Orbit,
            "view.pan" => Nav::Pan,
            _ => Nav::Zoom,
        };
        self.nav = if self.nav == n { Nav::Select } else { n };
    }
}

fn srgb(c: Color32) -> [f32; 3] {
    let lin = |v: u8| {
        let s = f32::from(v) / 255.0;
        if s <= 0.04045 { s / 12.92 } else { ((s + 0.055) / 1.055).powf(2.4) }
    };
    [lin(c.r()), lin(c.g()), lin(c.b())]
}

const BODY: Color32 = Color32::from_rgb(0xb8, 0xc0, 0xc8);
const BODY_DIM: Color32 = Color32::from_rgb(0x8a, 0x92, 0x9a);
const EDGE: Color32 = Color32::from_rgb(0x18, 0x1c, 0x22);
/// Edges on a body too dark for `EDGE` to show.
const EDGE_LIGHT: Color32 = Color32::from_rgb(0x9a, 0xa2, 0xaa);

/// The edge colour that shows on faces of colour `face`.
fn edge_on(face: Color32) -> Color32 {
    let luma = 0.299 * f32::from(face.r()) + 0.587 * f32::from(face.g()) + 0.114 * f32::from(face.b());
    if luma < 70.0 { EDGE_LIGHT } else { EDGE }
}

/// `c` darkened to `by` of its brightness.
fn shaded(c: Color32, by: f32) -> Color32 {
    let s = |v: u8| (f32::from(v) * by).round() as u8;
    Color32::from_rgb(s(c.r()), s(c.g()), s(c.b()))
}

pub(crate) const HOVER: Color32 = Color32::from_rgb(0x8f, 0xdc, 0xd6);
pub(crate) const SELECTED: Color32 = Color32::from_rgb(0xf0, 0xa0, 0x3c);
/// Other components while a part is edited in place.
const CONTEXT: Color32 = Color32::from_rgb(0x6c, 0x76, 0x82);
/// A face with a cosmetic thread: darker and warmer than the body, so it reads as threaded.
const THREAD: Color32 = Color32::from_rgb(0x96, 0x88, 0x6c);

impl Workbench {
    /// Glides the camera to `to`, remembering the current view for "Previous View".
    pub(crate) fn animate_to(&mut self, to: Camera) {
        let from = self.view.camera;
        if self.view.previous.last() != Some(&from) {
            self.view.previous.push(from);
            if self.view.previous.len() > VIEW_HISTORY {
                self.view.previous.remove(0);
            }
        }
        self.view.anim = Some(ViewAnim { from, to, start: self.view.now });
    }

    /// Advances a view transition; true while one runs.
    pub(crate) fn step_view_anim(&mut self) -> bool {
        let Some(a) = self.view.anim else { return false };
        let t = (self.view.now - a.start) / VIEW_TRANSITION;
        if t >= 1.0 || !t.is_finite() {
            self.view.camera = a.to;
            self.view.anim = None;
            false
        } else {
            self.view.camera = Camera::lerp(&a.from, &a.to, smoothstep(t));
            true
        }
    }

    /// The camera framing the part from the eye direction `eye_dir`.
    fn fitted_along(&self, eye_dir: Vec3) -> Camera {
        let mut c = self.view.anim.map_or(self.view.camera, |a| a.to);
        c.look_along(eye_dir);
        if let Some(b) = self.scene_box().or_else(|| self.sketch_box()) {
            c.fit(&b);
        }
        c
    }

    /// Looks from a direction (orientation cube, standard views), framing the part.
    pub(crate) fn look_from(&mut self, eye_dir: Vec3) {
        let to = self.fitted_along(eye_dir);
        self.animate_to(to);
    }

    pub(crate) fn home_view(&mut self) {
        let (yaw, pitch, roll) = self.view.home;
        let mut to = self.view.anim.map_or(self.view.camera, |a| a.to);
        (to.yaw, to.pitch, to.roll) = (yaw, pitch, roll);
        if let Some(b) = self.scene_box().or_else(|| self.sketch_box()) {
            to.fit(&b);
        }
        self.animate_to(to);
    }

    pub(crate) fn zoom_all(&mut self) {
        let mut to = self.view.anim.map_or(self.view.camera, |a| a.to);
        match self.scene_box().or_else(|| self.sketch_box()) {
            Some(b) => to.fit(&b),
            None => {
                to.target = Vec3::ZERO;
                to.distance = 200.0;
            }
        }
        self.animate_to(to);
    }

    pub(crate) fn previous_view(&mut self) -> Result<(), String> {
        let to = self.view.previous.pop().ok_or("there is no previous view")?;
        self.view.anim = Some(ViewAnim { from: self.view.camera, to, start: self.view.now });
        Ok(())
    }

    pub(crate) fn scene_box(&self) -> Option<Aabb3> {
        // (A 3D sketch shown is part of what there is to see: it is on no plane of the part.)
        match (self.scene.bbox(), self.sketch3d_box()) {
            (Some(a), Some(b)) => Some(a.union(&b)),
            (a, b) => a.or(b),
        }
    }

    /// Radius of everything the camera may need in its depth range.
    pub(crate) fn scene_radius(&self) -> f64 {
        let c = &self.view.camera;
        match self.scene_box() {
            Some(b) => b.diagonal() / 2.0 + b.center().dist(c.target) + 1.0,
            None => c.distance.max(100.0),
        }
    }

    pub(crate) fn fit_view(&mut self) {
        let b = self.scene_box().or_else(|| self.sketch_box());
        match b {
            Some(b) => self.view.camera.fit(&b),
            None => {
                self.view.camera.target = Vec3::ZERO;
                self.view.camera.distance = 200.0;
            }
        }
    }

    pub(crate) fn look_at(&mut self) -> Result<(), String> {
        if let Mode::Sketch(s) = &self.mode {
            let f = self.sketch_frame(s.feature).ok_or("the sketch plane is not known yet")?;
            self.look_at_frame(&f);
            return Ok(());
        }
        let (n, c) = self.selected_plane().ok_or("select a planar face first")?;
        let mut to = self.view.anim.map_or(self.view.camera, |a| a.to);
        to.look_along(n);
        to.target = c;
        self.animate_to(to);
        Ok(())
    }

    /// The current camera turned square to a plane, with the plane's X axis pointing right.
    pub(crate) fn square_to(&self, f: &tenon_geom::Frame) -> Camera {
        let mut to = self.view.anim.map_or(self.view.camera, |a| a.to);
        to.look_along(f.z());
        let (r, u) = (to.right(), to.up());
        to.roll = (-f.x().dot(u)).atan2(f.x().dot(r));
        to
    }

    /// Looks square at a plane with its X axis pointing right (sketch planes).
    pub(crate) fn look_at_frame(&mut self, f: &tenon_geom::Frame) {
        let to = self.square_to(f);
        self.animate_to(to);
    }

    /// Normal and centroid of the selected planar face.
    fn selected_plane(&self) -> Option<(Vec3, Vec3)> {
        self.view.selection.iter().find_map(|p| match p {
            Pick::Face { body, face } => {
                let (_, info) = self.scene.bodies.get(*body)?.faces.get(*face as usize)?;
                match info.surface {
                    SurfaceKind::Plane { normal, .. } => Some((normal, info.centroid)),
                    _ => None,
                }
            }
            Pick::Edge { .. } => None,
        })
    }

    /// A persistent reference to the selected face, if it is planar and referable.
    pub(crate) fn selected_face_ref(&self) -> Option<FaceRef> {
        self.view.selection.iter().find_map(|p| match p {
            Pick::Face { body, face } => {
                let (name, info) = self.scene.bodies.get(*body)?.faces.get(*face as usize)?;
                match info.surface {
                    SurfaceKind::Plane { .. } => Some(FaceRef { origin: (*name)?, fingerprint: Fingerprint::of(info) }),
                    _ => None,
                }
            }
            Pick::Edge { .. } => None,
        })
    }

    pub(crate) fn viewport(&mut self, ui: &mut Ui, render: Option<&egui_wgpu::RenderState>, t: &Tokens) {
        if self.in_drawing() {
            self.drw_canvas(ui, t);
            return;
        }
        if self.flat_shown() {
            self.flat_canvas(ui, t);
            return;
        }
        let rect = ui.max_rect();
        self.view.rect = rect;
        if self.step_view_anim() {
            ui.ctx().request_repaint();
        }
        let mut mesh = egui::Mesh::default();
        for (p, c) in [
            (rect.left_top(), t.viewport_top),
            (rect.right_top(), t.viewport_top),
            (rect.right_bottom(), t.viewport_bottom),
            (rect.left_bottom(), t.viewport_bottom),
        ] {
            mesh.colored_vertex(p, c);
        }
        mesh.add_triangle(0, 1, 2);
        mesh.add_triangle(0, 2, 3);
        ui.painter().add(Shape::mesh(mesh));

        let resp = ui.interact(rect, ui.id().with("viewport"), Sense::CLICK | Sense::DRAG);
        // Right button: the radial menu. A click opens it; a flick picks the slot it points at.
        if resp.drag_started_by(egui::PointerButton::Secondary)
            && let Some(o) = ui.input(|i| i.pointer.press_origin())
        {
            self.open_radial(o);
        }
        if resp.drag_stopped_by(egui::PointerButton::Secondary)
            && let (Some(c), Some(p)) = (self.chrome.radial.as_ref().map(|r| r.center), resp.interact_pointer_pos().or_else(|| resp.hover_pos()))
        {
            self.radial_flick(c, p);
        }
        if resp.secondary_clicked()
            && let Some(p) = resp.interact_pointer_pos().or_else(|| resp.hover_pos())
        {
            self.open_radial(p);
        }
        self.navigate(ui, &resp, rect);
        let sketching = matches!(self.mode, Mode::Sketch(_));
        let sketching3d = self.is_sketching3d();
        if self.in_assembly() {
            self.asm_pointer(ui, &resp, rect);
        } else if !sketching && !sketching3d {
            self.model_pointer(ui, &resp, rect);
        }
        self.draw_scene(ui, rect, render);
        self.asm_overlays(ui, rect, t);
        if !self.in_assembly() {
            self.draw_work(ui, rect, t);
            if !sketching {
                self.sketch_wires(ui, rect, t);
            }
            self.sketch3d_wires(ui, rect, t);
        }
        if self.pick_plane || self.primitive_wants_plane() || (self.chrome.show_origin_planes && !self.in_assembly()) {
            self.draw_origin_planes(ui, rect, self.view.plane_hover, t);
        }
        self.primitive_overlay(ui, rect, t);
        self.results_overlay(ui, rect, t);
        self.shape_overlay(ui, rect, t);
        self.analysis_overlay(ui, rect, t);
        self.shape_slider(ui, rect, t);
        self.print_overlay(ui, rect, t);
        if self.has_properties() {
            self.hole_markers(ui, rect, t);
            self.punch_markers(ui, rect, t);
            self.profile_overlay(ui, rect, t);
            self.axis_overlay(ui, rect, t);
            self.measure_overlay(ui, rect, t);
            self.fillet_overlay(ui, rect, t);
            self.rip_overlay(ui, rect, t);
            self.manipulator(ui, rect, t);
            self.mini_toolbar(ui, rect, t);
        }
        if sketching {
            self.sketch_ui(ui, &resp, rect, t);
        }
        if sketching3d {
            self.sketch3d_ui(ui, &resp, rect, t);
        }
        if let Some(banner) = self.messages(ui, rect, t) {
            self.repair_button(ui, banner);
        }
        self.triad(ui, pos2(rect.left() + 46.0, rect.bottom() - 46.0), t);
        if self.chrome.show_cube {
            self.cube(ui, pos2(rect.right() - 92.0, rect.top() + 82.0), t);
        }
        if self.chrome.show_navbar {
            self.nav_bar(ui, rect, t);
        }
    }

    /// What a left-button drag does: a navigation-bar tool, or a function key held down
    /// (F2 pan, F3 zoom, F4 orbit), else select.
    pub(crate) fn left_drag_tool(&self, ui: &Ui) -> Nav {
        let (f2, f3, f4) = ui.input(|i| (i.key_down(egui::Key::F2), i.key_down(egui::Key::F3), i.key_down(egui::Key::F4)));
        if f4 {
            Nav::Orbit
        } else if f2 {
            Nav::Pan
        } else if f3 {
            Nav::Zoom
        } else {
            self.view.nav
        }
    }

    /// Middle drag pans, Shift + middle drag orbits, the wheel zooms about the pointer; the left
    /// button navigates only with a navigation tool active.
    fn navigate(&mut self, ui: &Ui, resp: &egui::Response, rect: Rect) {
        let d = resp.drag_delta();
        let (dx, dy) = (f64::from(d.x), f64::from(d.y));
        let shift = ui.input(|i| i.modifiers.shift);
        let tool = self.left_drag_tool(ui);
        let left = resp.dragged_by(egui::PointerButton::Primary) && tool != Nav::Select;
        let middle = resp.dragged_by(egui::PointerButton::Middle);
        let mut moved = true;
        if (middle && shift) || (left && tool == Nav::Orbit) {
            self.view.camera.orbit(dx, dy);
        } else if middle || (left && tool == Nav::Pan) {
            self.view.camera.pan(dx, dy, f64::from(rect.height()));
        } else if left && tool == Nav::Zoom {
            self.view.camera.zoom((dy * 0.01).exp(), None);
        } else {
            moved = false;
        }
        if resp.hovered() {
            let scroll = ui.input(|i| i.smooth_scroll_delta.y + (i.zoom_delta() - 1.0) * 200.0);
            if scroll.abs() > 0.01 {
                let towards = resp.hover_pos().and_then(|p| self.point_under(p, rect));
                self.view.camera.zoom((-f64::from(scroll) * 0.0015).exp(), towards);
                moved = true;
            }
        }
        if moved {
            // The user took over: stop any view transition where it is.
            self.view.anim = None;
        }
    }

    /// Faces and edges inside (window, dragged left to right) or touching (crossing, right to
    /// left) a screen rectangle.
    pub(crate) fn box_pick(&self, a: Pos2, b: Pos2, rect: Rect) -> Vec<Pick> {
        let sel = Rect::from_two_pos(a, b);
        let crossing = b.x < a.x;
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        let cam = &self.view.camera;
        let mut out = Vec::new();
        for (bi, b) in self.scene.bodies.iter().enumerate() {
            let (m, placed) = (&b.mesh, b.placed());
            let screen = |p: [f32; 3]| cam.project(placed.point(p), w, h).map(|(x, y, _)| rect.min + vec2(x as f32, y as f32));
            for range in &m.faces {
                let idx = m.indices.get(range.first as usize..(range.first as usize).saturating_add(range.count as usize)).unwrap_or(&[]);
                let pts: Vec<Option<Pos2>> = idx.iter().map(|i| m.positions.get(*i as usize).and_then(|p| screen(*p))).collect();
                let hit = if crossing {
                    pts.iter().flatten().any(|p| sel.contains(*p))
                        || pts.as_chunks::<3>().0.iter().any(|t| match (t[0], t[1], t[2]) {
                            (Some(p0), Some(p1), Some(p2)) => {
                                [sel.min, sel.max, sel.left_bottom(), sel.right_top()].iter().any(|c| inside(&[p0, p1, p2], *c))
                            }
                            _ => false,
                        })
                } else {
                    !pts.is_empty() && pts.iter().all(|p| p.is_some_and(|p| sel.contains(p)))
                };
                if hit {
                    out.push(Pick::Face { body: bi, face: range.face });
                }
            }
            for e in &m.edges {
                let pts: Vec<Option<Pos2>> = e.points.iter().map(|p| screen(*p)).collect();
                let hit = if crossing {
                    pts.iter().flatten().any(|p| sel.contains(*p))
                } else {
                    !pts.is_empty() && pts.iter().all(|p| p.is_some_and(|p| sel.contains(p)))
                };
                if hit {
                    out.push(Pick::Edge { body: bi, edge: e.edge });
                }
            }
        }
        out
    }

    /// Half the size of the origin planes shown while picking a sketch plane.
    pub(crate) fn origin_plane_half(&self) -> f64 {
        self.scene_box().map_or(40.0, |b| (b.diagonal() * 0.4).max(20.0))
    }

    /// The origin plane under a screen point, and how far along the pointer ray it is.
    pub(crate) fn origin_plane_at(&self, p: Pos2, rect: Rect) -> Option<(OriginPlane, f64)> {
        let (o, d) =
            self.view.camera.ray(f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
        let half = self.origin_plane_half();
        [OriginPlane::XY, OriginPlane::XZ, OriginPlane::YZ]
            .into_iter()
            .filter_map(|pl| {
                let f = pl.frame();
                let den = d.dot(f.z());
                if den.abs() < 1e-9 {
                    return None;
                }
                let t = (f.origin() - o).dot(f.z()) / den;
                let local = f.to_local(o + d * t);
                (t > 0.0 && local.x.abs() <= half && local.y.abs() <= half).then_some((pl, t))
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// The origin planes, the one under the pointer highlighted: while Start 2D Sketch waits, or
    /// when View > Origin Planes shows them.
    fn draw_origin_planes(&self, ui: &Ui, rect: Rect, hover: Option<OriginPlane>, t: &Tokens) {
        let half = self.origin_plane_half();
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        for pl in [OriginPlane::XY, OriginPlane::XZ, OriginPlane::YZ] {
            let f = pl.frame();
            let corners: Option<Vec<Pos2>> = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
                .iter()
                .map(|(a, b)| {
                    let q = f.plane_point(tenon_geom::Vec2::new(a * half, b * half));
                    self.view.camera.project(q, w, h).map(|(x, y, _)| rect.min + vec2(x as f32, y as f32))
                })
                .collect();
            let Some(c) = corners else { continue };
            let hot = hover == Some(pl);
            let fill = t.tint_work.gamma_multiply(if hot { 0.45 } else { 0.16 });
            let p = ui.painter();
            p.add(Shape::convex_polygon(c.clone(), fill, Stroke::NONE));
            p.add(Shape::closed_line(c.clone(), Stroke::new(if hot { 2.0 } else { 1.2 }, t.tint_work)));
            let label = match pl {
                OriginPlane::XY => "XY Plane",
                OriginPlane::XZ => "XZ Plane",
                OriginPlane::YZ => "YZ Plane",
            };
            p.text(c[3] + vec2(4.0, 4.0), Align2::LEFT_TOP, label, theme::small(), if hot { t.text } else { t.viewport_text });
        }
    }

    /// The tree of boxes over the bodies shown, which lets a ray or the pointer pass over
    /// most of a large assembly: made when first asked for after the scene has changed.
    pub(crate) fn body_tree(&self) -> Option<std::sync::Arc<tenon_render::pick::Bodies>> {
        let mut slot = self.pick_tree.borrow_mut();
        if slot.as_ref().is_none_or(|(seq, _)| *seq != self.scene_seq) {
            *slot = Some((self.scene_seq, std::sync::Arc::new(tenon_render::pick::Bodies::of(&self.scene.placed()))));
        }
        slot.as_ref().map(|(_, tree)| std::sync::Arc::clone(tree))
    }

    /// The model point under a screen position (face hit), if any.
    pub(crate) fn point_under(&self, p: Pos2, rect: Rect) -> Option<Vec3> {
        let (o, d) =
            self.view.camera.ray(f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
        let (meshes, tree) = (self.scene.placed(), self.body_tree());
        pick_face_in(tree.as_deref(), &meshes, o, d).map(|h| h.point)
    }

    /// Start 2D Sketch: a click on an origin plane or a planar face starts the sketch there,
    /// whichever is nearer along the pointer ray.
    fn pick_sketch_plane(&mut self, ui: &Ui, resp: &egui::Response, rect: Rect) {
        if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.pick_plane = false;
            self.set_status("Ready");
            return;
        }
        let Some(p) = resp.hover_pos() else {
            self.view.hover = None;
            return;
        };
        let under = self.plane_under(p, rect);
        if resp.clicked() {
            let r = match under {
                Some(tenon_model::PlaneRef::Work(id)) => self.create_sketch(json!({ "work_plane": id.0 })),
                Some(tenon_model::PlaneRef::Ucs { feature, plane }) => {
                    self.create_sketch(json!({ "ucs_plane": { "ucs": feature.0, "plane": format!("{plane:?}").to_lowercase() } }))
                }
                Some(tenon_model::PlaneRef::Face(fr)) => {
                    self.view.selection = self.view.hover.into_iter().collect();
                    self.create_sketch(json!({ "face": fr }))
                }
                Some(tenon_model::PlaneRef::Origin(pl)) => self.create_sketch(json!({ "plane": format!("{pl:?}").to_lowercase() })),
                None => Ok(()),
            };
            if let Err(e) = r {
                self.set_error(e);
            }
        }
    }

    /// The plane a click at `p` would take, for whatever is waiting for one (a new sketch, a
    /// primitive): a work plane drawn there, else the flat face or the origin plane that is
    /// nearer along the pointer's ray. What it is is shown as under the pointer.
    pub(crate) fn plane_under(&mut self, p: Pos2, rect: Rect) -> Option<tenon_model::PlaneRef> {
        let (o, d) =
            self.view.camera.ray(f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
        // A plane of a UCS, as a work plane, is drawn over the part.
        self.view.ucs_hover = None;
        if let Some(r @ crate::work::Reference::UcsPlane(feature, plane)) = self.ucs_at(p, rect, true, false, false) {
            self.view.ucs_hover = Some(r);
            self.view.work_hover = None;
            self.view.hover = None;
            self.view.plane_hover = None;
            return Some(tenon_model::PlaneRef::Ucs { feature, plane });
        }
        let (meshes, tree) = (self.scene.placed(), self.body_tree());
        let face = pick_face_in(tree.as_deref(), &meshes, o, d)
            .filter(|h| {
                self.scene
                    .bodies
                    .get(h.body)
                    .and_then(|b| b.faces.get(h.face as usize))
                    .is_some_and(|(name, info)| name.is_some() && matches!(info.surface, SurfaceKind::Plane { .. }))
            })
            .map(|h| (Pick::Face { body: h.body, face: h.face }, (h.point - o).dot(d)));
        drop(meshes);
        let plane = self.origin_plane_at(p, rect);
        // A work plane is drawn over the part, so it wins over faces and origin planes.
        let work = self.work_at(p, rect, true, false);
        let face_first = work.is_none()
            && match (face, plane) {
                (Some((_, tf)), Some((_, tp))) => tf <= tp,
                (Some(_), None) => true,
                _ => false,
            };
        self.view.work_hover = work.map(|w| w.0);
        self.view.hover = if face_first { face.map(|f| f.0) } else { None };
        self.view.plane_hover = if face_first || work.is_some() { None } else { plane.map(|p| p.0) };
        if let Some((id, _)) = work {
            Some(tenon_model::PlaneRef::Work(id))
        } else if face_first {
            match face {
                Some((Pick::Face { body, face }, _)) => self.face_ref_of(body, face).map(tenon_model::PlaneRef::Face),
                _ => None,
            }
        } else {
            plane.map(|(pl, _)| tenon_model::PlaneRef::Origin(pl))
        }
    }

    fn model_pointer(&mut self, ui: &Ui, resp: &egui::Response, rect: Rect) {
        self.view.work_hover = None;
        self.view.ucs_hover = None;
        self.view.plane_hover = None;
        // Selection box: a left drag with no navigation tool.
        if resp.drag_started_by(egui::PointerButton::Primary) && self.left_drag_tool(ui) == Nav::Select {
            self.view.box_start = ui.input(|i| i.pointer.press_origin());
        }
        if let Some(start) = self.view.box_start {
            let now = resp.interact_pointer_pos().or_else(|| resp.hover_pos()).unwrap_or(start);
            draw_selection_box(ui, start, now);
            if resp.drag_stopped() || !ui.input(|i| i.pointer.primary_down()) {
                self.view.box_start = None;
                let picks = self.box_pick(start, now, rect);
                if ui.input(|i| i.modifiers.command || i.modifiers.shift) {
                    for p in picks {
                        if !self.view.selection.contains(&p) {
                            self.view.selection.push(p);
                        }
                    }
                } else {
                    self.view.selection = picks;
                }
                if self.absorb_selection() {
                    return;
                }
                let (faces, edges) = self.view.selection.iter().fold((0, 0), |(f, e), p| match p {
                    Pick::Face { .. } => (f + 1, e),
                    Pick::Edge { .. } => (f, e + 1),
                });
                self.set_status(format!("{faces} faces and {edges} edges selected"));
            }
            return;
        }
        if self.chrome.sheet.pick_a_side {
            if ui.input(|i| i.key_pressed(egui::Key::Escape)) {
                self.chrome.sheet.pick_a_side = false;
                self.view.hover = None;
                self.set_status("Ready");
                return;
            }
            // Define A-Side: a flat face that can be referred to.
            let (meshes, tree) = (self.scene.placed(), self.body_tree());
            let hover = resp.hover_pos().and_then(|p| {
                let (x, y, w, h) = (f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
                let (o, d) = self.view.camera.ray(x, y, w, h);
                pick_face_in(tree.as_deref(), &meshes, o, d).filter(|f| {
                    self.scene
                        .bodies
                        .get(f.body)
                        .and_then(|b| b.faces.get(f.face as usize))
                        .is_some_and(|(name, info)| name.is_some() && matches!(info.surface, tenon_kernel::SurfaceKind::Plane { .. }))
                })
            });
            self.view.hover = hover.as_ref().map(|f| Pick::Face { body: f.body, face: f.face });
            if resp.clicked()
                && let Some(f) = hover
                && let Some(face) = self.face_ref_of(f.body, f.face)
                && let Err(e) = self.set_a_side(&face)
            {
                self.set_error(e);
            }
            return;
        }
        if self.pick_plane {
            self.pick_sketch_plane(ui, resp, rect);
            return;
        }
        if self.repair_pointer(ui, resp, rect) {
            return;
        }
        if self.primitive_pointer(resp, rect) {
            return;
        }
        if self.panel_pointer(resp, rect) {
            return;
        }
        let (meshes, tree) = (self.scene.placed(), self.body_tree());
        self.view.hover = resp.hover_pos().and_then(|p| {
            let (x, y, w, h) = (f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
            if let Some(e) = pick_edge_in(tree.as_deref(), &meshes, &self.view.camera, w, h, x, y, 5.0) {
                return Some(Pick::Edge { body: e.body, edge: e.edge });
            }
            let (o, d) = self.view.camera.ray(x, y, w, h);
            pick_face_in(tree.as_deref(), &meshes, o, d).map(|f| Pick::Face { body: f.body, face: f.face })
        });
        if resp.clicked() {
            let add = ui.input(|i| i.modifiers.command || i.modifiers.shift);
            match (self.view.hover, add) {
                (Some(p), true) => {
                    if let Some(i) = self.view.selection.iter().position(|q| *q == p) {
                        self.view.selection.remove(i);
                    } else {
                        self.view.selection.push(p);
                    }
                }
                (Some(p), false) => self.view.selection = vec![p],
                (None, _) => self.view.selection.clear(),
            }
            if let Some(Pick::Face { body, face }) = self.view.selection.last() {
                let note = self.scene.bodies.get(*body).and_then(|b| b.faces.get(*face as usize)).map(|(name, info)| {
                    let what = match name {
                        Some(o) => o.describe(&self.feature_name(o.feature())),
                        None => "face".into(),
                    };
                    format!("Selected {what} (area {:.2} mm^2)", info.area)
                });
                if let Some(n) = note {
                    self.set_status(n);
                }
            }
        }
    }

    /// Highlighted picks and their colours: the selection, an open panel's references, the hover.
    pub(crate) fn highlights(&self) -> Vec<(Pick, Color32)> {
        if self.in_assembly() {
            if matches!(self.panel, Some(crate::panels::Panel::Asm(_))) {
                let mut v: Vec<(Pick, Color32)> = self.repeat_highlights();
                v.extend(self.asm_panel_picks().into_iter().map(|p| (p, SELECTED)));
                v.extend(self.view.hover.map(|p| (p, HOVER)));
                return v;
            }
            return self.asm_highlights();
        }
        let mut v: Vec<(Pick, Color32)> = self.print_flags();
        v.extend(self.analysis_highlights());
        v.extend(self.view.selection.iter().map(|p| (*p, SELECTED)));
        v.extend(self.panel_picks().into_iter().map(|p| (p, SELECTED)));
        v.extend(self.repair_candidates().into_iter().map(|p| (p, crate::repair_ui::CANDIDATE)));
        v.extend(self.view.hover.map(|p| (p, HOVER)));
        // The solid pointed at in the browser, whole.
        if let Some(body) = self.chrome.body_lit {
            let faces = self.scene.bodies.get(body).map_or(0, |b| b.faces.len());
            v.extend((0..faces).filter_map(|f| u32::try_from(f).ok()).map(|face| (Pick::Face { body, face }, HOVER)));
        }
        v
    }

    /// The faces carrying a cosmetic thread, as (body, face): drawn in their own colour. (A
    /// modelled thread shows as what it is.)
    pub(crate) fn thread_faces(&self) -> Vec<(usize, u32)> {
        self.scene.threads.iter().filter(|t| !t.mark.modelled).filter_map(|t| t.at).collect()
    }

    /// The style the part is drawn in: its own, but as edges only under a study's results,
    /// which are drawn over it in its place (bent, they would not cover it).
    fn shown_style(&self) -> VisualStyle {
        if self.results_shown() || self.shape_shown() { VisualStyle::Wireframe } else { self.view.style }
    }

    /// The colours body `bi` is drawn in: (faces, edges, faces with a cosmetic thread). A part
    /// with a material or an appearance is drawn in that colour.
    pub(crate) fn body_palette(&self, bi: usize) -> (Color32, Color32, Color32) {
        let own = self.body_part(bi).1.map(|[r, g, b]| Color32::from_rgb(r, g, b));
        let face = own.unwrap_or(BODY);
        // In wireframe the edges are all there is, so they take the body colour.
        let edge = if self.shown_style() == VisualStyle::Wireframe { face } else { edge_on(face) };
        (face, edge, own.map_or(THREAD, |c| shaded(c, 0.7)))
    }

    fn colors(&self) -> Vec<BodyColors> {
        let dim = matches!(self.mode, Mode::Sketch(_));
        let threads = self.thread_faces();
        let mut colors: Vec<BodyColors> = (0..self.scene.bodies.len())
            .map(|bi| {
                let (face, edge, thread) = self.body_palette(bi);
                let face = if !dim {
                    face
                } else if face == BODY {
                    BODY_DIM
                } else {
                    shaded(face, 0.75)
                };
                let mut c = BodyColors { face: srgb(face), edge: srgb(edge), ..Default::default() };
                // Cosmetic threads first: a highlight on the same face goes over the tint.
                c.faces.extend(threads.iter().filter(|(body, _)| *body == bi).map(|(_, face)| (*face, srgb(thread))));
                c
            })
            .collect();
        // (Each highlight straight to its body: a thousand bodies do not each look through
        // all of them.)
        for (p, color) in self.highlights() {
            match p {
                Pick::Face { body, face } => {
                    if let Some(c) = colors.get_mut(body) {
                        c.faces.push((face, srgb(color)));
                    }
                }
                Pick::Edge { body, edge } => {
                    if let Some(c) = colors.get_mut(body) {
                        c.edges.push((edge, srgb(color)));
                    }
                }
            }
        }
        colors
    }

    /// What each body is, for the GPU upload: in an assembly, the component's part and placement
    /// (so moving one component re-sends only its bodies); otherwise the scene.
    fn body_keys(&self, colors: &[BodyColors]) -> Vec<u64> {
        let asm_keys = self.asm.as_ref().filter(|_| self.in_assembly()).map(|a| a.keys.clone());
        let context = self.context_meshes();
        let n = self.scene.bodies.len();
        (0..n + context.len())
            .map(|i| {
                let mut h = std::collections::hash_map::DefaultHasher::new();
                match (asm_keys.as_ref().and_then(|k| k.get(i)), i.checked_sub(n).and_then(|j| context.get(j))) {
                    (Some(k), _) => k.hash(&mut h),
                    (None, Some((k, _))) => k.hash(&mut h),
                    _ => (self.scene_seq, i).hash(&mut h),
                }
                if let Some(c) = colors.get(i) {
                    (c.face.map(f32::to_bits), c.edge.map(f32::to_bits)).hash(&mut h);
                }
                h.finish()
            })
            .collect()
    }

    /// How each body of the scene is drawn in a view `w` by `h` pixels: not at all if it is off
    /// the screen, from its far mesh if it is drawn small (and has one), else in full. Kept
    /// from frame to frame, so that a body near the limit does not change back and forth.
    pub(crate) fn body_detail(&mut self, w: f64, h: f64) -> Vec<Detail> {
        let was = std::mem::take(&mut self.view.detail);
        let same = was.0 == self.scene_seq && was.1.len() == self.scene.bodies.len();
        let now: Vec<Detail> = self
            .scene
            .bodies
            .iter()
            .enumerate()
            .map(|(i, b)| match b.bbox {
                Some(bb) => {
                    detail(&self.view.camera, w, h, (bb.min + bb.max) * 0.5, (bb.max - bb.min).len() * 0.5, was.1.get(i).copied().filter(|_| same))
                }
                None => Detail::Near,
            })
            .collect();
        self.view.detail = (self.scene_seq, now.clone());
        now
    }

    /// What a frame draws of the scene: (bodies, triangles, edge points), at each body's
    /// level of detail in a view `w` by `h` pixels.
    pub fn drawn(&mut self, w: f64, h: f64) -> (usize, usize, usize) {
        let levels = self.body_detail(w, h);
        let mut sum = (0, 0, 0);
        for (b, level) in self.scene.bodies.iter().zip(&levels) {
            let mesh = match level {
                Detail::Hidden => continue,
                Detail::Far => b.placed_at(true).mesh,
                Detail::Near => b.placed_at(false).mesh,
            };
            sum = (sum.0 + 1, sum.1 + mesh.triangle_count(), sum.2 + mesh.edges.iter().map(|e| e.points.len()).sum::<usize>());
        }
        sum
    }

    fn draw_scene(&mut self, ui: &Ui, rect: Rect, render: Option<&egui_wgpu::RenderState>) {
        let ppp = ui.ctx().pixels_per_point();
        let (w, hgt) = ((rect.width() * ppp).round().max(1.0) as u32, (rect.height() * ppp).round().max(1.0) as u32);
        // Level of detail: bodies off the screen are not drawn, bodies drawn small are drawn
        // from their far meshes.
        let levels = self.body_detail(f64::from(w), f64::from(hgt));
        let mut colors = self.colors();
        // While a part is edited in place, the rest of the assembly is drawn after it, dimmed.
        let dim = BodyColors { face: srgb(CONTEXT), edge: srgb(BODY_DIM), ..Default::default() };
        colors.extend(self.context_meshes().iter().map(|_| dim.clone()));
        let mut keys = self.body_keys(&colors);
        // (Borrowed field by field, so the view can be updated while it is in use.)
        let context: Vec<Placed> = self
            .asm
            .as_ref()
            .and_then(|a| a.editing.as_ref())
            .map(|e| e.context.iter().map(|(_, m, at)| Placed::new(m, Some(at))).collect())
            .unwrap_or_default();
        // The mesh each body is drawn from, with where it stands; and the bodies that are
        // drawn at all. (The meshes are their parts' own: nothing is copied for a component.)
        let meshes: Vec<Placed> =
            self.scene.bodies.iter().zip(&levels).map(|(b, level)| b.placed_at(*level != Detail::Near)).chain(context.iter().copied()).collect();
        for ((key, body), level) in keys.iter_mut().zip(&self.scene.bodies).zip(&levels) {
            if body.far.is_some() && *level != Detail::Near {
                *key ^= 0x5bd1_e995_9d2c_5681;
            }
        }
        let drawn: Vec<usize> = (0..meshes.len()).filter(|i| levels.get(*i) != Some(&Detail::Hidden)).collect();
        // Geometry (with base colours) and highlights are uploaded separately: hovering only
        // re-sends the few triangles of what is highlighted.
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for i in &drawn {
            keys.get(*i).hash(&mut h);
        }
        let base_key = h.finish();
        for i in &drawn {
            if let Some(c) = colors.get(*i).filter(|c| !c.faces.is_empty() || !c.edges.is_empty()) {
                (i, format!("{:?}{:?}", c.faces, c.edges)).hash(&mut h);
            }
        }
        let key = h.finish();
        let radius = self.scene_radius();
        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
        let style = self.shown_style();
        match render {
            Some(rs) => {
                let gpu = self.view.gpu.get_or_insert_with(|| Gpu { viewport: Viewport::new(&rs.device), texture: None });
                if self.view.uploaded != Some((base_key, key)) {
                    let bodies: Vec<Body> = drawn
                        .iter()
                        .filter_map(|i| {
                            let m = meshes.get(*i)?;
                            Some(Body::new(m.mesh, m.at, colors.get(*i)?))
                        })
                        .collect();
                    if self.view.uploaded.is_some_and(|u| u.0 == base_key) {
                        gpu.viewport.set_highlights(&rs.device, &bodies);
                    } else {
                        gpu.viewport.set_bodies(&rs.device, &bodies);
                    }
                    self.view.uploaded = Some((base_key, key));
                }
                gpu.viewport.set_visible(style.faces(), style.edges());
                if let Some((view, recreated)) = gpu.viewport.render(&rs.device, &rs.queue, &self.view.camera, w, hgt, radius) {
                    let mut r = rs.renderer.write();
                    match gpu.texture {
                        Some(id) if recreated => r.update_egui_texture_from_wgpu_texture(&rs.device, view, egui_wgpu::wgpu::FilterMode::Linear, id),
                        Some(_) => {}
                        None => gpu.texture = Some(r.register_native_texture(&rs.device, view, egui_wgpu::wgpu::FilterMode::Linear)),
                    }
                }
                if let Some(id) = gpu.texture {
                    ui.painter().image(id, rect, uv, Color32::WHITE);
                }
            }
            None if !self.scene.bodies.is_empty() => {
                // Software fallback (no wgpu): half resolution, redrawn only when something changed.
                let (sw, sh) = ((w / 2).max(1), (hgt / 2).max(1));
                let mut kh = std::collections::hash_map::DefaultHasher::new();
                key.hash(&mut kh);
                (sw, sh).hash(&mut kh);
                self.shown_style().hash(&mut kh);
                format!("{:?}", self.view.camera).hash(&mut kh);
                let skey = kh.finish();
                if self.view.soft.as_ref().is_none_or(|(_, k)| *k != skey) {
                    let to8 = |c: Color32| [c.r(), c.g(), c.b(), 255];
                    let face_colors: Vec<_> = self
                        .highlights()
                        .into_iter()
                        .filter_map(|(p, c)| match p {
                            Pick::Face { body, face } => Some((body, face, to8(c))),
                            Pick::Edge { .. } => None,
                        })
                        // (The first colour listed for a face is the one used here.)
                        .chain(self.thread_faces().into_iter().map(|(body, face)| (body, face, to8(self.body_palette(body).2))))
                        .collect();
                    let style = Style {
                        body: to8(BODY),
                        body_colors: (0..self.scene.bodies.len()).map(|bi| (bi, to8(self.body_palette(bi).0))).collect(),
                        // (One edge colour here: the first body's.)
                        edge: to8(self.body_palette(0).1),
                        face_colors,
                        faces: self.shown_style().faces(),
                        edges: self.shown_style().edges(),
                        ..Style::default()
                    };
                    let img = raster::render(&meshes, &self.view.camera, sw, sh, &style);
                    let color = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.rgba);
                    let tex = ui.ctx().load_texture("tenon-viewport", color, egui::TextureOptions::LINEAR);
                    self.view.soft = Some((tex, skey));
                }
                if let Some((tex, _)) = &self.view.soft {
                    ui.painter().image(tex.id(), rect, uv, Color32::WHITE);
                }
            }
            None => {}
        }
    }

    /// Hints, the failure banner (its rectangle is returned) and the "Regenerating" note.
    fn messages(&self, ui: &Ui, rect: Rect, t: &Tokens) -> Option<Rect> {
        let p = ui.painter();
        if self.in_assembly() {
            if self.asm.as_ref().is_some_and(|a| a.session.assembly().components.is_empty()) {
                p.text(
                    rect.center() - vec2(0.0, 12.0),
                    Align2::CENTER_CENTER,
                    "Place a part file to start (Assemble > Place).",
                    theme::heading(),
                    t.viewport_text,
                );
                p.text(
                    rect.center() + vec2(0.0, 12.0),
                    Align2::CENTER_CENTER,
                    "The first component is grounded at the origin; constrain the others to it.",
                    theme::small(),
                    t.text_dim,
                );
            }
        } else if self.document().features().is_empty() && matches!(self.mode, Mode::Model) && !self.pick_plane && self.panel.is_none() {
            // (Not over the planes while one is being picked, nor over a solid being set up.)
            p.text(
                rect.center() - vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                "Start 2D Sketch (S) on the 3D Model tab.",
                theme::heading(),
                t.viewport_text,
            );
            p.text(
                rect.center() + vec2(0.0, 12.0),
                Align2::CENTER_CENTER,
                "Pick a plane, draw a closed profile, then Extrude.",
                theme::small(),
                t.text_dim,
            );
        }
        let banner = if let Some(n) = &self.regen_note {
            Some((format!("Regeneration failed: {n}"), t.history_marker))
        } else {
            self.scene.status.iter().find_map(|(f, s)| match s {
                tenon_model::FeatureStatus::Error { message } => Some((format!("{}: {message}", self.feature_name(*f)), t.history_marker)),
                _ => None,
            })
        };
        let shown = banner.map(|(text, color)| {
            // Wrapped to the viewport, clear of the view cube and with room for the Repair button
            // beside it: the messages say what to try, and are long.
            let room = (rect.width() - 130.0 - if self.chrome.show_cube { 170.0 } else { 0.0 }).max(200.0);
            let galley = p.layout(text, theme::body(), color, room);
            let r = Rect::from_min_size(pos2(rect.left() + 12.0, rect.top() + 10.0), galley.size() + vec2(16.0, 10.0));
            p.rect_filled(r, 4.0, t.panel.gamma_multiply(0.92));
            p.galley(r.min + vec2(8.0, 5.0), galley, color);
            r
        });
        if self.waiting {
            p.text(pos2(rect.right() - 14.0, rect.bottom() - 12.0), Align2::RIGHT_BOTTOM, "Regenerating...", theme::small(), t.text_dim);
        }
        shown
    }

    /// A camera with the current orientation for the small widgets (cube, triad).
    fn widget_camera(&self) -> Camera {
        Camera { target: Vec3::ZERO, distance: 10.0, projection: Projection::Orthographic, fov_y: 0.6, ..self.view.camera }
    }

    fn triad(&self, ui: &Ui, origin: Pos2, t: &Tokens) {
        let c = self.widget_camera();
        for (axis, color, label) in [(Vec3::X, t.axis_x, "X"), (Vec3::Y, t.axis_y, "Y"), (Vec3::Z, t.axis_z, "Z")] {
            let (r, u) = (c.right(), c.up());
            let end = origin + vec2((axis.dot(r) * 28.0) as f32, (-axis.dot(u) * 28.0) as f32);
            ui.painter().line_segment([origin, end], Stroke::new(2.0, color));
            ui.painter().text(origin + (end - origin) * 1.3, Align2::CENTER_CENTER, label, theme::small(), color);
        }
    }

    fn nav_bar(&mut self, ui: &Ui, viewport: Rect, t: &Tokens) {
        let size = 28.0;
        let h = NAV_BAR.len() as f32 * (size + 2.0) + 8.0;
        let bar = Rect::from_min_size(pos2(viewport.right() - size - 14.0, viewport.center().y - h / 2.0), vec2(size + 8.0, h));
        ui.painter().rect_filled(bar, 6.0, t.panel.gamma_multiply(0.85));
        let mut clicked = None;
        for (i, cmd) in NAV_BAR.iter().enumerate() {
            let br = Rect::from_min_size(pos2(bar.left() + 4.0, bar.top() + 4.0 + i as f32 * (size + 2.0)), vec2(size, size));
            let active = matches!((cmd.id, self.view.nav), ("view.orbit", Nav::Orbit) | ("view.pan", Nav::Pan) | ("view.zoom", Nav::Zoom));
            if icon_button(ui, br, cmd, active, t) {
                clicked = Some(cmd.id);
            }
        }
        if let Some(id) = clicked {
            self.command(id);
        }
    }
}

pub(crate) fn inside(poly: &[Pos2], p: Pos2) -> bool {
    let n = poly.len();
    let mut sign = 0.0f32;
    for i in 0..n {
        let (a, b) = (poly[i], poly[(i + 1) % n]);
        let c = (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
        if c != 0.0 {
            if sign != 0.0 && c.signum() != sign {
                return false;
            }
            sign = c.signum();
        }
    }
    true
}
