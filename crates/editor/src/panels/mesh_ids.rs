//! A draft is separate from the model until verification succeeds.
//! Any change to the list while the dialog is open invalidates the draft.
use super::{EditorUi, PickFor};
use crate::{
    i18n::{tr, trf},
    mesh_ids,
    session::Session,
};
use ayatsuri_core::mesh_ids::MeshIdMap;
use std::path::Path;

pub(super) struct Draft {
    rows: Vec<(String, String)>,
    filter: String,
    status: Result<String, String>,
}

impl Draft {
    fn new(s: &Session) -> Self {
        let rows =
            s.puppet.model().art_meshes.iter().map(|m| (m.id.clone(), m.id.clone())).collect();
        Self { rows, filter: String::new(), status: Ok(String::new()) }
    }

    fn matches(&self, s: &Session) -> bool {
        self.rows.iter().map(|(id, _)| id).eq(s.puppet.model().art_meshes.iter().map(|m| &m.id))
    }

    fn set(&mut self, s: &Session, ids: &MeshIdMap) -> Result<(), String> {
        if !self.matches(s) {
            return Err(tr("The mesh list changed. Reopen this window.").into());
        }
        s.validate_mesh_ids(ids)?;
        for (old, new) in &mut self.rows {
            *new = ids.resolve(old).to_owned();
        }
        self.filter.clear();
        Ok(())
    }

    fn plan(&self, s: &Session) -> Result<(MeshIdMap, MeshIdMap), String> {
        if !self.matches(s) {
            return Err(tr("The mesh list changed. Reopen this window.").into());
        }
        let ids = MeshIdMap::new(self.rows.iter().filter(|(a, b)| a != b).cloned())?;
        let combined = s.validate_mesh_ids(&ids)?;
        Ok((ids, combined))
    }

    fn table(&mut self, ui: &mut egui::Ui, s: &Session) {
        let w = (ui.available_width() - 34.).max(300.);
        let widths = [w * 0.36, w * 0.29, w * 0.35];
        let label = |ui: &mut egui::Ui, width: f32, text: &str| {
            ui.add_sized([width, 23.], egui::Label::new(text).truncate().halign(egui::Align::LEFT))
                .on_hover_text(text);
        };
        ui.horizontal(|ui| {
            for (width, title) in
                widths.into_iter().zip([tr("Name"), tr("Current ID"), tr("New ID")])
            {
                label(ui, width, title);
            }
        });
        let query = self.filter.to_lowercase();
        let visible: Vec<_> = self
            .rows
            .iter()
            .enumerate()
            .filter_map(|(i, (old, _))| {
                let name = s.mesh_name(i);
                (query.is_empty()
                    || name.to_lowercase().contains(&query)
                    || old.to_lowercase().contains(&query))
                .then_some((i, name))
            })
            .collect();
        let max_height = (ui.ctx().content_rect().height() * 0.49).clamp(86., 430.);
        egui::ScrollArea::vertical().max_height(max_height).auto_shrink([false, false]).show_rows(
            ui,
            27.,
            visible.len(),
            |ui, range| {
                for (i, name) in visible.get(range).unwrap_or_default() {
                    let Some((old, new)) = self.rows.get_mut(*i) else { continue };
                    ui.push_id(*i, |ui| {
                        ui.horizontal(|ui| {
                            ui.set_height(27.);
                            label(ui, widths[0], name);
                            label(ui, widths[1], old);
                            if ui
                                .add_sized(
                                    [widths[2], 23.],
                                    egui::TextEdit::singleline(new).id_salt(("new-id", *i)),
                                )
                                .changed()
                            {
                                self.status = Ok(String::new());
                            }
                        })
                    });
                }
            },
        );
    }
}

impl EditorUi {
    pub(super) fn open_mesh_ids(&mut self) {
        self.mesh_ids_dlg = self.session.as_ref().map(Draft::new);
    }

    pub(super) fn load_mesh_ids(&mut self, path: &Path) {
        if let (Some(d), Some(s)) = (&mut self.mesh_ids_dlg, &self.session) {
            d.status = mesh_ids::read(path)
                .and_then(|ids| d.set(s, &ids))
                .map(|()| path.display().to_string());
        }
    }

    pub(super) fn save_mesh_ids(&mut self, path: &Path, ids: &MeshIdMap) {
        if let Some(d) = &mut self.mesh_ids_dlg {
            d.status = mesh_ids::write_new(path, ids).map(|()| path.display().to_string());
        }
    }

