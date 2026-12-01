//! Picking for the features that act on an existing body (Fillet, Chamfer, Shell): while one of
//! their panels is open, clicks in the viewport add or remove edges and faces, and the panel's
//! references are highlighted on the part.

use egui::{Pos2, Rect, Stroke, vec2};
use tenon_kernel::SurfaceKind;
use tenon_model::{AxisSel, DirectionRef, EdgeRef, FaceRef, FeatureId, FeatureKind, Fingerprint, PlaneRef, Scene};
use tenon_render::pick::{pick_edge_in, pick_face_in};
use tenon_sketch::EntityId;

use crate::panels::{ChamferMethod, CopyKind, Panel, Slot};
use crate::theme::Tokens;
use crate::viewport::Pick;
use crate::work::{Reference, WorkSlot};
use crate::workbench::Workbench;

/// The edge of the scene a reference means: between the same two named faces, nearest by
/// geometry.
pub(crate) fn find_edge(scene: &Scene, r: &EdgeRef) -> Option<(usize, u32)> {
    let mut best: Option<(f64, usize, u32)> = None;
    for (bi, b) in scene.bodies.iter().enumerate() {
        for (ei, (names, fp)) in b.edges.iter().enumerate() {
            if *names != Some(r.faces) {
                continue;
            }
            let d = fp.distance(&r.fingerprint);
            if best.is_none_or(|x| d < x.0) {
                best = Some((d, bi, u32::try_from(ei).ok()?));
            }
        }
    }
    best.map(|(_, b, e)| (b, e))
}

/// The face of the scene a reference means: the same name, nearest by geometry.
pub(crate) fn find_face(scene: &Scene, r: &FaceRef) -> Option<(usize, u32)> {
    let mut best: Option<(f64, usize, u32)> = None;
    for (bi, b) in scene.bodies.iter().enumerate() {
        for (fi, (name, info)) in b.faces.iter().enumerate() {
            if *name != Some(r.origin) {
                continue;
            }
            let d = Fingerprint::of(info).distance(&r.fingerprint);
            if best.is_none_or(|x| d < x.0) {
                best = Some((d, bi, u32::try_from(fi).ok()?));
            }
        }
    }
    best.map(|(_, b, f)| (b, f))
}

/// What clicks pick while a panel is open.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Wants {
    pub edges: bool,
    pub faces: bool,
}

impl Workbench {
    /// What the open panel picks in the viewport, if it picks anything.
    pub(crate) fn panel_wants(&self) -> Option<Wants> {
        match &self.panel {
            // (A face fillet picks faces.)
            Some(Panel::Fillet(p)) if p.faces.is_some() => Some(Wants { edges: false, faces: true }),
            Some(Panel::Fillet(_) | Panel::Flange(_) | Panel::Hem(_) | Panel::CornerSeam(_) | Panel::Bend(_) | Panel::ContourFlange(_)) => {
                Some(Wants { edges: true, faces: false })
            }
            Some(Panel::Chamfer(p)) => Some(Wants { edges: true, faces: p.method != ChamferMethod::Distance }),
            Some(Panel::Shell(_) | Panel::Draft(_) | Panel::Split(_) | Panel::Combine(_) | Panel::Thread(_) | Panel::Keep(_)) => {
                Some(Wants { edges: false, faces: true })
            }
            Some(Panel::Unfold(_) | Panel::Refold(_)) => Some(Wants { edges: false, faces: true }),
            // A support is on faces. A fixed one may be on edges in their place: it is on
            // whichever was clicked first, until that is cleared.
            Some(Panel::Support(s)) => {
                Some(Wants { edges: s.kind == tenon_model::study::SupportKind::Fixed && s.faces.is_empty(), faces: s.edges.is_empty() })
            }
            // A load: its direction, from a straight edge or a flat face, while that selector is
            // the active one; else its faces (the part's weight and its turning have none). A
            // force may be along edges in their place.
            Some(Panel::Load(_)) if self.picking_direction() || self.picking_load_point() => Some(Wants { edges: true, faces: true }),
            Some(Panel::Load(l)) => {
                Some(Wants { edges: l.what == crate::analysis::What::Force && l.faces.is_empty(), faces: l.what.on_faces() && l.edges.is_empty() })
            }
            Some(Panel::Pattern(p)) => Some(match p.slot {
                Slot::Features | Slot::Plane => Wants { edges: false, faces: true },
                Slot::Dir1 | Slot::Dir2 => Wants { edges: true, faces: false },
                Slot::Axis => Wants { edges: true, faces: true },
            }),
            Some(Panel::Work(w)) => Some(match w.slot {
                WorkSlot::A | WorkSlot::B => Wants { edges: false, faces: true },
                WorkSlot::Axis => Wants { edges: true, faces: true },
                WorkSlot::Edge | WorkSlot::P1 | WorkSlot::P2 | WorkSlot::P3 => Wants { edges: true, faces: false },
                WorkSlot::Base => Wants { edges: false, faces: false },
                // (A curve of a 3D sketch is picked before anything of the part is looked at.)
                WorkSlot::Curve => Wants { edges: false, faces: false },
            }),
            _ => None,
        }
    }

    /// The feature a pattern copies when this face is clicked: the one that made it, if it adds
    /// or removes material and comes before the pattern.
    fn copyable_feature(&self, body: usize, face: u32) -> Option<FeatureId> {
        let id = self.scene.bodies.get(body)?.faces.get(face as usize)?.0?.feature();
        let f = self.document().feature(id)?;
        let before = match &self.panel {
            Some(Panel::Pattern(p)) => p.editing.is_none_or(|e| self.document().index_of(id) < self.document().index_of(e)),
            _ => true,
        };
        (f.kind.has_tool() && before).then_some(id)
    }

    /// Adds or removes a feature of the pattern being set up (a click on it in the browser).
    pub(crate) fn toggle_pattern_feature(&mut self, id: FeatureId) {
        let Some(Panel::Pattern(p)) = &self.panel else { return };
        let ok = self.document().feature(id).is_some_and(|f| f.kind.has_tool())
            && p.editing.is_none_or(|e| self.document().index_of(id) < self.document().index_of(e));
        if !ok {
            let name = self.feature_name(id);
            self.set_error(format!("{name} cannot be copied: a pattern or mirror copies an earlier Extrude, Revolve, Hole, Rib, Sweep, Coil, Loft, Face or pattern, and not this"));
            return;
        }
        if let Some(Panel::Pattern(p)) = &mut self.panel {
            p.slot = Slot::Features;
            if let Some(i) = p.features.iter().position(|f| *f == id) {
                p.features.remove(i);
            } else {
                p.features.push(id);
            }
        }
    }

