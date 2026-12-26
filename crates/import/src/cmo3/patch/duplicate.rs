//! Clone only a drawable's private graph. External artwork, rig, mask
//! sources and parameter GUIDs keep their identity. Private GUIDs and
//! back-references must point to the new drawable and its own forms.
use super::expand::CopyMesh;
use super::parameters::object;
use super::{HashMap, HashSet, Index, ObjRef, Value, objects, set_up, uuid_of};
use crate::cmo3::write::Ids;
use cmo3::{Cmo3Model, Object};
use std::rc::Rc;

pub(super) fn find(ix: &Index, tag: &str, id: &str) -> Result<ObjRef, String> {
    ix.by_id
        .get(&(tag.into(), id.into()))
        .cloned()
        .flatten()
        .ok_or_else(|| format!("{id} is not unique in the project"))
}

pub(super) fn uuid(o: &ObjRef, field: &str) -> Result<String, String> {
    uuid_of(o.borrow().lookup(field)).ok_or_else(|| format!("missing {field} UUID"))
}

pub(super) struct Fresh {
    ids: Ids,
    taken: HashSet<String>,
}
impl Fresh {
    pub fn new(root: &Value, seed: u64) -> Self {
        let taken = objects(root)
            .into_iter()
            .filter_map(|o| o.borrow().attr("uuid").map(str::to_ascii_lowercase))
            .collect();
        Self { ids: Ids::new(seed), taken }
    }
    pub(super) fn uuid(&mut self) -> String {
        loop {
            let id = self.ids.uuid();
            if self.taken.insert(id.clone()) {
                return id;
            }
        }
    }

    pub fn form(&mut self, src: &ObjRef) -> Result<ObjRef, String> {
        CopyGraph { drawable: None, fresh: self, seen: HashMap::new() }.object(src, 0)
    }
}

struct CopyGraph<'a> {
    drawable: Option<ObjRef>,
    fresh: &'a mut Fresh,
    seen: HashMap<usize, ObjRef>,
}
impl CopyGraph<'_> {
    fn value(&mut self, v: &mut Value, depth: usize) -> Result<(), String> {
        if depth > 128 {
            return Err("excessive nesting in drawable".into());
        }
        match v {
            Value::Object(o) => *o = self.object(o, depth)?,
            Value::List { items, .. } | Value::Set(items) => {
                for item in items {
                    self.value(item, depth + 1)?
                }
            }
            Value::Map { entries, .. } => {
                for (k, v) in entries {
                    self.value(k, depth + 1)?;
                    self.value(v, depth + 1)?
                }
            }
            Value::Shared(_) | Value::Raw(_) | Value::DanglingRef { .. } => {
                return Err("unsupported shared or unresolved field in drawable".into());
            }
            _ => (),
        }
        Ok(())
    }

    fn object(&mut self, src: &ObjRef, depth: usize) -> Result<ObjRef, String> {
        let key = Rc::as_ptr(src) as usize;
        if let Some(copy) = self.seen.get(&key) {
            return Ok(copy.clone());
        }
        let tag = src.borrow().tag.clone();
        if matches!(
            tag.as_str(),
            "GTexture2D"
                | "CoordType"
                | "CParameterGuid"
                | "CPartGuid"
                | "CDeformerGuid"
                | "CTextureAtlasGuid"
                | "CModelImageGuid"
        ) || (tag == "CDrawableGuid"
            && !self.drawable.as_ref().is_some_and(|d| Rc::ptr_eq(d, src)))
            || (self.drawable.is_none()
                && matches!(
                    tag.as_str(),
                    "CArtMeshSource" | "CWarpDeformerSource" | "CRotationDeformerSource"
                ))
        {
            return Ok(src.clone());
        }
        if depth > 0 && super::SOURCES.contains(&tag.as_str()) {
            return Err(format!("unexpected linked {tag}"));
        }
        let dst = Object::new(&tag).into_ref();
        self.seen.insert(key, dst.clone());
        let mut clone = src.borrow().clone();
        if tag.ends_with("Guid") {
            if !matches!(
                tag.as_str(),
                "CDrawableGuid" | "CFormGuid" | "CExtensionGuid" | "GEditableMeshGuid"
            ) {
                return Err(format!("cannot safely clone {tag}"));
            }
            clone.set_attr("uuid", self.fresh.uuid());
        }
        for f in &mut clone.fields {
            self.value(&mut f.value, depth + 1)?
        }
        *dst.borrow_mut() = clone;
        Ok(dst)
    }
}