    pub(super) fn mesh_ids_window(&mut self, ctx: &egui::Context) {
        let (Some(d), Some(s)) = (&mut self.mesh_ids_dlg, &mut self.session) else { return };
        let mut open = true;
        let mut read = false;
        let mut write = None;
        let width = (ctx.content_rect().width() - 64.).clamp(380., 805.);
        crate::windows::Dialog::new(tr("Art Mesh IDs…")).open(&mut open).width(width).show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(tr("Search"));
                ui.add(egui::TextEdit::singleline(&mut d.filter).desired_width(175.));
                read = ui.button(tr("Load ID map…")).clicked();
                if ui.button(tr("Reset")).clicked() {
                    *d = Draft::new(s);
                }
            });
            ui.weak(tr("Use up to 63 ASCII letters, digits and underscores. Names stay unchanged."));
            d.table(ui, s);
            ui.separator();
            match d.plan(s) {
                Ok((ids, combined)) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(trf("{count} ID changes", &[("count", &ids.len())]));
                        let apply = egui::Button::new(tr("Verify and apply"));
                        if ui.add_enabled(!ids.is_empty(), apply).clicked() {
                            match s.change_mesh_ids(&ids) {
                                Ok(stats) => {
                                    *d = Draft::new(s);
                                    d.status = Ok(trf(
                                        "Matched {meshes} meshes in {poses} poses and {renders} previews.",
                                        &[("meshes", &stats.meshes), ("poses", &stats.poses), ("renders", &stats.renders)],
                                    ));
                                }
                                Err(err) => d.status = Err(err),
                            }
                        }
                        let save = egui::Button::new(tr("Save ID map…"));
                        let help = tr("Save all changes from the original IDs, including this draft.");
                        if ui.add_enabled(!combined.is_empty(), save).on_hover_text(help).clicked() {
                            write = Some(combined);
                        }
                    });
                }
                Err(e) => {
                    ui.colored_label(crate::theme::pal().rotation_red, e);
                }
            }
            match &d.status {
                Ok(t) if !t.is_empty() => {
                    ui.add(egui::Label::new(t.as_str()).truncate()).on_hover_text(t);
                }
                Err(e) => {
                    ui.colored_label(crate::theme::pal().rotation_red, e);
                }
                _ => {}
            }
        });
        if !open {
            self.mesh_ids_dlg = None;
        } else if read {
            self.pick_async(PickFor::ReadMeshIds, || {
                rfd::FileDialog::new().add_filter("JSON", &["json"]).pick_file()
            });
        } else if let Some(ids) = write {
            self.pick_async(PickFor::WriteMeshIds(ids), || {
                rfd::FileDialog::new()
                    .add_filter("JSON", &["json"])
                    .set_file_name("mesh-ids.json")
                    .save_file()
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ayatsuri_import::{Blend, Document, Layer};

    #[test]
    fn mesh_ids_dialog_load_apply_and_undo() {
        let ctx = egui::Context::default();
        let art = ayatsuri_import::from_layers(&Document {
            width: 64,
            height: 64,
            folders: vec![],
            layers: vec![Layer {
                name: "Ribbon".into(),
                groups: vec![],
                x: 4,
                y: 4,
                width: 16,
                height: 16,
                rgba: vec![255; 16 * 16 * 4],
                visible: true,
                opacity: 1.,
                clip_to_below: false,
                blend: Blend::NORMAL,
            }],
        })
        .unwrap();
        let s = Session::create(&ctx, "test".into(), String::new(), art.model).unwrap();
        let old = s.puppet.model().art_meshes[0].id.clone();
        let mut ed = EditorUi::new();
        ed.session = Some(s);
        ed.open_mesh_ids();
        let plan = MeshIdMap::new([(old.clone(), "HairBow".into())]).unwrap();
        let path = std::env::temp_dir().join(format!("ay-id-dialog-{}.json", std::process::id()));
        mesh_ids::write_new(&path, &plan).unwrap();
        ed.finish_pick(&ctx, PickFor::ReadMeshIds, Some(path.clone()));
        std::fs::remove_file(&path).unwrap();
        assert_eq!(ed.mesh_ids_dlg.as_ref().unwrap().rows[0].1, "HairBow");
        let mut pos = None;
        for i in 0..8 {
            let cursor = pos.unwrap_or(egui::pos2(5., 5.));
            let mut events = vec![egui::Event::PointerMoved(cursor)];
            if i >= 6 {
                events.push(egui::Event::PointerButton {
                    pos: pos.expect("missing apply button"),
                    button: egui::PointerButton::Primary,
                    pressed: i == 6,
                    modifiers: Default::default(),
                });
            }
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200., 900.),
                )),
                time: Some(i as f64 / 10.),
                events,
                ..Default::default()
            };
            let mut frame = ctx.run_ui(input, |ui| ed.mesh_ids_window(ui.ctx()));
            frame.textures_delta.clear();
            for item in &frame.shapes {
                if let egui::Shape::Text(t) = &item.shape
                    && t.galley.text() == tr("Verify and apply")
                {
                    pos = Some(t.pos + t.galley.size() * 0.5);
                }
            }
        }
        let s = ed.session.as_mut().unwrap();
        assert_eq!(s.mesh_id_changes(), &plan);
        assert_eq!(s.puppet.model().art_meshes[0].id, "HairBow");
        let draft = ed.mesh_ids_dlg.as_ref().unwrap();
        assert!(draft.status.is_ok());
        assert_eq!(draft.plan(s).unwrap().1, plan);
        s.undo();
        assert!(draft.plan(s).is_err());
        assert_eq!(s.puppet.model().art_meshes[0].id, old);
        assert!(s.mesh_id_changes().is_empty());
    }
}
