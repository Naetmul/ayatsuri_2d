//! Write the two-key identity deformer verified by the structural replay.
//! Keep the child's GUID and all of its existing key and morph bindings.
use super::axes::{binding, items, key};
use super::duplicate::{Fresh, find, insert_after, parent_part};
use super::expand::Parent;
use super::parameters::{object, push};
use super::{Index, Model, ObjRef, Value, set_up, tag_of};
use ayatsuri_format::model::DeformerKind;
use cmo3::{Cmo3Model, Object, model::ListKind};

fn list(items: Vec<Value>) -> Value {
    Value::List { kind: ListKind::CArrayList, items }
}

fn coord(local: bool) -> Value {
    let mut c = Object::new("CoordType");
    c.set_field("coordName", Value::str(if local { "DeformerLocal" } else { "Basic Coord" }));
    Value::object(c)
}

// Root keyforms store absolute pixels. The new rotation is centred on the
// canvas origin, so its child uses pixel offsets. This includes morph keys
// and sampled points but never the editable art mesh's bitmap or UVs.
fn localize(child: &ObjRef, origin: [f32; 2]) -> Result<(), String> {
    let mut forms = items(child, "keyforms")?;
    for ext in items(child, "_extensions")? {
        if ext.borrow().tag == "CExtendedInterpolationExtension" {
            for name in ["normalExtendedKeyforms", "morphTargetExtendedKeyforms"] {
                forms.extend(items(&ext, name)?);
            }
        }
    }
    let local = coord(true);
    let mut seen = std::collections::HashSet::new();
    for form in forms {
        if !seen.insert(std::rc::Rc::as_ptr(&form)) {
            continue;
        }
        if !std::rc::Rc::ptr_eq(&object(&form, "_source")?, child) {
            return Err("unexpected owner of an opacity target's keyform".into());
        }
        if form.borrow().tag == "CRotationDeformerForm" {
            for (attr, base) in ["originX", "originY"].into_iter().zip(origin) {
                let value = form
                    .borrow()
                    .attr(attr)
                    .and_then(|v| v.parse::<f32>().ok())
                    .ok_or("missing rotation origin")?;
                form.borrow_mut().set_attr(attr, (value - base).to_string());
            }
        } else {
            let Some(Value::FloatArray(mut points)) = form.borrow().lookup("positions") else {
                return Err("missing positions on opacity target".into());
            };
            if points.is_empty() || !points.len().is_multiple_of(2) {
                return Err("invalid opacity target positions".into());
            }
            for [x, y] in points.as_chunks_mut::<2>().0 {
                *x -= origin[0];
                *y -= origin[1];
            }
            if !set_up(&form, "positions", Value::FloatArray(points)) {
                return Err("cannot update local coordinates".into());
            }
        }
        if !set_up(&form, "coordType", local.clone()) {
            return Err("missing keyform coordinates".into());
        }
    }
    Ok(())
}

fn control(name: &str, part: ObjRef, grid: ObjRef) -> Value {
    let mut limits = Object::new("MorphTargetBlendWeightConstraintSet");
    limits.set_field("_constraints", list(vec![]));
    let mut morph = Object::new("KeyFormMorphTargetSet");
    morph.set_field("_morphTargets", list(vec![]));
    morph.set_field("blendWeightConstraintSet", Value::object(limits));
    let mut label = Object::new("CLabelColor");
    label.set_attr("customizedColorInt", "-1");
    label.set_field("labelType", Value::object(Object::enum_value("CLabelColorType", "UNDEFINED")));
    let mut c = Object::new("ACParameterControllableSource");
    c.set_field("localName", Value::str(name));
    c.set_field("isVisible", Value::Bool(true));
    c.set_field("isLocked", Value::Bool(false));
    c.set_field("parentGuid", Value::Object(part));
    c.set_field("keyformGridSource", Value::Object(grid));
    c.set_field("keyformMorphTargetSet", Value::object(morph));
    c.set_field("_extensions", list(vec![]));
    c.set_field("internalColor_direct_argb", Value::Null);
    c.set_field("labelColor", Value::object(label));
    Value::object(c)
}

fn deformer_form(guid: Value, source: &ObjRef, opacity: f32, space: Value) -> Value {
    let mut f = Object::new("ACForm");
    f.set_field("guid", guid);
    f.set_field("isAnimatedForm", Value::Bool(false));
    f.set_field("isLocalAnimatedForm", Value::Bool(false));
    f.set_field("_source", Value::Object(source.clone()));
    f.set_field("name", Value::Null);
    f.set_field("notes", Value::str(""));
    let mut df = Object::new("ACDeformerForm");
    df.set_field("super", Value::object(f));
    df.set_field("opacity", Value::Float(opacity));
    for (field, value) in [("multiplyColor", "1.0"), ("screenColor", "0.0")] {
        let mut color = Object::new("CFloatColor");
        for channel in ["red", "green", "blue"] {
            color.set_attr(channel, value);
        }
        color.set_attr("alpha", "1.0");
        df.set_field(field, Value::object(color));
    }
    df.set_field("coordType", space);
    Value::object(df)
}