    /// The open panel's references, as picks on the shown part.
    pub(crate) fn panel_picks(&self) -> Vec<Pick> {
        let edges = |refs: &[EdgeRef]| -> Vec<Pick> {
            refs.iter().filter_map(|r| find_edge(&self.scene, r)).map(|(body, edge)| Pick::Edge { body, edge }).collect()
        };
        let face = |r: &FaceRef| find_face(&self.scene, r).map(|(body, face)| Pick::Face { body, face });
        match &self.panel {
            Some(Panel::Fillet(p)) => match &p.faces {
                Some(sets) => sets.iter().flatten().filter_map(face).collect(),
                None => edges(&p.edges),
            },
            Some(Panel::Flange(p)) => edges(&p.edges),
            Some(Panel::Hem(p)) => edges(&p.edges),
            Some(Panel::CornerSeam(p)) => edges(&p.edges),
            Some(Panel::Bend(p)) => edges(&p.edges),
            Some(Panel::ContourFlange(p)) => edges(&p.edges),
            Some(Panel::Rip(p)) => {
                let mut v: Vec<Pick> = p.face.as_ref().and_then(face).into_iter().collect();
                if let Some(along) = &p.along {
                    v.extend(edges(std::slice::from_ref(along)));
                }
                v
            }
            Some(Panel::Unfold(p)) => p.face.iter().chain(&p.bends).filter_map(face).collect(),
            Some(Panel::Refold(p)) => p.bends.iter().filter_map(face).collect(),
            Some(Panel::Chamfer(p)) => {
                let mut v = edges(&p.edges);
                v.extend(p.reference.as_ref().and_then(face));
                v
            }
            Some(Panel::Shell(p)) => p.faces.iter().filter_map(face).collect(),
            Some(Panel::Keep(p)) => p.faces.iter().filter_map(face).collect(),
            Some(Panel::Support(p)) => p.faces.iter().filter_map(face).chain(edges(&p.edges)).collect(),
            Some(Panel::Load(p)) => p.faces.iter().filter_map(face).chain(edges(&p.edges)).collect(),
            Some(Panel::Draft(_) | Panel::Split(_) | Panel::Combine(_) | Panel::Thread(_)) => self.bodies_picks(),
            Some(Panel::Emboss(_)) => self.wrap_picks(),
            Some(Panel::Derive(d)) => match &d.mirror {
                Some(PlaneRef::Face(f)) if d.mirrored => face(f).into_iter().collect(),
                _ => Vec::new(),
            },
            Some(Panel::Measure(m)) => m.a.into_iter().chain(m.b).collect(),
            Some(Panel::Pattern(p)) => {
                // The faces of the features being copied, and the picked direction, axis or plane.
                let mut v: Vec<Pick> = Vec::new();
                for (bi, b) in self.scene.bodies.iter().enumerate() {
                    for (fi, (name, _)) in b.faces.iter().enumerate() {
                        if name.is_some_and(|n| p.features.contains(&n.feature()))
                            && let Ok(face) = u32::try_from(fi)
                        {
                            v.push(Pick::Face { body: bi, face });
                        }
                    }
                }
                let refs: Vec<Pick> = match p.kind {
                    CopyKind::Rect => [Some(&p.dir1), p.dir2.as_ref()]
                        .into_iter()
                        .flatten()
                        .filter_map(|d| match d {
                            DirectionRef::Edge(e) => find_edge(&self.scene, e).map(|(body, edge)| Pick::Edge { body, edge }),
                            DirectionRef::Origin(_) | DirectionRef::Work(_) | DirectionRef::Ucs { .. } => None,
                        })
                        .collect(),
                    CopyKind::Circular => match &p.axis {
                        AxisSel::Edge(e) => edges(std::slice::from_ref(e)),
                        AxisSel::Face(f) => face(f).into_iter().collect(),
                        AxisSel::Origin(_) | AxisSel::Work(_) | AxisSel::Ucs { .. } | AxisSel::Sketch3dLine { .. } => Vec::new(),
                    },
                    CopyKind::Mirror => match &p.plane {
                        PlaneRef::Face(f) => face(f).into_iter().collect(),
                        PlaneRef::Origin(_) | PlaneRef::Work(_) | PlaneRef::Ucs { .. } => Vec::new(),
                    },
                };
                v.extend(refs);
                v
            }
            _ => Vec::new(),
        }
    }

    fn edge_ref_of(&self, body: usize, edge: u32) -> Option<EdgeRef> {
        self.scene.bodies.get(body)?.edge_ref(edge)
    }

    /// The open panel takes a face or plane to go as far as: Extrude To, or a Hole's To.
    pub(crate) fn picking_to(&self) -> bool {
        match &self.panel {
            Some(Panel::Extrude(e)) => matches!(e.extent, crate::panels::ExtentChoice::To | crate::panels::ExtentChoice::Between),
            Some(Panel::Hole(h)) => h.to_plane,
            Some(Panel::Revolve(r)) => !r.full && r.term == crate::panels::RevTerm::To,
            // (Derive: the plane it is mirrored in.)
            Some(Panel::Derive(d)) => d.mirrored,
            _ => false,
        }
    }

    /// Puts the face or plane a feature goes as far as into the open panel.
    pub(crate) fn set_to_plane(&mut self, plane: PlaneRef) -> bool {
        match &mut self.panel {
            Some(Panel::Extrude(e)) if e.extent == crate::panels::ExtentChoice::To => e.to = Some(plane),
            // (Between: the start, then the end; a row clicked chooses which comes next.)
            Some(Panel::Extrude(e)) if e.extent == crate::panels::ExtentChoice::Between => {
                if e.pick_from || e.from.is_none() {
                    e.from = Some(plane);
                    e.pick_from = false;
                } else {
                    e.to = Some(plane);
                }
            }
            Some(Panel::Hole(h)) if h.to_plane => h.to = Some(plane),
            Some(Panel::Revolve(r)) if !r.full && r.term == crate::panels::RevTerm::To => r.to = Some(plane),
            Some(Panel::Derive(d)) if d.mirrored => d.mirror = Some(plane),
            _ => return false,
        }
        true
    }

    /// The work plane or plane of a UCS the sketch of the open panel lies on, if it lies on one.
    fn panel_sketch_plane(&self) -> Option<PlaneRef> {
        let sketch = match &self.panel {
            Some(Panel::Extrude(p)) => p.sketch,
            Some(Panel::Revolve(p)) => p.sketch,
            Some(Panel::Hole(p)) => p.sketch,
            _ => return None,
        };
        match &self.document().feature(sketch)?.kind {
            FeatureKind::Sketch { plane: plane @ (PlaneRef::Work(_) | PlaneRef::Ucs { .. }), .. } => Some(plane.clone()),
            _ => None,
        }
    }

