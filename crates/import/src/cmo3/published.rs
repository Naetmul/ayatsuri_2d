//! Settings that Cubism stores separately from the editable layer images.
use super::{caff::Caff, extract::Mesh, xml::Doc};
use crate::layers::Imported;
use ayatsuri_format::model::{ArtMesh, Binding, Canvas, Model};
use std::collections::HashMap;

pub type Groups = Vec<(String, String, Vec<String>)>;

#[derive(Default)]
pub struct Settings {
    pub ppu: Option<f32>,
    pub origin: Option<(f32, f32)>,
    pub groups: Option<Groups>,
    pub folder_ids: HashMap<String, String>,
    pub atlas: Option<Atlas>,
}

pub struct Atlas {
    pages: Vec<Vec<u8>>,
    slots: HashMap<String, u32>,
}

// Use an atlas only as a complete set. An unfinished project or an
// unplaced painting continues through the usual layer packing path.
fn load_atlas(doc: &Doc, caff: &Caff, meshes: &[Mesh]) -> Option<Atlas> {
    let list = doc.all("CTextureManager").iter().find_map(|m| doc.field(*m, "_textureAtlases"))?;
    let mut pages = Vec::new();
    let mut slots = HashMap::new();
    for entry in doc.items(list) {
        let guid = doc.uuid_field(entry, "guid")?;
        let resource = doc.field(entry, "cachedAtlasImage")?;
        let buf = doc.field(resource, "imageFileBuf")?;
        let png = caff.read(doc.attr(buf, "path")?)?;
        let (w, h) = crate::image_size(&png).ok()?;
        if w == 0
            || h == 0
            || w > 16384
            || h > 16384
            || doc.int_field(entry, "width")? != i64::from(w)
            || doc.int_field(entry, "height")? != i64::from(h)
        {
            return None;
        }
        if slots.insert(guid, pages.len() as u32).is_some() {
            return None;
        }
        pages.push(png);
    }
    for mesh in meshes {
        let (guid, uv) = mesh.atlas.as_ref()?;
        if !slots.contains_key(guid)
            || uv.len() != mesh.points.len()
            || uv.is_empty()
            || !uv.iter().all(|x| x.is_finite())
        {
            return None;
        }
    }
    (!pages.is_empty()).then_some(Atlas { pages, slots })
}

fn effect_groups(doc: &Doc, params: &HashMap<String, String>) -> Option<Groups> {
    let list =
        doc.all("CEffectParameterGroups").iter().find_map(|e| doc.field(*e, "_parameterGroups"))?;
    let mut groups = Vec::new();
    for entry in doc.items(list) {
        let key = doc.field(entry, "key")?;
        let name = match doc.attr(key, "v")? {
            "EYE_BLINK" => "EyeBlink",
            "LIPSYNC" | "LIP_SYNC" => "LipSync",
            _ => continue,
        };
        let values = doc.field(entry, "value")?;
        let mut ids = Vec::new();
        for guid in doc.items(values) {
            if let Some(id) = doc.uuid_of(guid).and_then(|uuid| params.get(&uuid)) {
                ids.push(id.clone());
            }
        }
        // An explicitly empty effect group is a setting, not a missing group.
        groups.push(("Parameter".into(), name.into(), ids));
    }
    Some(groups)
}

pub fn settings(
    doc: &Doc,
    caff: &Caff,
    meshes: &[Mesh],
    params: &HashMap<String, String>,
) -> Settings {
    let dialog = doc
        .all("CModelExportSettingDialogData")
        .iter()
        .copied()
        .find(|n| doc.field(*n, "pixelsPerUnit").is_some());
    let ppu = dialog
        .and_then(|d| doc.float_field(d, "pixelsPerUnit"))
        .filter(|v| v.is_finite() && *v > 0.);
    let origin = dialog.and_then(|d| {
        let x = doc.float_field(d, "normalOriginX")?;
        let y = doc.float_field(d, "normalOriginY")?;
        (x.is_finite() && y.is_finite()).then_some((x, y))
    });
    let mut folder_ids = HashMap::new();
    for &entry in doc.all("CParameterGroup") {
        let name = doc.str_field(entry, "name");
        if !name.is_empty()
            && name != "Root Parameter Group"
            && let Some(id) =
                doc.field(entry, "id").and_then(|v| doc.attr(v, "idstr")).filter(|v| !v.is_empty())
        {
            folder_ids.insert(name, id.into());
        }
    }
    Settings {
        folder_ids,
        ppu,
        origin,
        groups: effect_groups(doc, params),
        atlas: load_atlas(doc, caff, meshes),
    }
}

impl Atlas {
    // The rest of build() fills in the actual hierarchy and all keyforms.
    // No dummy atlas, layout or second encoding pass is needed.
    pub fn import(self, meshes: &[Mesh], canvas: Canvas) -> Option<Imported> {
        let mut model = Model::new();
        model.canvas = canvas;
        let mut mesh_names = Vec::with_capacity(meshes.len());
        for mesh in meshes {
            let (guid, uvs) = mesh.atlas.as_ref()?;
            mesh_names.push(mesh.id.clone());
            model.art_meshes.push(ArtMesh {
                id: mesh.id.clone(),
                parent_part: None,
                parent_deformer: None,
                visible: true,
                enabled: true,
                texture: *self.slots.get(guid)?,
                flags: mesh.flags,
                blend: mesh.blend,
                vertex_count: (mesh.points.len() / 2) as u32,
                uvs: uvs.clone(),
                indices: Vec::new(),
                masks: Vec::new(),
                binding: Binding::default(),
                opacities: Vec::new(),
                draw_orders: Vec::new(),
                positions: Vec::new(),
                blend_shapes: Vec::new(),
                clip_group: None,
                clip_inherit: false,
                multiply: Vec::new(),
                screen: Vec::new(),
                skin: None,
            });
        }
        Some(Imported {
            model,
            textures: self.pages,
            part_names: Vec::new(),
            mesh_names,
            skipped: 0,
            scaled: 0,
            hidden: Vec::new(),
        })
    }
}
