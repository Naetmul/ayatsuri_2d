//! Export onto the project a model came from.
//!
//! A Cubism project holds far more than a model does: the paint layers,
//! the texture atlas, every mesh's edit points and edges, glue tabs,
//! controllers, random pose and the rest of the editor's own state. Writing
//! a project from the model alone loses all of that. So when the project
//! the model was imported from is still at hand, the export starts from
//! that project and changes only what was changed here: an object nobody
//! touched goes out as it came in.
//!
//! What can be changed this way is values: keyform shapes, opacities, draw
//! orders, colours, rotation keys, parameter ranges and names. New parameters
//! may follow the existing ones in the root or an existing folder. Appended
//! linear axes, opacity parents and complementary mask copies are accepted only
//! when a replay matches every channel. Other structural edits are reported
//! to the caller before it writes any file.

mod axes;
mod duplicate;
mod expand;
mod parameters;
mod parent;

use std::collections::{HashMap, HashSet};

use ayatsuri_format::model::Model;
use cmo3::Cmo3Model;
use cmo3::model::{ObjRef, Value};

use super::from_cmo3;
use super::write::{Cmo3Editor, Cmo3Export, to_cmo3};
use crate::ImportError;

/// What the export onto a source project came to.
pub enum Patched {
    /// The project, and how many objects differ from the source. None
    /// means the source went out byte for byte.
    Done { bytes: Vec<u8>, changed: usize },
    /// The model differs from the source in a way that is not patched,
    /// and why: write the project from the model.
    Rebuild(String),
}