    /// A work plane, or a flat face of the part, under the pointer while the open panel picks
    /// what it goes as far as: lit, and picked by a click. Returns whether there is one.
    fn pick_end_plane(&mut self, resp: &egui::Response, rect: Rect) -> bool {
        // (The plane its own sketch lies on is no end for it: what is seen through that is.)
        let own = self.panel_sketch_plane();
        let on_own = resp.hover_pos().and_then(|pos| self.ucs_at(pos, rect, true, false, false)).is_some_and(
            |r| matches!((r, &own), (Reference::UcsPlane(f, p), Some(PlaneRef::Ucs { feature, plane })) if f == *feature && p == *plane),
        );
        if on_own {
            self.view.ucs_hover = None;
        } else if self.pick_ucs_part(resp, rect, true, false, false) {
            return true;
        }
        if let Some(pos) = resp.hover_pos()
            && let Some((id, _)) = self.work_at(pos, rect, true, false).filter(|(id, _)| own != Some(PlaneRef::Work(*id)))
        {
            self.view.hover = None;
            self.view.work_hover = Some(id);
            if resp.clicked() {
                self.pick_reference(Reference::Work(id));
            }
            return true;
        }
        let (meshes, tree) = (self.scene.placed(), self.body_tree());
        let flat = resp.hover_pos().and_then(|p| {
            let (x, y, w, h) = (f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
            let (o, d) = self.view.camera.ray(x, y, w, h);
            let f = pick_face_in(tree.as_deref(), &meshes, o, d)?;
            let planar = self
                .scene
                .bodies
                .get(f.body)
                .and_then(|b| b.faces.get(f.face as usize))
                .is_some_and(|x| matches!(x.1.surface, SurfaceKind::Plane { .. }));
            planar
                .then_some(Pick::Face { body: f.body, face: f.face })
                .filter(|p| matches!(p, Pick::Face { body, face } if self.face_ref_of(*body, *face).is_some()))
        });
        self.view.hover = flat;
        let Some(Pick::Face { body, face }) = flat else { return false };
        if resp.clicked()
            && let Some(r) = self.face_ref_of(body, face)
        {
            self.set_to_plane(PlaneRef::Face(r));
        }
        true
    }

    pub(crate) fn face_ref_of(&self, body: usize, face: u32) -> Option<FaceRef> {
        let (name, info) = self.scene.bodies.get(body)?.faces.get(face as usize)?;
        Some(FaceRef { origin: (*name)?, fingerprint: Fingerprint::of(info) })
    }

    /// Whether feature `made` comes before the one a panel is setting up: `editing`, or one that is
    /// not in the part yet (a preview's faces of it have no feature to find).
    pub(crate) fn made_before(&self, made: FeatureId, editing: Option<FeatureId>) -> bool {
        let doc = self.document();
        match (doc.index_of(made), editing.and_then(|id| doc.index_of(id))) {
            (Some(made), Some(editing)) => made < editing,
            (Some(_), None) => true,
            (None, _) => false,
        }
    }

    /// True if the pick can go into the open panel.
    fn referable(&self, p: Pick, wants: Wants) -> bool {
        let surface = |body: usize, face: u32| self.scene.bodies.get(body).and_then(|b| b.faces.get(face as usize)).map(|f| &f.1.surface);
        match (p, &self.panel) {
            (Pick::Face { body, face }, Some(Panel::Pattern(pp))) if wants.faces => match pp.slot {
                Slot::Features => self.copyable_feature(body, face).is_some(),
                Slot::Plane => self.face_ref_of(body, face).is_some() && matches!(surface(body, face), Some(SurfaceKind::Plane { .. })),
                Slot::Axis => {
                    self.face_ref_of(body, face).is_some()
                        && matches!(surface(body, face), Some(SurfaceKind::Cylinder { .. } | SurfaceKind::Cone { .. }))
                }
                Slot::Dir1 | Slot::Dir2 => false,
            },
            (Pick::Face { body, face }, Some(Panel::Work(w))) if wants.faces => {
                self.face_ref_of(body, face).is_some()
                    && match w.slot {
                        WorkSlot::A | WorkSlot::B => matches!(surface(body, face), Some(SurfaceKind::Plane { .. })),
                        WorkSlot::Axis => matches!(surface(body, face), Some(SurfaceKind::Cylinder { .. } | SurfaceKind::Cone { .. })),
                        WorkSlot::Edge | WorkSlot::P1 | WorkSlot::P2 | WorkSlot::P3 | WorkSlot::Base | WorkSlot::Curve => false,
                    }
            }
            (Pick::Face { body, face }, Some(Panel::Draft(_) | Panel::Split(_) | Panel::Combine(_) | Panel::Thread(_))) => {
                self.bodies_referable(body, face)
            }
            // A flat face stays where it is, a round one is a bend to lay flat: of the sheet before
            // this unfold, not the strip the preview shows it making.
            (Pick::Face { body, face }, Some(Panel::Unfold(u))) => {
                self.face_ref_of(body, face).is_some_and(|f| self.made_before(f.origin.feature(), u.editing))
                    && matches!(surface(body, face), Some(SurfaceKind::Plane { .. } | SurfaceKind::Cylinder { .. }))
            }
            // A face of a strip the unfold made.
            (Pick::Face { body, face }, Some(Panel::Refold(r))) => self.face_ref_of(body, face).is_some_and(|f| f.origin.feature() == r.unfold),
            // A direction is read off the edge or face as it is: it needs no name.
            (pick, Some(Panel::Load(_))) if self.picking_direction() => self.direction_of(pick).is_some(),
            // A point is the middle of the face or edge clicked.
            (pick, Some(Panel::Load(_))) if self.picking_load_point() => self.axis_point_of(pick).is_some(),
            // A support takes the faces its kind can hold: a pin round ones, a sliding one
            // flat or round ones.
            (Pick::Face { body, face }, Some(Panel::Support(s))) => {
                wants.faces && self.face_ref_of(body, face).is_some_and(|r| s.kind.takes(&r.fingerprint.surface).is_ok())
            }
            // A load, the faces it can be on: a bearing load round ones.
            (Pick::Face { body, face }, Some(Panel::Load(l))) => {
                wants.faces && self.face_ref_of(body, face).is_some_and(|r| l.shown().takes(&r.fingerprint.surface).is_ok())
            }
            (Pick::Edge { body, edge }, _) => wants.edges && self.edge_ref_of(body, edge).is_some(),
            (Pick::Face { body, face }, _) => wants.faces && self.face_ref_of(body, face).is_some(),
        }
    }

    /// Adds a pick to the panel, or removes it when it is there already (`toggle`). Returns
    /// false when the panel does not take it.
    pub(crate) fn pick_into_panel(&mut self, p: Pick, toggle: bool) -> bool {
        if matches!(self.panel, Some(Panel::Work(_))) {
            return self.work_pick(p);
        }
        if self.picking_direction() {
            let through = self.axis_point_of(p);
            return self.direction_of(p).is_some_and(|d| self.set_load_direction(d, through));
        }
        if self.picking_load_point() {
            let at = match p {
                Pick::Face { body, face } => self.scene.bodies.get(body).and_then(|b| b.faces.get(face as usize)).map(|f| f.1.centroid),
                Pick::Edge { .. } => self.axis_point_of(p),
            };
            return at.is_some_and(|at| self.set_load_point(at));
        }
        if matches!(self.panel, Some(Panel::Draft(_) | Panel::Split(_) | Panel::Combine(_) | Panel::Thread(_))) {
            return self.bodies_pick(p, toggle);
        }
        if let Some(Panel::Pattern(pp)) = &self.panel {
            let slot = pp.slot;
            match (slot, p) {
                (Slot::Features, Pick::Face { body, face }) => {
                    let Some(id) = self.copyable_feature(body, face) else { return false };
                    if let Some(Panel::Pattern(pp)) = &mut self.panel {
                        match pp.features.iter().position(|f| *f == id) {
                            Some(i) if toggle => {
                                pp.features.remove(i);
                            }
                            Some(_) => {}
                            None => pp.features.push(id),
                        }
                    }
                }
                (Slot::Dir1 | Slot::Dir2 | Slot::Axis, Pick::Edge { body, edge }) => {
                    let Some(r) = self.edge_ref_of(body, edge) else { return false };
                    if let Some(Panel::Pattern(pp)) = &mut self.panel {
                        match slot {
                            Slot::Dir1 => pp.dir1 = DirectionRef::Edge(r),
                            Slot::Dir2 => {
                                pp.dir2 = Some(DirectionRef::Edge(r));
                                if pp.count2 < 2.0 {
                                    pp.count2 = 2.0;
                                }
                            }
                            _ => pp.axis = AxisSel::Edge(r),
                        }
                    }
                }
                (Slot::Axis | Slot::Plane, Pick::Face { body, face }) => {
                    let Some(r) = self.face_ref_of(body, face) else { return false };
                    if let Some(Panel::Pattern(pp)) = &mut self.panel {
                        if slot == Slot::Axis {
                            pp.axis = AxisSel::Face(r);
                        } else {
                            pp.plane = PlaneRef::Face(r);
                        }
                    }
                }
                _ => return false,
            }
            return true;
        }
        let present = self.panel_picks().contains(&p);
        let scene = &self.scene;
        let (eref, fref) = match p {
            Pick::Edge { body, edge } => (self.edge_ref_of(body, edge), None),
            Pick::Face { body, face } => (None, self.face_ref_of(body, face)),
        };
        // What the edge is, for the panels that take it differently: a sharp edge between two
        // faces of the sheet, or not.
        let thickness = self.document().sheet_sizes().ok().map(|s| s.thickness);
        let sharp = matches!((p, thickness), (Pick::Edge { body, edge }, Some(t)) if scene.bodies.get(body).is_some_and(|b| tenon_model::sheet::sharp_edge(b, edge, t)));
        let mut refused: Option<&str> = None;
        let same_edge = |r: &EdgeRef| matches!(p, Pick::Edge { body, edge } if find_edge(scene, r) == Some((body, edge)));
        let same_face = |r: &FaceRef| matches!(p, Pick::Face { body, face } if find_face(scene, r) == Some((body, face)));
        match (&mut self.panel, eref, fref) {
            (Some(Panel::Fillet(f)), None, Some(r)) if f.faces.is_some() => {
                let set = f.set.min(1);
                if let Some(sets) = &mut f.faces {
                    // (A face already in the other set is taken out of it first.)
                    let other = &mut sets[1 - set];
                    let was_other = other.iter().any(&same_face);
                    other.retain(|x| !same_face(x));
                    edit_list(&mut sets[set], r, present && !was_other, toggle, same_face);
                    // The first face of the first set hands on to the second set.
                    if set == 0 && sets[0].len() == 1 && sets[1].is_empty() && !present {
                        f.set = 1;
                    }
                }
            }
            (Some(Panel::Fillet(f)), Some(r), _) => edit_list(&mut f.edges, r, present, toggle, same_edge),
            (Some(Panel::Flange(f)), Some(r), _) => edit_list(&mut f.edges, r, present, toggle, same_edge),
            (Some(Panel::Hem(f)), Some(r), _) => edit_list(&mut f.edges, r, present, toggle, same_edge),
            (Some(Panel::ContourFlange(f)), Some(r), _) => edit_list(&mut f.edges, r, present, toggle, same_edge),
            (Some(Panel::Bend(f)), Some(r), _) => {
                // The first edge says which bend it is: on sharp edges, as many as are picked, or
                // between an edge of each of two faces (a third takes the place of the second).
                if f.edges.is_empty() && f.editing.is_none() {
                    f.sharp = sharp;
                }
                if f.sharp != sharp && !present {
                    refused = Some(if f.sharp {
                        "Bend: this bend is on sharp edges, and that edge is not one (it is on the rim of the sheet). Clear the edges to bend between two faces."
                    } else {
                        "Bend: this bend joins an edge of each of two faces, and that edge is a sharp edge between two. Clear the edges to bend sharp edges."
                    });
                } else {
                    edit_list(&mut f.edges, r, present, toggle, same_edge);
                    if !f.sharp && f.edges.len() > 2 {
                        f.edges.remove(1);
                    }
                }
            }
            (Some(Panel::CornerSeam(f)), Some(r), _) => {
                edit_list(&mut f.edges, r, present, toggle, same_edge);
                // Two edges make a corner to close: a third takes the place of the second. (A
                // rip opens as many corners as are picked.)
                if !f.rip && f.edges.len() > 2 {
                    f.edges.remove(1);
                }
            }
            (Some(Panel::Unfold(u)), None, Some(r)) => {
                if r.fingerprint.surface == "plane" {
                    // What stays where it is: one face.
                    u.face = if present && toggle { None } else { Some(r) };
                } else {
                    u.all = false;
                    edit_list(&mut u.bends, r, present, toggle, same_face);
                }
            }
            (Some(Panel::Refold(u)), None, Some(r)) => {
                u.all = false;
                edit_list(&mut u.bends, r, present, toggle, same_face);
            }
            (Some(Panel::Chamfer(c)), Some(r), _) => edit_list(&mut c.edges, r, present, toggle, same_edge),
            (Some(Panel::Chamfer(c)), None, Some(r)) if c.method != ChamferMethod::Distance => {
                if present && toggle {
                    c.reference = None;
                } else {
                    c.reference = Some(r);
                }
            }
            (Some(Panel::Shell(s)), None, Some(r)) => edit_list(&mut s.faces, r, present, toggle, same_face),
            (Some(Panel::Keep(p)), None, Some(r)) => edit_list(&mut p.faces, r, present, toggle, same_face),
            // (A support or a load is on faces or on edges, never on both.)
            (Some(Panel::Support(s)), None, Some(r)) if s.edges.is_empty() => edit_list(&mut s.faces, r, present, toggle, same_face),
            (Some(Panel::Support(s)), Some(r), _) if s.faces.is_empty() && s.kind == tenon_model::study::SupportKind::Fixed => {
                edit_list(&mut s.edges, r, present, toggle, same_edge);
            }
            (Some(Panel::Load(l)), None, Some(r)) if l.edges.is_empty() => edit_list(&mut l.faces, r, present, toggle, same_face),
            (Some(Panel::Load(l)), Some(r), _) if l.faces.is_empty() && l.what == crate::analysis::What::Force => {
                edit_list(&mut l.edges, r, present, toggle, same_edge);
            }
            _ => return false,
        }
        if let Some(why) = refused {
            self.set_error(why.to_string());
        }
        self.load_picked();
        true
    }

    /// Sketch points a hole can go at, with their screen positions.
    fn hole_point_marks(&self, rect: Rect) -> Vec<(EntityId, Pos2)> {
        let Some(Panel::Hole(p)) = &self.panel else { return Vec::new() };
        let (Some(sk), Some(frame)) = (self.document().sketch(p.sketch), self.sketch_frame(p.sketch)) else { return Vec::new() };
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        sk.entities()
            .filter(|(id, e)| !e.construction || p.points.contains(id))
            .filter_map(|(id, _)| {
                let at = frame.plane_point(sk.point(id)?);
                self.view.camera.project(at, w, h).map(|(x, y, _)| (id, rect.min + vec2(x as f32, y as f32)))
            })
            .collect()
    }

    /// The hole centre candidate under the pointer.
    fn hole_point_at(&self, pos: Option<Pos2>, rect: Rect) -> Option<EntityId> {
        let pos = pos?;
        self.hole_point_marks(rect)
            .into_iter()
            .map(|(id, at)| (id, at.distance(pos)))
            .filter(|(_, d)| *d <= 9.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(id, _)| id)
    }

    /// Measure: the shortest distance drawn between its nearest points, with its value.
    pub(crate) fn measure_overlay(&self, ui: &egui::Ui, rect: Rect, t: &Tokens) {
        let Some(Panel::Measure(m)) = &self.panel else { return };
        let Some(Ok(result)) = &m.result else { return };
        let (Some((a, b)), Some(d)) = (result.nearest, result.get("Distance")) else { return };
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        let screen = |q: tenon_geom::Vec3| self.view.camera.project(q, w, h).map(|(x, y, _)| rect.min + vec2(x as f32, y as f32));
        let (Some(sa), Some(sb)) = (screen(a), screen(b)) else { return };
        let p = ui.painter().with_clip_rect(rect);
        p.line_segment([sa, sb], Stroke::new(1.5, t.accent));
        p.circle_filled(sa, 3.0, t.accent);
        p.circle_filled(sb, 3.0, t.accent);
        let label = format!("{} mm", crate::properties::fmt_value(d));
        let at = sa + (sb - sa) * 0.5 + vec2(6.0, -6.0);
        let galley = p.layout_no_wrap(label, crate::theme::body(), t.text);
        p.rect_filled(Rect::from_min_size(at - vec2(3.0, 2.0), galley.size() + vec2(6.0, 4.0)), 3.0, t.panel.gamma_multiply(0.9));
        p.galley(at, galley, t.text);
    }

    /// A variable fillet: each picked edge's start and end marked with the radius there, so
    /// that it can be seen which end is which (DEC-122).
    pub(crate) fn fillet_overlay(&self, ui: &egui::Ui, rect: Rect, t: &Tokens) {
        let Some(Panel::Fillet(f)) = &self.panel else { return };
        if !f.variable || f.faces.is_some() {
            return;
        }
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        let screen = |q: tenon_geom::Vec3| self.view.camera.project(q, w, h).map(|(x, y, _)| rect.min + vec2(x as f32, y as f32));
        let p = ui.painter().with_clip_rect(rect);
        let value = crate::properties::fmt_value;
        for r in &f.edges {
            let Some((b, e)) = find_edge(&self.scene, r) else { continue };
            let Some([start, end]) = self.scene.bodies.get(b).and_then(|b| b.ends.get(e as usize)).copied() else { continue };
            for (q, label) in [(start, format!("Start {} mm", value(f.radius))), (end, format!("End {} mm", value(f.end_radius)))] {
                let Some(at) = screen(q) else { continue };
                p.circle_filled(at, 3.5, t.accent);
                let galley = p.layout_no_wrap(label, crate::theme::small(), t.text);
                let corner = at + vec2(7.0, -7.0 - galley.size().y);
                p.rect_filled(Rect::from_min_size(corner - vec2(3.0, 2.0), galley.size() + vec2(6.0, 4.0)), 3.0, t.panel.gamma_multiply(0.9));
                p.galley(corner, galley, t.text);
            }
        }
    }

    /// Where the centres clicked on a face are on the screen.
    fn hole_face_marks(&self, rect: Rect) -> Vec<Pos2> {
        let Some(Panel::Hole(p)) = &self.panel else { return Vec::new() };
        let Some((_, frame)) = &p.face else { return Vec::new() };
        let (w, h) = (f64::from(rect.width()), f64::from(rect.height()));
        p.face_points
            .iter()
            .filter_map(|v| self.view.camera.project(frame.plane_point(*v), w, h))
            .map(|(x, y, _)| rect.min + vec2(x as f32, y as f32))
            .collect()
    }

    /// A click on a flat face while a Hole is placed by clicks: a centre there, on the first face
    /// clicked; one on a centre already there takes it away.
    fn hole_face_pick(&mut self, resp: &egui::Response, rect: Rect) {
        let Some(pos) = resp.hover_pos().or_else(|| resp.interact_pointer_pos()) else { return };
        let near = self.hole_face_marks(rect).iter().position(|m| m.distance(pos) <= 9.0);
        let (x, y, w, h) = (f64::from(pos.x - rect.left()), f64::from(pos.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
        let (o, d) = self.view.camera.ray(x, y, w, h);
        let hit = {
            let (meshes, tree) = (self.scene.placed(), self.body_tree());
            pick_face_in(tree.as_deref(), &meshes, o, d)
        };
        let flat = hit.as_ref().and_then(|f| {
            let info = &self.scene.bodies.get(f.body)?.faces.get(f.face as usize)?.1;
            let frame = matches!(info.surface, SurfaceKind::Plane { .. }).then(|| tenon_model::frame_on_face(&info.surface)).flatten()?;
            Some((self.face_ref_of(f.body, f.face)?, frame, f.point))
        });
        self.view.hover = if near.is_none() { hit.map(|f| Pick::Face { body: f.body, face: f.face }).filter(|_| flat.is_some()) } else { None };
        if !resp.clicked() {
            return;
        }
        if let Some(i) = near {
            if let Some(Panel::Hole(p)) = &mut self.panel {
                p.face_points.remove(i);
            }
            return;
        }
        let Some((face, frame, point)) = flat else {
            self.set_error("Click a flat face of the part where the hole goes.");
            return;
        };
        let Some(Panel::Hole(p)) = &mut self.panel else { return };
        match &p.face {
            Some((f, _)) if f.origin != face.origin => {
                self.set_error("These holes go on the face clicked first: OK them, then start another Hole for this face.");
                return;
            }
            Some(_) => {}
            None => p.face = Some((face, frame)),
        }
        let at = frame.to_local(point);
        // (To a hundredth of a millimetre: where the pointer happened to be.)
        let tidy = |v: f64| (v * 100.0).round() / 100.0;
        p.face_points.push(tenon_geom::Vec2::new(tidy(at.x), tidy(at.y)));
        let n = p.face_points.len();
        self.set_status(format!(
            "{n} hole{} on the face. Click for more; edit its sketch afterwards to dimension them.",
            if n == 1 { "" } else { "s" }
        ));
    }

    /// The hole panel's centre points on the part: picked ones filled, the others hollow.
    pub(crate) fn hole_markers(&self, ui: &egui::Ui, rect: Rect, t: &Tokens) {
        let Some(Panel::Hole(p)) = &self.panel else { return };
        let hover = self.hole_point_at(ui.input(|i| i.pointer.hover_pos()).filter(|q| rect.contains(*q)), rect);
        let painter = ui.painter().with_clip_rect(rect);
        for at in self.hole_face_marks(rect) {
            painter.circle_filled(at, 4.5, t.accent);
            painter.line_segment([at - vec2(8.0, 0.0), at + vec2(8.0, 0.0)], Stroke::new(1.0, t.accent));
            painter.line_segment([at - vec2(0.0, 8.0), at + vec2(0.0, 8.0)], Stroke::new(1.0, t.accent));
        }
        for (id, at) in self.hole_point_marks(rect) {
            let on = p.points.contains(&id);
            let color = if on { t.accent } else { t.text_dim };
            if hover == Some(id) {
                painter.circle_stroke(at, 8.0, Stroke::new(2.0, t.accent));
            }
            if on {
                painter.circle_filled(at, 4.5, color);
                painter.line_segment([at - vec2(8.0, 0.0), at + vec2(8.0, 0.0)], Stroke::new(1.0, color));
                painter.line_segment([at - vec2(0.0, 8.0), at + vec2(0.0, 8.0)], Stroke::new(1.0, color));
            } else {
                painter.circle_stroke(at, 4.5, Stroke::new(1.5, color));
            }
        }
    }

    /// Hover and clicks in the viewport while a Fillet, Chamfer, Shell or Hole panel is open.
    /// Returns false when no such panel is open.
    pub(crate) fn panel_pointer(&mut self, resp: &egui::Response, rect: Rect) -> bool {
        self.view.pointer = resp.hover_pos().or_else(|| resp.interact_pointer_pos());
        if matches!(self.panel, Some(Panel::Measure(_))) {
            // A work feature or part of a UCS, drawn over the part.
            if self.pick_ucs_part(resp, rect, true, true, true) {
                return true;
            }
            if let Some(pos) = resp.hover_pos()
                && let Some(id) = self.work_point_at(pos, rect).or_else(|| self.work_at(pos, rect, false, true).map(|w| w.0))
            {
                self.view.hover = None;
                self.view.work_hover = Some(id);
                if resp.clicked() {
                    self.pick_reference(Reference::Work(id));
                }
                return true;
            }
            // A curve of a 3D sketch: its length; with Shift or Ctrl, the length of those so far.
            if let Some(pos) = resp.hover_pos()
                && let Some(curve) = self.sketch3d_curve_at(pos, rect)
            {
                self.view.hover = None;
                if resp.clicked() {
                    self.measure_curve3(curve, resp.ctx.input(|i| i.modifiers.command || i.modifiers.shift));
                }
                return true;
            }
            // Any face or edge: the first click is the first entity, the second the second, a
            // third starts over.
            let (meshes, tree) = (self.scene.placed(), self.body_tree());
            let hover = resp.hover_pos().and_then(|p| {
                let (x, y, w, h) = (f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
                if let Some(e) = pick_edge_in(tree.as_deref(), &meshes, &self.view.camera, w, h, x, y, 5.0) {
                    return Some(Pick::Edge { body: e.body, edge: e.edge });
                }
                let (o, d) = self.view.camera.ray(x, y, w, h);
                pick_face_in(tree.as_deref(), &meshes, o, d).map(|f| Pick::Face { body: f.body, face: f.face })
            });
            drop(meshes);
            self.view.hover = hover;
            if resp.clicked()
                && let Some(p) = hover
            {
                if let Some(Panel::Measure(m)) = &mut self.panel {
                    m.curves.clear();
                    m.take(Some(p), None);
                }
                self.request_measure();
            }
            // (A work plane is wide, and is taken only where there is none of the part to take.)
            if hover.is_none()
                && let Some(pos) = resp.hover_pos()
                && let Some((id, _)) = self.work_at(pos, rect, true, false)
            {
                self.view.work_hover = Some(id);
                if resp.clicked() {
                    self.pick_reference(Reference::Work(id));
                }
            }
            return true;
        }
        if matches!(self.panel, Some(Panel::Rip(_))) {
            self.rip_pointer(resp, rect);
            return true;
        }
        if matches!(self.panel, Some(Panel::Hole(_))) {
            self.view.hover = None;
            let point = self.hole_point_at(resp.interact_pointer_pos(), rect);
            if resp.clicked()
                && let Some(id) = point
                && let Some(Panel::Hole(p)) = &mut self.panel
            {
                if let Some(i) = p.points.iter().position(|q| *q == id) {
                    p.points.remove(i);
                } else {
                    p.points.push(id);
                }
                return true;
            }
            // Termination To, not yet picked: a work plane or a flat face is where the holes go.
            let on_face = matches!(&self.panel, Some(Panel::Hole(h)) if h.on_face());
            if self.picking_to() && (!on_face || matches!(&self.panel, Some(Panel::Hole(h)) if h.to.is_none())) {
                self.pick_end_plane(resp, rect);
                return true;
            }
            // No sketch: a click on a flat face is a hole's centre there (DEC-113).
            if on_face {
                self.hole_face_pick(resp, rect);
            }
            return true;
        }
        // Wrap to Face: a cylinder or cone clicked is what the profile is laid round; once there is
        // one, a click inside a region of the sketch chooses as for any profile.
        if self.wrap_wanted() {
            if matches!(&self.panel, Some(Panel::Emboss(p)) if p.face.is_some())
                && resp.clicked()
                && let Some(pos) = resp.interact_pointer_pos()
                && self.toggle_profile_at(pos, rect)
            {
                self.view.hover = None;
                return true;
            }
            let (meshes, tree) = (self.scene.placed(), self.body_tree());
            let hover = resp.hover_pos().and_then(|p| {
                let (x, y, w, h) = (f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
                let (o, d) = self.view.camera.ray(x, y, w, h);
                pick_face_in(tree.as_deref(), &meshes, o, d).map(|f| Pick::Face { body: f.body, face: f.face })
            });
            self.view.hover = hover.filter(|p| matches!(p, Pick::Face { body, face } if self.round_for_wrap(*body, *face)));
            if resp.clicked()
                && let Some(p) = hover
                && !self.wrap_pick(p)
            {
                self.set_error("Wrap to Face lays the profile round a cylinder or a cone: click one of those.");
            }
            return true;
        }
        if matches!(self.panel, Some(Panel::Derive(_))) {
            if self.picking_to() {
                self.pick_end_plane(resp, rect);
            }
            return true;
        }
        if matches!(self.panel, Some(Panel::LoftedFlange(_))) {
            self.lofted_pointer(resp, rect);
            return true;
        }
        if matches!(&self.panel, Some(Panel::Punch(p)) if p.on_face()) {
            self.punch_face_pick(resp, rect);
            return true;
        }
        if matches!(self.panel, Some(Panel::Revolve(_) | Panel::Coil(_) | Panel::ContourRoll(_))) {
            // A work axis, or a line of the profile's sketch, clicked: the axis to turn about.
            if self.pick_ucs_part(resp, rect, false, true, false) {
                return true;
            }
            if let Some(pos) = resp.hover_pos()
                && let Some((id, _)) = self.work_at(pos, rect, false, true)
            {
                self.view.hover = None;
                self.view.work_hover = Some(id);
                if resp.clicked() {
                    self.pick_reference(Reference::Work(id));
                }
                return true;
            }
            if let Some(line) = self.axis_line_at(resp.hover_pos(), rect) {
                self.view.hover = None;
                if resp.clicked() {
                    self.set_panel_axis(crate::panels::AxisChoice::Line(line));
                }
                return true;
            }
        }
        // A sweep's path: a curve of a 3D sketch clicked is the run of curves it belongs to, an
        // edge brought in among them (DEC-136).
        if matches!(self.panel, Some(Panel::Sweep(_)))
            && let Some(pos) = resp.hover_pos()
            && let Some((sketch, curve)) = self.sketch3d_curve_at(pos, rect)
        {
            self.view.hover = None;
            if resp.clicked()
                && let Some(sk) = self.document().sketch3d(sketch)
            {
                let curves = tenon_model::sketch3d::path_through(sk, curve);
                if let Some(Panel::Sweep(p)) = &mut self.panel {
                    p.path = Some(tenon_model::SketchCurves { sketch, curves });
                }
            }
            return true;
        }
        if matches!(
            self.panel,
            Some(
                Panel::Extrude(_)
                    | Panel::Revolve(_)
                    | Panel::Sweep(_)
                    | Panel::Coil(_)
                    | Panel::SheetFace(_)
                    | Panel::SheetCut(_)
                    | Panel::Emboss(_)
            )
        ) {
            // A click inside a closed region of the profile's sketch: that region joins the
            // feature, or leaves it.
            if resp.clicked()
                && let Some(pos) = resp.interact_pointer_pos()
                && self.toggle_profile_at(pos, rect)
            {
                self.view.hover = None;
                return true;
            }
            // Extrude To: elsewhere, a work plane or a flat face is where it goes.
            if self.picking_to() {
                self.pick_end_plane(resp, rect);
                return true;
            }
            return false;
        }
        let Some(wants) = self.panel_wants() else { return false };
        // A three-point plane's point: a work point, or a point of a sketch shown, drawn over
        // the part, before the part's circular edges (DEC-116).
        if matches!(&self.panel, Some(Panel::Work(w)) if w.slot.point().is_some())
            && let Some(pos) = resp.hover_pos()
        {
            if self.pick_ucs_part(resp, rect, false, false, true) {
                return true;
            }
            if let Some(id) = self.work_point_at(pos, rect) {
                self.view.hover = None;
                self.view.work_hover = Some(id);
                if resp.clicked() {
                    self.pick_reference(Reference::Work(id));
                }
                return true;
            }
            if let Some((sketch, point)) = self.sketch_point_at(pos, rect) {
                self.view.hover = None;
                if resp.clicked()
                    && let Some(Panel::Work(w)) = &mut self.panel
                {
                    w.put_point(tenon_model::PointSel::SketchPoint { sketch, point });
                }
                return true;
            }
            // A point of a 3D sketch, or a vertex of the part (DEC-136).
            if let Some((sketch, point)) = self.sketch3d_point_at(pos, rect) {
                self.view.hover = None;
                if resp.clicked()
                    && let Some(Panel::Work(w)) = &mut self.panel
                {
                    w.put_point(tenon_model::PointSel::Sketch3dPoint { sketch, point });
                }
                return true;
            }
            if let Some((edge, end, towards, _)) = self.vertex_at(pos, rect) {
                self.view.hover = None;
                if resp.clicked()
                    && let Some(Panel::Work(w)) = &mut self.panel
                {
                    w.put_point(tenon_model::PointSel::Vertex { edge, end, towards });
                }
                return true;
            }
        }
        // A work axis along a line of a 3D sketch; a plane square to a curve of one, through the
        // end of it nearer the pointer (DEC-136).
        if let Some(Panel::Work(w)) = &self.panel
            && let Some(pos) = resp.hover_pos()
            && let Some((sketch, curve)) = self.sketch3d_curve_at(pos, rect)
        {
            let slot = w.slot;
            let sk = self.document().sketch3d(sketch);
            let line = sk.is_some_and(|s| s.is_line(curve));
            let ends = sk.and_then(|s| s.geometry(curve)).and_then(tenon_sketch::Geometry3::ends);
            let near = ends.and_then(|(a, b)| {
                let at = |e| sk.and_then(|s| s.point(e)).and_then(|q| self.to_screen(q, rect)).map(|q| q.distance(pos));
                Some(if at(a)? <= at(b)? { a } else { b })
            });
            if (slot == crate::work::WorkSlot::Axis && line) || slot == crate::work::WorkSlot::Curve {
                self.view.hover = None;
                if resp.clicked()
                    && let Some(Panel::Work(w)) = &mut self.panel
                {
                    match (slot, near) {
                        (crate::work::WorkSlot::Axis, _) => w.axis = Some(tenon_model::AxisSel::Sketch3dLine { sketch, line: curve }),
                        (_, Some(end)) => w.curve = Some((sketch, curve, end)),
                        _ => {}
                    }
                    w.advance();
                }
                return true;
            }
        }
        // Work planes and axes are drawn over the part, so they are picked first.
        let (planes, axes) = self.work_accepted();
        if (planes || axes) && self.pick_ucs_part(resp, rect, planes, axes, false) {
            return true;
        }
        if (planes || axes)
            && let Some(pos) = resp.hover_pos()
            && let Some((id, _)) = self.work_at(pos, rect, planes, axes)
        {
            self.view.hover = None;
            self.view.work_hover = Some(id);
            if resp.clicked() {
                self.pick_reference(Reference::Work(id));
            }
            return true;
        }
        let (meshes, tree) = (self.scene.placed(), self.body_tree());
        let hover = resp.hover_pos().and_then(|p| {
            let (x, y, w, h) = (f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
            if wants.edges
                && let Some(e) = pick_edge_in(tree.as_deref(), &meshes, &self.view.camera, w, h, x, y, 5.0)
            {
                let pick = Pick::Edge { body: e.body, edge: e.edge };
                if self.referable(pick, wants) {
                    return Some(pick);
                }
            }
            if !wants.faces {
                return None;
            }
            let (o, d) = self.view.camera.ray(x, y, w, h);
            pick_face_in(tree.as_deref(), &meshes, o, d).map(|f| Pick::Face { body: f.body, face: f.face }).filter(|p| self.referable(*p, wants))
        });
        // An origin plane shown from the View tab, where nothing of the part is in front of it.
        let origin = (planes && hover.is_none() && self.chrome.show_origin_planes).then(|| resp.hover_pos()).flatten().and_then(|p| {
            let (plane, at) = self.origin_plane_at(p, rect)?;
            let (x, y, w, h) = (f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
            let (o, d) = self.view.camera.ray(x, y, w, h);
            pick_face_in(tree.as_deref(), &meshes, o, d).is_none_or(|f| (f.point - o).dot(d) > at).then_some(plane)
        });
        drop(meshes);
        self.view.hover = hover;
        if let Some(plane) = origin {
            self.view.plane_hover = Some(plane);
            if resp.clicked() {
                self.pick_reference(Reference::Plane(plane));
            }
            return true;
        }
        if resp.clicked()
            && let Some(p) = hover
        {
            self.pick_into_panel(p, true);
        } else if resp.clicked() && matches!(self.panel, Some(Panel::Unfold(_))) {
            self.say_why_not_for_unfold(resp, rect);
        }
        true
    }

    /// A click on a face an unfold cannot take: it says why.
    fn say_why_not_for_unfold(&mut self, resp: &egui::Response, rect: Rect) {
        let Some(p) = resp.interact_pointer_pos() else { return };
        let (x, y, w, h) = (f64::from(p.x - rect.left()), f64::from(p.y - rect.top()), f64::from(rect.width()), f64::from(rect.height()));
        let (meshes, tree) = (self.scene.placed(), self.body_tree());
        let (o, d) = self.view.camera.ray(x, y, w, h);
        let Some(hit) = pick_face_in(tree.as_deref(), &meshes, o, d) else { return };
        let editing = self.panel.as_ref().and_then(Panel::editing);
        let named = self.scene.bodies.get(hit.body).and_then(|b| b.faces.get(hit.face as usize)).and_then(|f| f.0);
        if named.is_some_and(|n| self.made_before(n.feature(), editing)) {
            self.set_error("Unfold: click a flat face of the sheet to stay where it is, or a round face of a bend to lay flat.");
        } else {
            self.set_error("Unfold: that face is what this unfold makes, so it cannot be what stays or a bend to lay flat. Click another face, or clear the bends to pick on the sheet as it was.");
        }
    }

    /// Moves a box selection into the open panel. Returns false when no picking panel is open.
    pub(crate) fn absorb_selection(&mut self) -> bool {
        let Some(wants) = self.panel_wants() else { return false };
        let picks: Vec<Pick> = std::mem::take(&mut self.view.selection).into_iter().filter(|p| self.referable(*p, wants)).collect();
        for p in picks {
            if !self.panel_picks().contains(&p) {
                self.pick_into_panel(p, false);
            }
        }
        true
    }

    /// Clears the open panel's edges or faces.
    pub(crate) fn clear_panel_picks(&mut self) {
        match &mut self.panel {
            Some(Panel::Fillet(f)) => match &mut f.faces {
                Some(sets) => sets[f.set.min(1)].clear(),
                None => f.edges.clear(),
            },
            Some(Panel::Flange(f)) => f.edges.clear(),
            Some(Panel::Hem(f)) => f.edges.clear(),
            Some(Panel::CornerSeam(f)) => f.edges.clear(),
            Some(Panel::Bend(f)) => f.edges.clear(),
            Some(Panel::ContourFlange(f)) => f.edges.clear(),
            Some(Panel::Rip(f)) => {
                f.face = None;
                f.points.clear();
                f.along = None;
            }
            // The bends first: the view comes back to the part with them folded, to pick again.
            Some(Panel::Unfold(f)) => {
                if f.bends.is_empty() {
                    f.face = None;
                }
                f.bends.clear();
                f.all = false;
            }
            Some(Panel::Refold(f)) => {
                f.bends.clear();
                f.all = false;
            }
            Some(Panel::Chamfer(c)) => c.edges.clear(),
            Some(Panel::Shell(s)) => s.faces.clear(),
            Some(Panel::Keep(p)) => p.faces.clear(),
            Some(Panel::Support(s)) => {
                s.faces.clear();
                s.edges.clear();
            }
            Some(Panel::Load(l)) => {
                l.faces.clear();
                l.edges.clear();
            }
            Some(Panel::Hole(h)) => h.points.clear(),
            Some(Panel::Pattern(p)) => p.features.clear(),
            Some(Panel::Draft(d)) => d.faces.clear(),
            Some(Panel::Combine(c)) => c.tools.clear(),
            _ => {}
        }
    }

    /// Where to put the mini-toolbar for a picking panel: beside the last picked edge or face.
    pub(crate) fn panel_anchor(&self) -> Option<tenon_geom::Vec3> {
        match self.panel_picks().last()? {
            Pick::Edge { body, edge } => self.scene.bodies.get(*body)?.edges.get(*edge as usize).map(|(_, fp)| fp.mid),
            Pick::Face { body, face } => self.scene.bodies.get(*body)?.faces.get(*face as usize).map(|(_, info)| info.centroid),
        }
    }
}

fn edit_list<R>(list: &mut Vec<R>, r: R, present: bool, toggle: bool, same: impl Fn(&R) -> bool) {
    if present {
        if toggle {
            list.retain(|x| !same(x));
        }
    } else {
        list.push(r);
    }
}