pub(super) fn insert(
    project: &Cmo3Model,
    ix: &Index,
    fresh: &mut Fresh,
    model: &Model,
    parent: &Parent,
) -> Result<(), String> {
    let d = model.deformers.get(parent.slot).ok_or("missing opacity parent")?;
    let edit = &parent.child;
    let child = find(ix, edit.tag, &edit.id)?;
    let part = parent_part(project, &child)?;
    let param = object(&find(ix, "CParameterSource", &edit.parameter)?, "guid")?;
    let grid = Object::new("KeyformGridSource").into_ref();
    let b = binding(&grid, &param, edit);
    let guid = Object::guid("CDeformerGuid", &fresh.uuid(), &d.id).into_ref();
    let mut base = Object::new("ACDeformerSource");
    base.set_field("super", control(&parent.name, object(&part, "guid")?, grid.clone()));
    base.set_field("guid", Value::Object(guid.clone()));
    base.set_field("id", Value::object(Object::id("CDeformerId", &d.id)));
    base.set_field("targetDeformerGuid", Value::Object(object(&child, "targetDeformerGuid")?));
    let source = Object::new(tag_of(model, parent.slot)).into_ref();
    source.borrow_mut().set_field("super", Value::object(base));
    let space = coord(d.parent_deformer.is_some());
    let mut origin = [0.; 2];
    if d.parent_deformer.is_none() {
        origin = [model.canvas.origin_x, model.canvas.origin_y];
        localize(&child, origin)?;
    }
    let mut forms = vec![];
    let mut on_grid = vec![];
    for level in 0..2 {
        let fg = Value::object(Object::guid("CFormGuid", &fresh.uuid(), "Key [  ]"));
        let mut access = Object::new("KeyformGridAccessKey");
        access.set_field("_keyOnParameterList", Value::list(vec![key(&b, level)]));
        let mut entry = Object::new("KeyformOnGrid");
        entry.set_field("accessKey", Value::object(access));
        entry.set_field("keyformGuid", fg.clone());
        on_grid.push(Value::object(entry));
        let opacity = edit.growth.layer.slice(&edit.growth.axis, level).0;
        let df = deformer_form(fg, &source, opacity, space.clone());
        let form = match &d.kind {
            DeformerKind::Warp(w) => {
                let mut f = Object::new("CWarpDeformerForm");
                f.set_field("super", df);
                let grid =
                    w.positions.get(..w.grid_points() * 2).ok_or("missing opacity lattice")?;
                f.set_field("positions", Value::FloatArray(grid.to_vec()));
                f
            }
            DeformerKind::Rotation(_) => {
                let mut f = Object::new("CRotationDeformerForm");
                f.set_attr("angle", "0.0");
                f.set_attr("originX", origin[0].to_string());
                f.set_attr("originY", origin[1].to_string());
                f.set_attr("scale", "1.0");
                f.set_attr("isReflectX", "false");
                f.set_attr("isReflectY", "false");
                f.set_field("super", df);
                f
            }
            _ => return Err("invalid opacity deformer".into()),
        };
        forms.push(Value::object(form));
    }
    grid.borrow_mut().set_field("keyformsOnGrid", Value::list(on_grid));
    grid.borrow_mut().set_field("keyformBindings", Value::list(vec![Value::Object(b)]));
    {
        let mut src = source.borrow_mut();
        if let DeformerKind::Warp(w) = &d.kind {
            src.set_field("col", Value::Int(w.cols as i32));
            src.set_field("row", Value::Int(w.rows as i32));
            src.set_field("isQuadTransform", Value::Bool(w.quad));
            src.set_field("keyforms", list(forms));
        } else {
            src.set_field("useBoneUi_testImpl", Value::Bool(true));
            src.set_field("keyforms", list(forms));
            src.set_field("handleLengthOnCanvas", Value::Float(400.));
            src.set_field("circleRadiusOnCanvas", Value::Float(400. / 3.));
            src.set_field("baseAngle", Value::Float(0.));
        }
    }
    let set = object(&project.root().ok_or("missing model")?, "deformerSourceSet")?;
    push(&set, "_sources", Value::Object(source))?;
    insert_after(&part, "_childGuids", &object(&child, "guid")?, &guid)?;
    if !set_up(&child, "targetDeformerGuid", Value::Object(guid)) {
        return Err("missing target deformer".into());
    }
    Ok(())
}
