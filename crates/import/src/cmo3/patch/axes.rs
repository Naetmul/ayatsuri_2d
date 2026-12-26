//! Grow the editable grid and its optional extended grid together. Anchors
//! in both grids point to ONE form, even on the newly appended slices.
use super::duplicate::{self, Fresh, find, uuid};
use super::expand::{Axis, Edits};
use super::parameters::{object, push};
use super::{HashMap, HashSet, Index, ObjRef, Value, items_of, set_up};
use ayatsuri_core::visibility;
use cmo3::{Cmo3Model, Object};
use std::rc::Rc;

pub(super) fn items(owner: &ObjRef, name: &str) -> Result<Vec<ObjRef>, String> {
    items_of(owner.borrow().lookup(name))
        .into_iter()
        .map(|v| v.as_object().cloned().ok_or_else(|| format!("invalid item in {name}")))
        .collect()
}

pub(super) fn binding(base: &ObjRef, param: &ObjRef, edit: &Axis) -> ObjRef {
    let mut b = Object::new("KeyformBindingSource");
    b.set_field("_gridSource", Value::Object(base.clone()));
    b.set_field("parameterGuid", Value::Object(param.clone()));
    b.set_field(
        "keys",
        Value::list(edit.growth.axis.keys.iter().copied().map(Value::Float).collect()),
    );
    b.set_field(
        "interpolationType",
        Value::object(Object::enum_value("InterpolationType", "LINEAR")),
    );
    b.set_field(
        "extendedInterpolationType",
        Value::object(Object::enum_value("ExtendedInterpolationType", "LINEAR")),
    );
    b.set_field("insertPointCount", Value::Int(1));
    b.set_field("extendedInterpolationScale", Value::Float(1.0));
    b.set_field("description", Value::str(&edit.parameter));
    b.into_ref()
}

pub(super) fn key(binding: &ObjRef, level: usize) -> Value {
    let mut key = Object::new("KeyOnParameter");
    key.set_field("binding", Value::Object(binding.clone()));
    key.set_field("keyIndex", Value::Int(level as i32));
    Value::object(key)
}

struct Grid {
    grid: ObjRef,
    cells: Vec<ObjRef>,
    forms: HashSet<String>,
}

impl Grid {
    fn read(grid: ObjRef, levels: usize) -> Result<Self, String> {
        let cells = items(&grid, "keyformsOnGrid")?;
        let bindings = items(&grid, "keyformBindings")?;
        let lengths: Vec<_> =
            bindings.iter().map(|b| items_of(b.borrow().lookup("keys")).len()).collect();
        let total = lengths.iter().try_fold(1usize, |n, &k| n.checked_mul(k));
        if cells.is_empty() || total != Some(cells.len()) || cells.len() > 65536 / levels.max(1) {
            return Err("incomplete or oversized key grid".into());
        }
        let mut coords = HashSet::new();
        let mut forms = HashSet::new();
        for cell in &cells {
            let access = object(cell, "accessKey")?;
            let keys = items(&access, "_keyOnParameterList")?;
            let mut address = Vec::new();
            if keys.len() != bindings.len() {
                return Err("incomplete key address".into());
            }
            for ((k, b), &n) in keys.iter().zip(&bindings).zip(&lengths) {
                let index = k
                    .borrow()
                    .lookup("keyIndex")
                    .and_then(|v| v.as_int())
                    .ok_or("invalid key index")?;
                if !Rc::ptr_eq(&object(k, "binding")?, b) || index as usize >= n {
                    return Err("invalid key address".into());
                }
                address.push(index);
            }
            if !coords.insert(address) || !forms.insert(uuid(cell, "keyformGuid")?) {
                return Err("duplicate key or form".into());
            }
        }
        Ok(Self { grid, cells, forms })
    }

    fn add(&self, b: &ObjRef, maps: &[HashMap<String, ObjRef>]) -> Result<(), String> {
        push(&self.grid, "keyformBindings", Value::Object(b.clone()))?;
        // Reuse the original coordinates, even if the file's cell order
        // differs from the editor's flat keyform order.
        for (k, map) in maps.iter().enumerate() {
            for cell in &self.cells {
                let old = object(cell, "accessKey")?;
                let mut access = old.borrow().clone();
                let mut keys: Vec<_> = items(&old, "_keyOnParameterList")?
                    .iter()
                    .map(|x| Value::object(x.borrow().clone()))
                    .collect();
                keys.push(key(b, k + 1));
                access.set_field("_keyOnParameterList", Value::list(keys));
                let id = uuid(cell, "keyformGuid")?;
                let guid = map.get(&id).ok_or("key references an unowned form")?;
                let mut added = cell.borrow().clone();
                added.set_field("accessKey", Value::object(access));
                added.set_field("keyformGuid", Value::Object(guid.clone()));
                push(&self.grid, "keyformsOnGrid", Value::object(added))?;
            }
        }
        for cell in &self.cells {
            push(&object(cell, "accessKey")?, "_keyOnParameterList", key(b, 0))?;
        }
        Ok(())
    }
}

