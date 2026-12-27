//! Parameter-palette visibility command. Previewing reads the selection.
//! Only Apply creates a model edit, including any required effect copies.
use super::{EditorUi, Session, mesh_pickable};
use crate::i18n::{tr, trf};
use ayatsuri_core::{
    edit::Target,
    visibility::{self, Changes, Error, Operation, Options},
};
use egui::Ui;

pub(super) struct VisibilityDialog {
    parameter: usize,
    id: String,
    targets: Vec<Target>,
    names: Vec<String>,
    pub(super) options: Options,
    pub(super) fade_multiply: bool,
    pub(super) reuse: bool,
    pub(super) included: Vec<(Target, String)>,
}

impl VisibilityDialog {
    fn selection(&self) -> Vec<Target> {
        let mut selected = self.targets.clone();
        if self.reuse {
            selected.extend(self.included.iter().map(|&(t, _)| t));
        }
        selected
    }

    pub(super) fn related(&self, s: &Session) -> Result<Vec<(Target, String)>, Error> {
        let other = visibility::related_masks(s.puppet.model(), &self.targets, self.parameter)?;
        let names = target_names(s, &other);
        Ok(other.into_iter().zip(names).collect())
    }

    fn operation(&self) -> Operation {
        if self.reuse {
            Operation::AddMultiply
        } else {
            Operation::Create { options: self.options, fade_multiply: self.fade_multiply }
        }
    }
}

fn problem(error: Error) -> &'static str {
    match error {
        Error::Empty => tr("Select a warp, rotation or mesh first."),
        Error::Parameter => {
            tr("Choose a non-repeating parameter with a range and no blend shapes.")
        }
        Error::Bound => {
            tr("Use existing visibility keys for shadows or choose an unused parameter.")
        }
        Error::Unsupported => {
            tr("Choose a warp or mesh for mask collapse. Rotations support opacity only.")
        }
        Error::UnsupportedRig => {
            tr("For blend shapes, use opacity only on a target without skinning.")
        }
        Error::Overlap => tr("Select either the parent deformer or its children."),
        Error::InvalidKey => tr("Place the collapse key strictly between the two endpoints."),
        Error::Precision => {
            tr("Increase the parameter precision or widen the range to separate the keys.")
        }
        Error::TooLarge => tr("This would exceed the project keyform limit."),
        Error::UnsupportedMask => {
            tr("This effect cannot be split safely. Check its masking and rig.")
        }
        Error::ExistingKeys => {
            tr("Select targets with matching linear visibility keys on this parameter.")
        }
        Error::NoMultiply => tr("No compatible multiply shadows use the selected masks."),
        Error::EffectBound => tr("A light or shadow already has keys on this parameter."),
        Error::OpacityShape => tr(
            "An opacity blend shape can keep this target visible. Use a separate opacity deformer.",
        ),
        Error::IncompleteMasks => tr(
            "Other masks on this shadow use the same visibility keys. Include them before applying.",
        ),
    }
}

fn target_names(s: &Session, targets: &[Target]) -> Vec<String> {
    let model = s.puppet.model();
    targets
        .iter()
        .filter_map(|t| match *t {
            Target::ArtMesh(i) => model.art_meshes.get(i).map(|m| m.id.clone()),
            Target::Deformer(i) => model.deformers.get(i).map(|d| d.id.clone()),
            Target::Part(i) => model.parts.get(i).map(|p| p.id.clone()),
        })
        .collect()
}

impl EditorUi {
    pub(super) fn open_visibility(&mut self, parameter: usize) {
        let Some(s) = &self.session else { return };
        let Some(p) = s.puppet.model().parameters.get(parameter) else { return };
        let targets = self.param_targets();
        self.pmenu.visibility = Some(VisibilityDialog {
            parameter,
            id: p.id.clone(),
            names: target_names(s, &targets),
            targets,
            options: Options::default(),
            fade_multiply: false,
            reuse: false,
            included: Vec::new(),
        });
    }