/// A hash of a project file's bytes (FNV-1a), to tell the file a model
/// was imported from is still the same one.
pub fn cmo3_hash(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// Target versions past this one need Cubism 5.3.
const TARGET_5_0: i32 = 5_000_000;

/// A leaf of a keyform: a number, a text, or a row of numbers.
#[derive(Clone, Debug)]
enum Leaf {
    Num(f64),
    Text(String),
    Row(Vec<f32>),
}

impl Leaf {
    /// The same value, bit for bit.
    fn same(&self, other: &Leaf) -> bool {
        match (self, other) {
            (Leaf::Num(a), Leaf::Num(b)) => a.to_bits() == b.to_bits(),
            (Leaf::Text(a), Leaf::Text(b)) => a == b,
            (Leaf::Row(a), Leaf::Row(b)) => {
                a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
            }
            _ => false,
        }
    }

    /// The same value as far as two writers of it agree.
    fn close(&self, other: &Leaf) -> bool {
        let near = |a: f64, b: f64| (a - b).abs() <= 1e-3_f64.max(a.abs().max(b.abs()) * 1e-5);
        match (self, other) {
            (Leaf::Num(a), Leaf::Num(b)) => near(*a, *b),
            (Leaf::Text(a), Leaf::Text(b)) => {
                a == b
                    || matches!((a.parse::<f64>(), b.parse::<f64>()), (Ok(x), Ok(y)) if near(x, y))
            }
            (Leaf::Row(a), Leaf::Row(b)) => {
                a.len() == b.len()
                    && a.iter().zip(b).all(|(x, y)| near(f64::from(*x), f64::from(*y)))
            }
            _ => false,
        }
    }
}

/// A model object as JSON with every row of numbers cut to its length,
/// apart from the rows that are structure (keys, triangles, masks). Two
/// objects with the same shape differ in values only.
fn shape(v: &serde_json::Value, under: &str) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        J::Array(items) => {
            let structural = matches!(under, "keys" | "indices" | "masks");
            if !structural && !items.is_empty() && items.iter().all(J::is_number) {
                J::from(items.len())
            } else {
                J::Array(items.iter().map(|i| shape(i, under)).collect())
            }
        }
        J::Object(map) => J::Object(
            map.iter()
                // the atlas is the editor's: a repack changes no shape
                .filter(|(k, _)| !matches!(k.as_str(), "uvs" | "texture"))
                .map(|(k, v)| (k.clone(), shape(v, k)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn json<T: serde::Serialize>(v: &T) -> serde_json::Value {
    serde_json::to_value(v).unwrap_or(serde_json::Value::Null)
}

/// The model without its texture layout, which the editor repacks freely.
fn without_atlas(v: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value as J;
    match v {
        J::Object(map) => J::Object(
            map.iter()
                .filter(|(k, _)| !matches!(k.as_str(), "uvs" | "texture"))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Every object of the graph, each once.
fn objects(root: &Value) -> Vec<ObjRef> {
    let mut out = Vec::new();
    let mut seen: HashSet<*const ()> = HashSet::new();
    let mut stack: Vec<Value> = vec![root.clone()];
    while let Some(v) = stack.pop() {
        match v {
            Value::Object(o) => {
                if !seen.insert(std::rc::Rc::as_ptr(&o).cast()) {
                    continue;
                }
                for f in &o.borrow().fields {
                    stack.push(f.value.clone());
                }
                out.push(o);
            }
            Value::Shared(s) => {
                if seen.insert(std::rc::Rc::as_ptr(&s).cast()) {
                    stack.push(s.borrow().clone());
                }
            }
            Value::List { items, .. } | Value::Set(items) => stack.extend(items),
            Value::Map { entries, .. } => {
                for (k, v) in entries {
                    stack.push(k);
                    stack.push(v);
                }
            }
            _ => {}
        }
    }
    out
}

fn obj_of(v: Option<Value>) -> Option<ObjRef> {
    match v {
        Some(Value::Object(o)) => Some(o),
        _ => None,
    }
}

fn items_of(v: Option<Value>) -> Vec<Value> {
    match v {
        Some(Value::List { items, .. }) | Some(Value::Set(items)) => items,
        Some(Value::Shared(s)) => items_of(Some(s.borrow().clone())),
        _ => Vec::new(),
    }
}

fn uuid_of(v: Option<Value>) -> Option<String> {
    obj_of(v).and_then(|o| o.borrow().attr("uuid").map(str::to_string))
}

/// The sources of a project by kind and ID, and its parameters by guid.
struct Index {
    /// (tag, idstr) to the source; None where two share an ID.
    by_id: HashMap<(String, String), Option<ObjRef>>,
    param_of_uuid: HashMap<String, String>,
}

const SOURCES: [&str; 5] = [
    "CArtMeshSource",
    "CWarpDeformerSource",
    "CRotationDeformerSource",
    "CPartSource",
    "CParameterSource",
];

fn index(root: &Value) -> Index {
    let mut by_id: HashMap<(String, String), Option<ObjRef>> = HashMap::new();
    let mut param_of_uuid = HashMap::new();
    for o in objects(root) {
        let tag = o.borrow().tag.clone();
        if !SOURCES.contains(&tag.as_str()) {
            continue;
        }
        let Some(id) = obj_of(o.borrow().lookup("id"))
            .and_then(|i| i.borrow().attr("idstr").map(String::from))
        else {
            continue;
        };
        if tag == "CParameterSource"
            && let Some(u) = uuid_of(o.borrow().lookup("guid"))
        {
            param_of_uuid.insert(u, id.clone());
        }
        by_id.entry((tag, id)).and_modify(|slot| *slot = None).or_insert(Some(o));
    }
    Index { by_id, param_of_uuid }
}

/// A source's keyforms by what selects them: the key value on each
/// parameter for the grid's, the parameter and key for a blend shape's.
fn forms(src: &ObjRef, ix: &Index) -> Option<HashMap<String, ObjRef>> {
    let param = |guid: Option<Value>| -> String {
        uuid_of(guid).and_then(|u| ix.param_of_uuid.get(&u).cloned()).unwrap_or_else(|| "?".into())
    };
    let mut key_of_guid: HashMap<String, String> = HashMap::new();
    let grid = obj_of(src.borrow().lookup("keyformGridSource"))?;
    for cell in items_of(grid.borrow().field("keyformsOnGrid").cloned()) {
        let Value::Object(cell) = cell else { continue };
        let access = obj_of(cell.borrow().field("accessKey").cloned())?;
        let mut parts = Vec::new();
        for k in items_of(access.borrow().field("_keyOnParameterList").cloned()) {
            let Value::Object(k) = k else { continue };
            let binding = obj_of(k.borrow().field("binding").cloned())?;
            let at = k.borrow().field("keyIndex").and_then(Value::as_int)?;
            let keys = items_of(binding.borrow().field("keys").cloned());
            let value = keys.get(usize::try_from(at).ok()?).and_then(Value::as_float)?;
            let name = param(binding.borrow().field("parameterGuid").cloned());
            parts.push(format!("{name}={value}"));
        }
        parts.sort();
        let guid = uuid_of(cell.borrow().field("keyformGuid").cloned())?;
        key_of_guid.insert(guid, format!("grid {}", parts.join(" ")));
    }
    if let Some(set) = obj_of(src.borrow().lookup("keyformMorphTargetSet")) {
        let mut seen: HashMap<String, usize> = HashMap::new();
        for t in items_of(set.borrow().field("_morphTargets").cloned()) {
            let Value::Object(t) = t else { continue };
            let name = param(t.borrow().field("parameterGuid").cloned());
            let value = t.borrow().field("keyValue").and_then(Value::as_float).unwrap_or(0.0);
            let key = format!("shape {name}={value}");
            let n = seen.entry(key.clone()).or_insert(0);
            *n += 1;
            let guid = uuid_of(t.borrow().field("keyformGuid").cloned())?;
            key_of_guid.insert(guid, format!("{key} #{n}"));
        }
    }
    let mut out = HashMap::new();
    for f in items_of(src.borrow().lookup("keyforms")) {
        let Value::Object(f) = f else { continue };
        let guid = uuid_of(f.borrow().lookup("guid"))?;
        // a keyform nothing selects is left as it is
        if let Some(key) = key_of_guid.get(&guid) {
            out.insert(key.clone(), f);
        }
    }
    Some(out)
}

/// The values a keyform holds, by path: its own attributes, its numbers
/// and rows, and its colours, down its super levels.
fn leaves(form: &ObjRef, at: &str, out: &mut Vec<(String, Leaf)>) {
    let o = form.borrow();
    for (k, v) in &o.attrs {
        out.push((format!("{at}@{k}"), Leaf::Text(v.clone())));
    }
    for f in &o.fields {
        let Some(name) = f.name.as_deref() else { continue };
        let path = format!("{at}/{name}");
        match &f.value {
            Value::Int(v) => out.push((path, Leaf::Num(f64::from(*v)))),
            Value::Float(v) => out.push((path, Leaf::Num(f64::from(*v)))),
            Value::FloatArray(v) => out.push((path, Leaf::Row(v.clone()))),
            Value::Shared(s) => {
                if let Value::FloatArray(v) = &*s.borrow() {
                    out.push((path, Leaf::Row(v.clone())));
                }
            }
            Value::Object(child) => {
                let tag = child.borrow().tag.clone();
                if name == "super" || tag == "CFloatColor" {
                    leaves(child, &path, out);
                }
            }
            _ => {}
        }
    }
}

/// Put a value where `leaves` found one.
fn set_leaf(form: &ObjRef, path: &str, leaf: &Leaf) -> bool {
    let rest = path.strip_prefix('/').unwrap_or(path);
    if let Some(attr) = path.strip_prefix('@') {
        if let Leaf::Text(v) = leaf {
            form.borrow_mut().set_attr(attr, v.clone());
            return true;
        }
        return false;
    }
    let (name, tail) = match rest.find(['/', '@']) {
        Some(i) => rest.split_at(i),
        None => (rest, ""),
    };
    if !tail.is_empty() {
        let child = obj_of(form.borrow().field(name).cloned());
        return child.is_some_and(|c| set_leaf(&c, tail, leaf));
    }
    let mut o = form.borrow_mut();
    let Some(slot) = o.field_mut(name) else { return false };
    match (&*slot, leaf) {
        (Value::Int(_), Leaf::Num(v)) => *slot = Value::Int(v.round() as i32),
        (Value::Float(_), Leaf::Num(v)) => *slot = Value::Float(*v as f32),
        // a shared row may be another form's too: this form gets its own
        (Value::FloatArray(_) | Value::Shared(_), Leaf::Row(v)) => {
            *slot = Value::FloatArray(v.clone());
        }
        _ => return false,
    }
    true
}

/// Set a field wherever up the super chain the object keeps it.
fn set_up(obj: &ObjRef, name: &str, value: Value) -> bool {
    if obj.borrow().field(name).is_some() {
        obj.borrow_mut().set_field(name, value);
        return true;
    }
    let up = obj.borrow().super_object();
    up.is_some_and(|s| set_up(&s, name, value))
}

/// The folder each parameter sits in, as the editor shows a project's
/// folders: a nameless folder goes by its number, an empty one is not
/// shown, and parameters in none sit together in "Other".
fn folders(groups: &[(String, Vec<u32>)], parameters: usize) -> Vec<String> {
    let mut out = vec![String::new(); parameters];
    for (gi, (name, members)) in groups.iter().enumerate() {
        let name = if name.is_empty() { format!("ParamGroup{gi}") } else { name.clone() };
        for &m in members {
            if let Some(slot) = out.get_mut(m as usize).filter(|s| s.is_empty())
                && name != "Other"
            {
                *slot = name.clone();
            }
        }
    }
    out
}

fn tag_of(model: &Model, deformer: usize) -> &'static str {
    use ayatsuri_format::model::DeformerKind;
    match model.deformers.get(deformer).map(|d| &d.kind) {
        Some(DeformerKind::Warp(_)) => "CWarpDeformerSource",
        _ => "CRotationDeformerSource",
    }
}

/// Apply only explicit ID changes to the input graph first. The usual
/// preservation checks then see the new IDs in both models, so editing a
/// name cannot enable a reordering, replacement or unverified mask copy.
pub fn to_cmo3_onto_with_ids(
    x: &Cmo3Export,
    editor: Cmo3Editor,
    source: &[u8],
    ids: &ayatsuri_core::mesh_ids::MeshIdMap,
) -> Result<Patched, ImportError> {
    if ids.is_empty() {
        return to_cmo3_onto(x, editor, source);
    }
    if let Err(reason) = ids.inverse().validate(x.model) {
        return Ok(Patched::Rebuild(reason));
    }
    let project = Cmo3Model::read(source).map_err(|e| ImportError::Export(e.to_string()))?;
    let Some(root) = project.graph.root.as_ref() else {
        return Ok(Patched::Rebuild("the project has no model".into()));
    };
    let ix = index(root);
    let mut count = 0;
    for (old, new) in ids.pairs() {
        let tag = "CArtMeshSource";
        if ix.by_id.contains_key(&(tag.into(), new.into())) {
            return Ok(Patched::Rebuild(format!("mesh ID {new} already exists in the project")));
        }
        // A new additive visibility layer is handled by the ordinary
        // copy path. It has no object to rename in the source file.
        if !ix.by_id.contains_key(&(tag.into(), old.into())) {
            continue;
        }
        let mesh = duplicate::find(&ix, tag, old).map_err(ImportError::Export)?;
        let id = parameters::object(&mesh, "id").map_err(ImportError::Export)?;
        let guid = parameters::object(&mesh, "guid").map_err(ImportError::Export)?;
        id.borrow_mut().set_attr("idstr", new);
        // Avoid overwriting a custom note. GUIDs, layer names and unrelated
        // object IDs containing a mesh ID are not references to its name.
        if guid.borrow().attr("note") == Some(old) {
            guid.borrow_mut().set_attr("note", new);
        }
        count += 1;
    }
    let renamed = project.write().map_err(|e| ImportError::Export(e.to_string()))?;
    match to_cmo3_onto(x, editor, &renamed)? {
        Patched::Done { bytes, changed } => Ok(Patched::Done { bytes, changed: changed + count }),
        other => Ok(other),
    }
}

/// Write `x` onto the project it was imported from.
pub fn to_cmo3_onto(
    x: &Cmo3Export,
    editor: Cmo3Editor,
    source: &[u8],
) -> Result<Patched, ImportError> {
    let rebuild = |why: String| Ok(Patched::Rebuild(why));
    let mut base = from_cmo3(source, x.name)?;
    let edits = match expand::Edits::project(&mut base, x) {
        Ok(edits) => edits,
        Err(why) => return rebuild(why),
    };
    let (now, was) = (x.model, &base.imported.model);

    // 1. Existing indices must still name the same objects. The parameter
    //    dialog appends. No old binding has to be moved or renumbered.
    let ids = |m: &Model| -> [Vec<String>; 4] {
        [
            m.parameters.iter().map(|p| p.id.clone()).collect(),
            m.parts.iter().map(|p| p.id.clone()).collect(),
            m.deformers.iter().map(|d| d.id.clone()).collect(),
            m.art_meshes.iter().map(|a| a.id.clone()).collect(),
        ]
    };
    let (ids_now, ids_was) = (ids(now), ids(was));
    for (kind, (a, b)) in ["parameters", "parts", "deformers", "art meshes"]
        .into_iter()
        .zip(ids_now.iter().zip(&ids_was))
    {
        if a != b && !(kind == "parameters" && a.starts_with(b)) {
            return rebuild(format!("the {kind} are not the ones the project has"));
        }
    }
    // 2. what is never patched is unchanged
    let whole = |m: &Model| {
        [
            ("canvas", json(&m.canvas)),
            ("parts", json(&m.parts)),
            ("glue", json(&m.glues)),
            ("draw order groups", json(&m.draw_groups)),
            ("clip groups", json(&m.clip_groups)),
            ("physics", json(&m.physics)),
            ("bone constraints", json(&m.ik)),
            ("bone switches", json(&m.bone_switches)),
        ]
    };
    for ((what, a), (_, b)) in whole(now).iter().zip(&whole(was)) {
        if a != b {
            return rebuild(format!("the {what} changed"));
        }
    }
    let old_count = was.parameters.len();
    if folders(x.param_groups, old_count) != folders(&base.param_groups, old_count) {
        return rebuild("the parameter folders changed".into());
    }
    // The editor supplies this side data even when the runtime model did
    // not change. Never return the old bytes and silently drop those edits.
    if let Some(keep) = x.editing.keep {
        if x.textures != base.imported.textures {
            return rebuild("the texture pages changed".into());
        }
        if x.editing.hidden_meshes != base.hidden[0]
            || x.editing.hidden_parts != base.hidden[1]
            || x.editing.hidden_deformers != base.hidden[2]
        {
            return rebuild("the editor visibility settings changed".into());
        }
        if keep != &base.keep || x.editing.combined != base.combined {
            return rebuild("the editor attributes or paired parameters changed".into());
        }
    }
    // 3. which objects changed, and only in their values
    let mut params = Vec::new();
    for (i, (a, b)) in now.parameters.iter().zip(&was.parameters).enumerate() {
        if json(a) == json(b) {
            continue;
        }
        if (a.repeat, a.decimals, a.blend_shape) != (b.repeat, b.decimals, b.blend_shape) {
            return rebuild(format!("parameter {} changed its kind", a.id));
        }
        params.push(i);
    }
    let mut changed: Vec<(&'static str, String)> = Vec::new();
    for (i, (a, b)) in now.deformers.iter().zip(&was.deformers).enumerate() {
        let (ja, jb) = (json(a), json(b));
        if ja == jb {
            continue;
        }
        if shape(&ja, "") != shape(&jb, "") {
            return rebuild(format!("deformer {} changed its structure", a.id));
        }
        changed.push((tag_of(now, i), a.id.clone()));
    }
    for (a, b) in now.art_meshes.iter().zip(&was.art_meshes) {
        let (ja, jb) = (without_atlas(&json(a)), without_atlas(&json(b)));
        if ja == jb {
            continue;
        }
        if shape(&ja, "") != shape(&jb, "") {
            return rebuild(format!("art mesh {} changed its structure", a.id));
        }
        changed.push(("CArtMeshSource", a.id.clone()));
    }
    // names: (source tag, id, the field, the name)
    let mut renames: Vec<(&'static str, String, &'static str, String)> = Vec::new();
    let mut named =
        |tag: &dyn Fn(usize) -> &'static str, field, ids: &[String], a: &[String], b: &[String]| {
            for (i, id) in ids.iter().enumerate() {
                let (new, old) = (a.get(i), b.get(i));
                if let Some(new) = new.filter(|n| Some(*n) != old && !n.is_empty()) {
                    // Session shows the ID when the original display name was blank.
                    if field == "name" && old.is_some_and(String::is_empty) && new == id {
                        continue;
                    }
                    renames.push((tag(i), id.clone(), field, new.clone()));
                }
            }
        };
    named(&|_| "CParameterSource", "name", &ids_was[0], x.param_names, &base.param_names);
    named(&|_| "CPartSource", "localName", &ids_now[1], x.part_names, &base.imported.part_names);
    named(&|i| tag_of(now, i), "localName", &ids_now[2], x.deformer_names, &base.deformer_names);
    named(&|_| "CArtMeshSource", "localName", &ids_now[3], x.mesh_names, &base.imported.mesh_names);

    let mut project = Cmo3Model::read(source).map_err(|e| ImportError::Export(e.to_string()))?;
    if editor == Cmo3Editor::V52 && project.target_version_no().is_some_and(|v| v > TARGET_5_0) {
        return rebuild("the project needs Cubism 5.3".into());
    }
    let added = now.parameters.len() - old_count;
    if edits.len() == 0
        && added == 0
        && params.is_empty()
        && changed.is_empty()
        && renames.is_empty()
    {
        return Ok(Patched::Done { bytes: source.to_vec(), changed: 0 });
    }
    let Some(root) = project.graph.root.clone() else {
        return rebuild("the project has no model".into());
    };
    if added > 0
        && let Err(why) = parameters::append(&project, x, old_count, cmo3_hash(source))
    {
        return rebuild(why);
    }
    if edits.len() > 0
        && let Err(why) = axes::apply(&project, &root, &edits, now, cmo3_hash(source))
    {
        return rebuild(why);
    }
    let onto = index(&root);
    let find = |ix: &Index, tag: &str, id: &str| -> Option<ObjRef> {
        ix.by_id.get(&(tag.to_string(), id.to_string())).cloned().flatten()
    };

    // 4. the values, as this writer spells them: the model as it is and
    //    as it came in, written the same way, differ only where it changed
    if !changed.is_empty() {
        let base_names: Vec<String> = base.deformer_names.clone();
        let written = |x: &Cmo3Export| -> Result<Index, ImportError> {
            let bytes = to_cmo3(x)?;
            let m = Cmo3Model::read(&bytes).map_err(|e| ImportError::Export(e.to_string()))?;
            Ok(index(&m.graph.root.unwrap_or(Value::Null)))
        };
        let ours = written(x)?;
        let theirs = written(&Cmo3Export {
            name: x.name,
            model: was,
            textures: &base.imported.textures,
            param_names: &base.param_names,
            part_names: &base.imported.part_names,
            mesh_names: &base.imported.mesh_names,
            deformer_names: &base_names,
            param_groups: &base.param_groups,
            // as the project has them, so only what changed here differs
            editing: super::Cmo3Editing {
                keep: Some(&base.keep),
                hidden_meshes: &base.hidden[0],
                hidden_parts: &base.hidden[1],
                hidden_deformers: &base.hidden[2],
                combined: &base.combined,
            },
        })?;
        for (tag, id) in &changed {
            let (Some(new), Some(old), Some(target)) =
                (find(&ours, tag, id), find(&theirs, tag, id), find(&onto, tag, id))
            else {
                return rebuild(format!("{id} is not found once in the project"));
            };
            let (Some(new), Some(old), Some(target)) =
                (forms(&new, &ours), forms(&old, &theirs), forms(&target, &onto))
            else {
                return rebuild(format!("the keyforms of {id} are not read"));
            };
            if new.len() != old.len() || new.keys().any(|k| !old.contains_key(k)) {
                return rebuild(format!("{id} changed its keys"));
            }
            for (key, form) in &new {
                let (mut a, mut b) = (Vec::new(), Vec::new());
                leaves(form, "", &mut a);
                if let Some(o) = old.get(key) {
                    leaves(o, "", &mut b);
                }
                let b: HashMap<String, Leaf> = b.into_iter().collect();
                let mut theirs_now: Option<HashMap<String, Leaf>> = None;
                for (path, leaf) in &a {
                    // each form names its own guid: not a value
                    if path.ends_with("@uuid") || path.ends_with("@note") {
                        continue;
                    }
                    if b.get(path).is_some_and(|l| l.same(leaf)) {
                        continue;
                    }
                    let Some(dest) = target.get(key) else {
                        return rebuild(format!("{id} has a key the project lacks ({key})"));
                    };
                    let have = theirs_now.get_or_insert_with(|| {
                        let mut v = Vec::new();
                        leaves(dest, "", &mut v);
                        v.into_iter().collect()
                    });
                    // patching is safe only where this writer and the
                    // project agreed before the change
                    let agreed = match (b.get(path), have.get(path)) {
                        (Some(mine), Some(theirs)) => mine.close(theirs),
                        _ => false,
                    };
                    if !agreed || !set_leaf(dest, path, leaf) {
                        return rebuild(format!("{id} is kept another way in the project"));
                    }
                }
            }
        }
    }
    for &i in &params {
        let Some(p) = now.parameters.get(i) else { continue };
        let Some(src) = find(&onto, "CParameterSource", &p.id) else {
            return rebuild(format!("parameter {} is not found once in the project", p.id));
        };
        let mut o = src.borrow_mut();
        o.set_field("minValue", Value::Float(p.min));
        o.set_field("maxValue", Value::Float(p.max));
        o.set_field("defaultValue", Value::Float(p.default));
    }
    for (tag, id, field, name) in &renames {
        let Some(src) = find(&onto, tag, id) else {
            return rebuild(format!("{id} is not found once in the project"));
        };
        if !set_up(&src, field, Value::Str(name.clone())) {
            return rebuild(format!("{id} has no name to change"));
        }
    }
    project.graph.root = Some(root);
    let bytes = project.write().map_err(|e| ImportError::Export(e.to_string()))?;
    Ok(Patched::Done {
        bytes,
        changed: changed.len() + params.len() + renames.len() + added + edits.len(),
    })
}