fn set_level(form: &ObjRef, edit: &Axis, level: usize) -> Result<(), String> {
    let (gain, collapse) = edit.growth.layer.slice(&edit.growth.axis, level);
    if gain != 1. {
        let opacity = form
            .borrow()
            .lookup("opacity")
            .and_then(|v| v.as_float())
            .ok_or("missing form opacity")?;
        if !opacity.is_finite() || !set_up(form, "opacity", Value::Float(opacity * gain)) {
            return Err("invalid opacity".into());
        }
    }
    if collapse {
        let Some(Value::FloatArray(mut points)) = form.borrow().lookup("positions") else {
            return Err("missing control points".into());
        };
        if points.is_empty() || !points.len().is_multiple_of(2) {
            return Err("invalid points".into());
        }
        visibility::pin(&mut points);
        if !set_up(form, "positions", Value::FloatArray(points)) {
            return Err("cannot set control points".into());
        }
    }
    Ok(())
}

fn expand(ix: &Index, fresh: &mut Fresh, edit: &Axis) -> Result<(), String> {
    let src = find(ix, edit.tag, &edit.id)?;
    let parameter = object(&find(ix, "CParameterSource", &edit.parameter)?, "guid")?;
    let levels = edit.growth.axis.keys.len();
    let base = Grid::read(object(&src, "keyformGridSource")?, levels)?;
    let mut grids = vec![base];
    let mut lists = vec![(src.clone(), "keyforms")];
    for ext in items(&src, "_extensions")? {
        if ext.borrow().tag != "CExtendedInterpolationExtension" {
            continue;
        }
        let extras = items(&ext, "normalExtendedKeyforms")?;
        let Some(Value::Object(grid)) = ext.borrow().lookup("extendedKeyformGridSource") else {
            if extras.is_empty() {
                continue;
            }
            return Err("missing extended grid".into());
        };
        if extras.is_empty() && items(&grid, "keyformsOnGrid")?.is_empty() {
            continue;
        }
        let dense = Grid::read(grid, levels)?;
        if grids.len() != 1 || !grids.first().is_some_and(|b| b.forms.is_subset(&dense.forms)) {
            return Err("extended grid has stale anchors".into());
        }
        grids.push(dense);
        lists.push((ext, "normalExtendedKeyforms"));
    }
    let owned = &grids.last().ok_or("missing grid")?.forms;
    let mut originals = Vec::new();
    let mut seen = HashSet::new();
    for (owner, list) in lists {
        for form in items(&owner, list)? {
            let id = uuid(&form, "guid")?;
            // Morph targets share the form list, but have their own keys.
            if !owned.contains(&id) {
                continue;
            }
            if !seen.insert(id.clone()) || !Rc::ptr_eq(&object(&form, "_source")?, &src) {
                return Err("invalid form ownership".into());
            }
            originals.push((owner.clone(), list, form, id));
        }
    }
    if &seen != owned {
        return Err("unresolved keyforms".into());
    }
    let mut maps = Vec::new();
    for level in 1..levels {
        let mut guids = HashMap::new();
        for (owner, list, form, id) in &originals {
            let copy = fresh.form(form)?;
            set_level(&copy, edit, level)?;
            guids.insert(id.clone(), object(&copy, "guid")?);
            push(owner, list, Value::Object(copy))?;
        }
        maps.push(guids);
    }
    // In the reverse direction level zero becomes hidden. Clone first.
    for (_, _, form, _) in originals {
        set_level(&form, edit, 0)?
    }
    let base = &grids.first().ok_or("missing grid")?.grid;
    for g in &grids {
        g.add(&binding(base, &parameter, edit), &maps)?;
    }
    Ok(())
}

pub(super) fn apply(
    project: &Cmo3Model,
    root: &Value,
    edits: &Edits,
    model: &super::Model,
    seed: u64,
) -> Result<(), String> {
    let mut fresh = Fresh::new(root, seed);
    let mut ix = super::index(root);
    for copy in &edits.copies {
        duplicate::insert(project, &ix, &mut fresh, copy)?;
    }
    if !edits.copies.is_empty() {
        ix = super::index(root)
    }
    for parent in &edits.parents {
        super::parent::insert(project, &ix, &mut fresh, model, parent)?;
    }
    for edit in &edits.axes {
        expand(&ix, &mut fresh, edit).map_err(|why| format!("{}: {why}", edit.id))?;
    }
    Ok(())
}
