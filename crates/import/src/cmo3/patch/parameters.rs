//! Appending a parameter changes three lists in the original document.
//! The same guid object must occur in all three so the serializer writes
//! a single shared definition and preserves the old reference numbers.

use super::{Cmo3Export, Cmo3Model, HashSet, ObjRef, Value, items_of, obj_of};
use crate::cmo3::write::Ids;
use cmo3::Object;

pub(super) fn object(parent: &ObjRef, name: &str) -> Result<ObjRef, String> {
    obj_of(parent.borrow().lookup(name)).ok_or_else(|| format!("missing project field {name}"))
}

pub(super) fn push(parent: &ObjRef, name: &str, item: Value) -> Result<(), String> {
    let mut owner = parent.borrow_mut();
    let fail = || format!("cannot append to {name}");
    let list = owner.field_mut(name).ok_or_else(fail)?;
    if let Value::Shared(cell) = list {
        cell.try_borrow_mut().map_err(|_| fail())?.as_list_mut().ok_or_else(fail)?.push(item);
    } else {
        list.as_list_mut().ok_or_else(fail)?.push(item);
    }
    Ok(())
}

fn destination(
    groups: &[Value],
    root: &ObjRef,
    palette: &[(String, Vec<u32>)],
    index: usize,
) -> Result<ObjRef, String> {
    let mut names = palette.iter().flat_map(|(name, members)| {
        members.iter().filter(move |&&p| p as usize == index).map(move |_| name.as_str())
    });
    let Some(name) = names.next() else { return Ok(root.clone()) };
    if names.next().is_some() {
        return Err("a new parameter belongs to more than one folder".into());
    }
    if palette.iter().filter(|(n, _)| n == name).count() != 1 {
        return Err(format!("ambiguous parameter folder {name}"));
    }
    let mut matches = groups.iter().filter_map(Value::as_object).filter(|group| {
        !std::rc::Rc::ptr_eq(group, root)
            && group.borrow().field("name").and_then(Value::as_str) == Some(name)
    });
    match (matches.next(), matches.next()) {
        (Some(group), None) => Ok(group.clone()),
        // The editor places otherwise ungrouped parameters in a virtual
        // Other group. Never invent a folder in the Cubism project.
        (None, None) if name == "Other" || name.is_empty() => Ok(root.clone()),
        _ => Err(format!("no unique parameter folder named {name}")),
    }
}

pub(super) fn append(
    project: &Cmo3Model,
    export: &Cmo3Export,
    old_count: usize,
    seed: u64,
) -> Result<(), String> {
    let model = project.root().ok_or("missing model source")?;
    let sources = object(&model, "parameterSourceSet")?;
    let folders = object(&model, "parameterGroupSet")?;
    let groups = items_of(folders.borrow().lookup("_groups"));
    let root = object(&model, "rootParameterGroup")?;
    let viewer = obj_of(model.borrow().lookup("modelViewerSetting"));
    let mut taken = HashSet::new();
    let existing = items_of(sources.borrow().lookup("_sources"));
    if existing.len() != old_count {
        return Err("the parameter list does not match the imported project".into());
    }
    for entry in existing {
        let source = entry.as_object().ok_or("invalid parameter source")?;
        let id = object(source, "id")?;
        let id = id.borrow().attr("idstr").ok_or("parameter without id")?.to_string();
        if !taken.insert(id) {
            return Err("duplicate project parameter id".into());
        }
    }
    let mut ids = Ids::new(seed);
    let mut guids: HashSet<_> = project
        .objects_with_tag("CParameterGuid")
        .iter()
        .filter_map(|g| g.borrow().attr("uuid").map(str::to_ascii_lowercase))
        .collect();
    for (i, p) in export.model.parameters.iter().enumerate().skip(old_count) {
        if p.id.trim_matches('_').is_empty()
            || !p.id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || !taken.insert(p.id.clone())
        {
            return Err(format!("invalid or duplicate parameter id {}", p.id));
        }
        if !p.min.is_finite()
            || !p.max.is_finite()
            || !p.default.is_finite()
            || p.min >= p.max
            || !(p.min..=p.max).contains(&p.default)
            || !(0..=10).contains(&p.decimals)
        {
            return Err(format!("invalid range or precision for {}", p.id));
        }
        let group = destination(&groups, &root, export.param_groups, i)?;
        let parent = object(&group, "guid")?;
        let mut uuid = ids.uuid();
        while !guids.insert(uuid.clone()) {
            uuid = ids.uuid();
        }
        let guid = Value::object(Object::guid("CParameterGuid", &uuid, &p.id));
        let name = export.param_names.get(i).filter(|s| !s.is_empty()).unwrap_or(&p.id);
        let kind = if p.blend_shape { "MORPH_TARGET" } else { "NORMAL" };
        let mut source = Object::new("CParameterSource");
        source.set_field("decimalPlaces", Value::Int(p.decimals));
        source.set_field("guid", guid.clone());
        source.set_field("snapEpsilon", Value::Float(10f32.powi(-p.decimals)));
        source.set_field("minValue", Value::Float(p.min));
        source.set_field("maxValue", Value::Float(p.max));
        source.set_field("defaultValue", Value::Float(p.default));
        source.set_field("isRepeat", Value::Bool(p.repeat));
        source.set_field("id", Value::object(Object::id("CParameterId", &p.id)));
        source.set_field("paramType", Value::object(Object::enum_value("Type", kind)));
        source.set_field("name", Value::str(name));
        source.set_field("description", Value::str(""));
        source.set_field("combined", Value::Bool(false));
        source.set_field("parentGroupGuid", Value::Object(parent));
        push(&sources, "_sources", Value::object(source))?;
        push(&group, "_childGuids", guid.clone())?;

        if let Some(viewer) = &viewer {
            let mut setting = Object::new("TrackCursorSetting");
            setting.set_field("guid", guid);
            let axis = match p.id.as_str() {
                "ParamAngleX" => "X",
                "ParamAngleY" => "Y",
                _ => "NONE",
            };
            setting.set_field(
                "value",
                Value::object(Object::enum_value("TrackCursorSettingItemType", axis)),
            );
            setting.set_field("weight", Value::Float(1.0));
            push(viewer, "trackCursorSettings", Value::object(setting))?;
        }
    }
    Ok(())
}
