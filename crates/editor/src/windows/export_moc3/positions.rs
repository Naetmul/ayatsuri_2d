use crate::export::EditPoints;
use crate::i18n::{tr, trf};
use crate::panels::EditorUi;
use ayatsuri_import::positions::Report;
use egui::Ui;

pub(super) fn edit_points(ui: &mut Ui, info: &EditPoints) {
    let title = trf(
        "Edit points at import · {count}/{total} over 1 px (info)",
        &[("count", &info.offsets.len()), ("total", &info.checked)],
    );
    ui.collapsing(title, |ui| {
        ui.label(tr("Mirroring and rigging can move vertices away from their edit points. These offsets do not count as export warnings."));
        egui::ScrollArea::vertical().id_salt("edit-points").max_height(120.0).show(ui, |ui| {
            for (px, id) in &info.offsets {
                ui.monospace(format!("{id}  {px:.4} px"));
            }
        });
    });
}

fn list(ui: &mut Ui, title: &'static str, ids: &[String]) {
    if !ids.is_empty() {
        ui.collapsing(format!("{} ({})", tr(title), ids.len()), |ui| {
            for id in ids {
                ui.monospace(id);
            }
        });
    }
}

fn section(
    ui: &mut Ui,
    title: &'static str,
    result: &Result<Report, String>,
    difference: egui::Color32,
) {
    ui.strong(tr(title));
    let accent = crate::theme::pal().rotation_red;
    let r = match result {
        Ok(r) => r,
        Err(reason) => {
            ui.colored_label(accent, tr("Position comparison unavailable"));
            ui.label(reason);
            return;
        }
    };
    ui.label(trf(
        "{meshes} meshes · {vertices} vertices · {poses} poses",
        &[("meshes", &r.meshes.len()), ("vertices", &r.vertices), ("poses", &r.poses)],
    ));
    if let Some(first) = r.meshes.first() {
        let count = r.warnings().count();
        let msg = trf(
            "Peak {peak} px · {count} meshes over 1 px",
            &[("peak", &format!("{:.6}", first.max_px)), ("count", &count)],
        );
        if count > 0 {
            ui.colored_label(difference, msg);
            for d in r.warnings() {
                ui.monospace(trf(
                    "{id} · pose {pose} · vertex {vertex} · {axis} {offset} px",
                    &[
                        ("id", &d.id),
                        ("pose", &d.pose),
                        ("vertex", &d.vertex),
                        ("axis", &d.axis),
                        ("offset", &format!("{:+.6}", d.signed_px)),
                    ],
                ));
            }
        } else {
            ui.label(msg);
        }
    }
    if r.incomplete() {
        ui.colored_label(
            accent,
            tr("Incomplete comparison. Unmatched or inactive geometry is excluded."),
        );
    }
    list(ui, "Added meshes", &r.added);
    list(ui, "Missing meshes", &r.missing);
    list(ui, "Incompatible mesh topology", &r.topology);
    list(ui, "Inactive in some poses", &r.inactive);
    list(ui, "Added parameters", &r.added_parameters);
    list(ui, "Missing parameters", &r.missing_parameters);
    list(ui, "Changed parameter defaults", &r.changed_defaults);
}

impl EditorUi {
    pub(super) fn position_report_window(&mut self, ui: &mut Ui) {
        let Some((folder, checks)) = &self.position_report else { return };
        let mut open = true;
        crate::windows::Dialog::new(tr("Export position check"))
            .width(520.0)
            .open(&mut open)
            .show(ui.ctx(), |ui| {
                ui.label(folder.display().to_string());
                ui.weak(tr("Pose 0 uses the baseline defaults. Pose 1 uses the current editor values when different. Measurements use Ayatsuri2D."));
                egui::ScrollArea::vertical().max_height(370.0).show(ui, |ui| {
                    ui.push_id("conversion", |ui| {
                        section(ui, "Before export and decoded .moc3", &checks.conversion, crate::theme::pal().rotation_red);
                    });
                    if let Some(reference) = &checks.reference {
                        ui.separator();
                        ui.push_id("reference", |ui| {
                            section(ui, "Reference and exported .moc3", reference, crate::theme::pal().accent);
                            ui.weak(tr("Reference differences can include intentional edits."));
                        });
                    }
                });
                if let Some(info) = &checks.edit_points {
                    ui.separator();
                    edit_points(ui, info);
                }
                if ui.button(tr("Copy report as JSON")).clicked()
                    && let Ok(json) = serde_json::to_string_pretty(&checks.json()) {
                    ui.ctx().copy_text(json);
                }
            });
        if !open {
            self.position_report = None;
        }
    }
}