    fn visibility_preview(&self, dialog: &VisibilityDialog) -> Result<Changes, &'static str> {
        let stale = tr("The selection changed. Open Visibility Keys again.");
        let s = self.session.as_ref().ok_or(stale)?;
        let model = s.puppet.model();
        if model.parameters.get(dialog.parameter).is_none_or(|p| p.id != dialog.id)
            || self.param_targets() != dialog.targets
            || target_names(s, &dialog.targets) != dialog.names
        {
            return Err(stale);
        }
        if dialog.targets.iter().any(|t| matches!(t, Target::Part(_))) {
            return Err(problem(Error::Empty));
        }
        if dialog.reuse
            && !dialog.included.is_empty()
            && dialog.related(s).map_err(problem)? != dialog.included
        {
            return Err(stale);
        }
        let selection = dialog.selection();
        let changes = visibility::preview(model, &selection, dialog.parameter, dialog.operation())
            .map_err(problem)?;
        let unavailable = |i| self.mesh_locked.contains(&i) || !mesh_pickable(s, i);
        let locked_parent =
            |i| self.def_locked.contains(&i) || s.deformer_shown.get(i) == Some(&false);
        if selection.iter().any(|t| match *t {
            Target::ArtMesh(i) => unavailable(i),
            Target::Deformer(i) => locked_parent(i),
            Target::Part(_) => true,
        }) || changes.effects.iter().copied().any(unavailable)
            || changes.reused_parents.iter().copied().any(locked_parent)
        {
            return Err(tr("Show and unlock the targets and their effects before applying."));
        }
        Ok(changes)
    }

    pub(super) fn apply_visibility(&mut self, dialog: &VisibilityDialog) -> bool {
        let Ok(changes) = self.visibility_preview(dialog) else { return false };
        let Some(s) = &mut self.session else { return false };
        let old_ids = (changes.opacity_parents > 0)
            .then(|| s.puppet.model().deformers.iter().map(|d| d.id.clone()).collect::<Vec<_>>());
        let labels: Vec<_> = changes
            .split
            .iter()
            .map(|&i| format!("{} ({})", s.mesh_name(i), tr("Mask fade")))
            .collect();
        if !s.edit(|m| {
            visibility::bind(m, &dialog.selection(), dialog.parameter, dialog.operation()).is_ok()
        }) {
            return false;
        }
        for (offset, (&i, name)) in changes.split.iter().zip(labels).enumerate() {
            if let Some(label) = s.mesh_names.get_mut(i + offset) {
                *label = name;
            }
        }
        if let Some(ids) = old_ids {
            self.follow_deformer_ids(&ids);
        }
        if !changes.split.is_empty() {
            let moved = |i| i + changes.split.partition_point(|&start| start <= i);
            self.remap_mesh_state(&|i| Some(moved(i)));
            self.mesh_locked = self.mesh_locked.iter().copied().map(moved).collect();
        }
        self.sel_param = Some(dialog.parameter);
        true
    }

    pub(super) fn visibility_window(&mut self, ui: &mut Ui) {
        let Some(mut dialog) = self.pmenu.visibility.take() else { return };
        let Some(p) =
            self.session.as_ref().and_then(|s| s.puppet.model().parameters.get(dialog.parameter))
        else {
            return;
        };
        let (min, max) = (p.min, p.max);
        let mut open = true;
        let mut apply = false;
        let mut cancel = false;
        crate::windows::Dialog::new(tr("Visibility Keys")).open(&mut open).show(ui.ctx(), |ui| {
            ui.set_max_width(430.);
            ui.strong(&dialog.id);
            egui::ScrollArea::vertical().max_height(64.0).show(ui, |ui| {
                ui.label(dialog.names.join(", "));
            });
            ui.checkbox(&mut dialog.reuse, tr("Add multiply shadows to existing visibility keys"));
            if dialog.reuse {
                if let Some(s) = self.session.as_ref() {
                    match dialog.related(s) {
                        Ok(extra) if !extra.is_empty() => {
                            let mut confirmed = dialog.included == extra;
                            let names: Vec<_> = extra.iter().map(|(_, n)| n.as_str()).collect();
                            ui.label(names.join(", "));
                            ui.checkbox(
                                &mut confirmed,
                                tr("Include the listed masks in this operation"),
                            );
                            dialog.included = if confirmed { extra } else { Vec::new() };
                        }
                        _ => dialog.included.clear(),
                    }
                }
            } else {
                dialog.included.clear();
                ui.weak(tr(
                    "The visible end keeps each key's opacity. The hidden end sets it to zero.",
                ));
                ui.separator();
                let opt = &mut dialog.options;
                let was = opt.show_at_max;
                ui.horizontal(|ui| {
                    ui.label(tr("Hide at"));
                    ui.radio_value(
                        &mut opt.show_at_max,
                        false,
                        trf("Maximum ({v})", &[("v", &max)]),
                    );
                    ui.radio_value(
                        &mut opt.show_at_max,
                        true,
                        trf("Minimum ({v})", &[("v", &min)]),
                    );
                });
                let mut collapse = opt.collapse_from.is_some();
                ui.checkbox(&mut collapse, tr("Collapse mask geometry at the hidden end"));
                if collapse && min.is_finite() && max.is_finite() && min < max {
                    let span = max - min;
                    if was != opt.show_at_max
                        && let Some(value) = &mut opt.collapse_from
                    {
                        *value = min + (max - *value);
                    }
                    let key = opt.collapse_from.get_or_insert(if opt.show_at_max {
                        min + span * 0.01
                    } else {
                        max - span * 0.01
                    });
                    ui.horizontal(|ui| {
                        ui.label(tr("Last full-size key"));
                        ui.add(
                            egui::DragValue::new(key)
                                .range(min..=max)
                                .speed(span / 1000.)
                                .max_decimals(7),
                        );
                    });
                    ui.weak(tr(
                        "Only the interval between this key and the hidden end shrinks the shape.",
                    ));
                } else {
                    opt.collapse_from = None
                }
                ui.checkbox(
                    &mut opt.fade_additive,
                    tr("Crossfade additive lights using these masks"),
                );
                ui.checkbox(
                    &mut dialog.fade_multiply,
                    tr("Crossfade multiply shadows using these masks"),
                );
            }
            ui.weak(tr("A shared effect gets a second layer for the masks that stay visible."));
            ui.separator();
            let preview = self.visibility_preview(&dialog);
            match &preview {
                Ok(c) => {
                    if let Some(v) = c.collapse_from
                        && (dialog.reuse || dialog.fade_multiply)
                    {
                        if dialog.reuse {
                            ui.label(format!("{}  {v}", tr("Last full-size key")));
                        }
                        ui.weak(tr(
                            "Shadows switch to the remaining masks before the shape shrinks.",
                        ));
                    }
                    if !c.reused_parents.is_empty() {
                        ui.weak(trf(
                            "Reusing existing opacity deformers: {n}",
                            &[("n", &c.reused_parents.len())],
                        ));
                    }
                    if c.opacity_parents > 0 {
                        ui.weak(trf(
                            "Extra opacity deformers for blend shapes: {n}",
                            &[("n", &c.opacity_parents)],
                        ));
                    }
                    if !dialog.reuse
                        && let Some(v) = c.collapse_from
                        && c.collapse_from != dialog.options.collapse_from
                    {
                        ui.colored_label(
                            ui.visuals().warn_fg_color,
                            trf(
                                "Adjusted the last full-size key to {v} for this precision.",
                                &[("v", &v)],
                            ),
                        );
                    }
                    ui.label(trf(
                        "{m} meshes · {e} effects · {n} new layers",
                        &[("m", &c.meshes), ("e", &c.effects.len()), ("n", &c.split.len())],
                    ));
                }
                Err(message) => {
                    ui.colored_label(ui.visuals().warn_fg_color, *message);
                }
            }
            ui.horizontal(|ui| {
                apply = ui.add_enabled(preview.is_ok(), egui::Button::new(tr("Apply"))).clicked();
                cancel = ui.button(tr("Cancel")).clicked();
            });
        });
        if open && !cancel && !(apply && self.apply_visibility(&dialog)) {
            self.pmenu.visibility = Some(dialog);
        }
    }
}