pub(super) fn insert_after(
    owner: &ObjRef,
    field: &str,
    src: &ObjRef,
    copy: &ObjRef,
) -> Result<(), String> {
    let mut o = owner.borrow_mut();
    let items = o
        .field_mut(field)
        .and_then(Value::as_list_mut)
        .ok_or_else(|| format!("missing {field}"))?;
    let mut matches =
        items.iter().enumerate().filter_map(|(i, v)| Rc::ptr_eq(v.as_object()?, src).then_some(i));
    let pos = matches.next().ok_or_else(|| format!("missing entry in {field}"))?;
    if matches.next().is_some() {
        return Err(format!("ambiguous entry in {field}"));
    }
    items.insert(pos + 1, Value::Object(copy.clone()));
    Ok(())
}

pub(super) fn parent_part(project: &Cmo3Model, src: &ObjRef) -> Result<ObjRef, String> {
    let parent_id = uuid(src, "parentGuid")?;
    let mut parents = project
        .objects_with_tag("CPartSource")
        .into_iter()
        .filter(|p| uuid(p, "guid").ok().as_ref() == Some(&parent_id));
    let parent = parents.next().ok_or("missing parent part")?;
    if parents.next().is_some() {
        return Err("ambiguous parent part".into());
    }
    Ok(parent)
}

pub(super) fn insert(
    project: &Cmo3Model,
    ix: &Index,
    fresh: &mut Fresh,
    edit: &CopyMesh,
) -> Result<(), String> {
    let src = find(ix, "CArtMeshSource", &edit.source)?;
    let guid = object(&src, "guid")?;
    let mut graph = CopyGraph { drawable: Some(guid.clone()), fresh, seen: HashMap::new() };
    let copy = graph.object(&src, 0)?;
    let new_guid = object(&copy, "guid")?;
    if Rc::ptr_eq(&guid, &new_guid) {
        return Err("shared drawable identity".into());
    }
    new_guid.borrow_mut().set_attr("note", &edit.id);
    object(&copy, "id")?.borrow_mut().set_attr("idstr", &edit.id);
    if !set_up(&copy, "localName", Value::str(&edit.name)) {
        return Err("missing drawable name".into());
    }
    let ids: Vec<_> = edit
        .masks
        .iter()
        .map(|id| uuid(&find(ix, "CArtMeshSource", id)?, "guid"))
        .collect::<Result<_, _>>()?;
    let Some(mut list @ Value::List { .. }) = copy.borrow().lookup("clipGuidList") else {
        return Err("unsupported mask list".into());
    };
    let masks = list.as_list_mut().ok_or("missing mask list")?;
    masks.retain(|v| {
        v.as_object().is_some_and(|g| {
            g.borrow().attr("uuid").is_some_and(|id| ids.iter().any(|keep| keep == id))
        })
    });
    if masks.len() != ids.len() || !set_up(&copy, "clipGuidList", list) {
        return Err("unresolved mask sources".into());
    }

    let parent = parent_part(project, &src)?;
    let sets = project.objects_with_tag("CDrawableSourceSet");
    let [set] = sets.as_slice() else { return Err("ambiguous drawable set".into()) };
    // Cubism's part palette is top first, the runtime mesh table bottom first.
    insert_after(set, "_sources", &src, &copy)?;
    insert_after(&parent, "_childGuids", &guid, &new_guid)
}
