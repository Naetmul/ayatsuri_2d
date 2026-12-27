//! Compare evaluated geometry in the same pose. Both sides run in
//! Ayatsuri's runtime, without a physics step or a Cubism SDK dependency.
//! A different edit point in a .cmo3 is unrelated to this measurement.

use ayatsuri_core::{Puppet, mesh_ids::MeshIdMap};
use ayatsuri_format::model::{Canvas, Model};
use serde::de::{Error as _, MapAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Keep the same per-axis unit as the separate edit-point diagnostic.
pub const LIMIT_PX: f32 = 1.0;

/// Overrides by parameter ID. Unspecified shared values come from the
/// reference, even if the exported default or parameter order changed.
pub type Pose = BTreeMap<String, f32>;

/// Read the ID/value pairs before inserting them into a map. Deserializing
/// straight to a BTreeMap would silently keep just the last occurrence.
pub fn parse_poses(bytes: &[u8]) -> Result<Vec<Pose>, String> {
    struct UniquePose(Pose);
    struct PoseVisitor;

    impl<'de> Visitor<'de> for PoseVisitor {
        type Value = UniquePose;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a pose object with unique parameter IDs")
        }

        fn visit_map<A: MapAccess<'de>>(self, mut input: A) -> Result<Self::Value, A::Error> {
            let mut pose = Pose::new();
            while let Some(id) = input.next_key::<String>()? {
                if pose.contains_key(&id) {
                    return Err(A::Error::custom(format!("Duplicate pose parameter {id:?}")));
                }
                pose.insert(id, input.next_value()?);
            }
            Ok(UniquePose(pose))
        }
    }

    impl<'de> Deserialize<'de> for UniquePose {
        fn deserialize<D: Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
            input.deserialize_map(PoseVisitor)
        }
    }

    let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
    let poses: Vec<UniquePose> = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    if poses.is_empty() {
        return Err("Supply at least one pose".into());
    }
    Ok(poses.into_iter().map(|p| p.0).collect())
}

#[derive(Clone, Debug, Serialize)]
pub struct MeshDelta {
    pub id: String,
    pub reference_id: String,
    pub vertices: u32,
    pub poses_compared: usize,
    /// Largest absolute X or Y difference across all supplied poses.
    pub max_px: f32,
    pub pose: usize,
    pub vertex: usize,
    pub axis: char,
    pub signed_px: f32,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Report {
    pub poses: usize,
    pub vertices: usize,
    /// One record per mesh evaluated at least once, largest deviation first.
    pub meshes: Vec<MeshDelta>,
    pub missing: Vec<String>,
    pub added: Vec<String>,
    /// Same ID but different vertex counts or triangle indices.
    pub topology: Vec<String>,
    /// Disabled or outside its binding in at least one requested pose.
    pub inactive: Vec<String>,
    pub missing_parameters: Vec<String>,
    pub added_parameters: Vec<String>,
    pub changed_defaults: Vec<String>,
}

impl Report {
    pub fn warnings(&self) -> impl Iterator<Item = &MeshDelta> {
        self.meshes.iter().filter(|m| m.max_px > LIMIT_PX)
    }

    pub fn incomplete(&self) -> bool {
        self.meshes.is_empty()
            || !self.missing.is_empty()
            || !self.topology.is_empty()
            || !self.inactive.is_empty()
            || !self.missing_parameters.is_empty()
    }
}

fn canvas(c: Canvas) -> Result<[f32; 5], String> {
    let values = [c.width, c.height, c.origin_x, c.origin_y, c.pixels_per_unit];
    if !values.iter().all(|x| x.is_finite()) || c.pixels_per_unit <= 0.0 {
        return Err("Invalid canvas for position comparison".into());
    }
    Ok(values)
}

fn index<'a>(
    ids: impl Iterator<Item = &'a str>,
    kind: &str,
) -> Result<BTreeMap<&'a str, usize>, String> {
    let mut result = BTreeMap::new();
    for (i, id) in ids.enumerate() {
        if id.is_empty() || result.insert(id, i).is_some() {
            return Err(format!("Empty or duplicate {kind} ID {id:?}"));
        }
    }
    Ok(result)
}

fn parameters(m: &Model) -> Result<BTreeMap<&str, usize>, String> {
    for p in &m.parameters {
        if !p.min.is_finite() || !p.max.is_finite() || !(p.min..=p.max).contains(&p.default) {
            return Err(format!("Invalid range or default for {}", p.id));
        }
    }
    index(m.parameters.iter().map(|p| p.id.as_str()), "parameter")
}

fn frame(p: &mut Puppet, defaults: &Pose, pose: &Pose) -> Result<(), String> {
    for i in 0..p.model().parameters.len() {
        let param = p.model().parameters.get(i).ok_or("Missing parameter")?;
        let value = pose
            .get(&param.id)
            .or_else(|| defaults.get(&param.id))
            .copied()
            .unwrap_or(param.default);
        if !(param.min..=param.max).contains(&value) {
            return Err(format!("Cannot apply the same value to {} ({value})", param.id));
        }
        p.set_value(i, value);
    }
    p.update();
    Ok(())
}

fn differences(a: &BTreeMap<&str, usize>, b: &BTreeMap<&str, usize>) -> Vec<String> {
    a.keys().filter(|k| !b.contains_key(**k)).map(|k| (*k).to_owned()).collect()
}

/// Explicit maps describe these two models. Validate even the rows that
/// would never be visited by a lookup on the reference model.
pub fn validate_ids(reference: &Model, exported: &Model, ids: &MeshIdMap) -> Result<(), String> {
    if !ids.is_empty() {
        ids.validate(reference).map_err(|e| format!("Reference ID map: {e}"))?;
        ids.inverse().validate(exported).map_err(|e| format!("Export ID map: {e}"))?;
    }
    Ok(())
}

/// Match by ID, with an optional old-to-new mesh ID map. Extra controls use
/// their own defaults unless supplied explicitly (e.g. a hairstyle switch).
/// An empty pose list means one comparison at the reference defaults.
/// No coordinate is paired across different canvases or triangle layouts.
pub fn compare(
    reference: Model,
    exported: Model,
    ids: &MeshIdMap,
    poses: &[Pose],
) -> Result<Report, String> {
    if canvas(reference.canvas)? != canvas(exported.canvas)? {
        return Err("The reference and export have different canvas settings.".into());
    }
    let ppu = reference.canvas.pixels_per_unit;
    let left = parameters(&reference)?;
    let right = parameters(&exported)?;
    let defaults: Pose = reference.parameters.iter().map(|p| (p.id.clone(), p.default)).collect();
    let mut report = Report {
        poses: poses.len().max(1),
        missing_parameters: differences(&left, &right),
        added_parameters: differences(&right, &left),
        ..Default::default()
    };
    let mut pairs = Vec::new();
    for (&id, &i) in &left {
        if let Some(&j) = right.get(id) {
            let a = reference.parameters.get(i).ok_or("Missing reference parameter")?;
            let b = exported.parameters.get(j).ok_or("Missing exported parameter")?;
            if a.default != b.default {
                report.changed_defaults.push(id.to_owned());
            }
            pairs.push((i, j));
        }
    }
    for pose in poses {
        for id in pose.keys() {
            if !left.contains_key(id.as_str()) && !right.contains_key(id.as_str()) {
                return Err(format!("Unknown pose parameter {id}"));
            }
        }
    }

    validate_ids(&reference, &exported, ids)?;
    let source = index(reference.art_meshes.iter().map(|m| ids.resolve(&m.id)), "mapped mesh")?;
    let target = index(exported.art_meshes.iter().map(|m| m.id.as_str()), "exported mesh")?;
    report.missing = differences(&source, &target);
    report.added = differences(&target, &source);
    let mut matched = Vec::new();
    for (id, i) in source {
        let Some(&j) = target.get(id) else { continue };
        let a = reference.art_meshes.get(i).ok_or("Missing reference mesh")?;
        let b = exported.art_meshes.get(j).ok_or("Missing exported mesh")?;
        if a.vertex_count == 0 || a.vertex_count != b.vertex_count || a.indices != b.indices {
            report.topology.push(id.to_owned());
            continue;
        }
        matched.push((
            i,
            j,
            MeshDelta {
                id: id.to_owned(),
                reference_id: a.id.clone(),
                vertices: a.vertex_count,
                poses_compared: 0,
                max_px: 0.0,
                pose: 0,
                vertex: 0,
                axis: 'X',
                signed_px: 0.0,
            },
        ));
    }
    let mut a = Puppet::new(reference);
    let mut b = Puppet::new(exported);
    let empty = Pose::new();
    for n in 0..report.poses {
        let pose = poses.get(n).unwrap_or(&empty);
        frame(&mut a, &defaults, pose)?;
        frame(&mut b, &defaults, pose)?;
        for &(i, j) in &pairs {
            if !a.value(i).is_finite() || a.value(i) != b.value(j) {
                let id = a.model().parameters.get(i).map_or("", |p| &p.id);
                return Err(format!("Pose {n} resolves to different values for {id}"));
            }
        }
        // A drawable with zero opacity still carries geometry, e.g. a mask.
        // Disabled drawables can retain an old frame. Do not count those.
        let x: HashMap<_, _> = a.drawables().map(|d| (d.mesh, d.positions)).collect();
        let y: HashMap<_, _> = b.drawables().map(|d| (d.mesh, d.positions)).collect();
        for (i, j, row) in &mut matched {
            let (Some(&before), Some(&after)) = (x.get(i), y.get(j)) else {
                continue;
            };
            row.poses_compared += 1;
            if before.len() != after.len()
                || before.len() != (row.vertices as usize).saturating_mul(2)
            {
                return Err(format!("Incomplete vertex data for {}", row.id));
            }
            for (k, (&u, &v)) in before.iter().zip(after).enumerate() {
                let signed = (v - u) * ppu;
                if !signed.is_finite() {
                    return Err(format!("Invalid vertex position for {}", row.id));
                }
                if signed.abs() > row.max_px {
                    row.max_px = signed.abs();
                    row.pose = n;
                    row.vertex = k / 2;
                    row.axis = if k % 2 == 0 { 'X' } else { 'Y' };
                    row.signed_px = signed;
                }
            }
        }
    }
    for (_, _, row) in matched {
        if row.poses_compared < report.poses {
            report.inactive.push(row.id.clone());
        }
        if row.poses_compared > 0 {
            report.vertices += row.vertices as usize;
            report.meshes.push(row);
        }
    }
    report.meshes.sort_by(|a, b| b.max_px.total_cmp(&a.max_px));
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ayatsuri_format::model::{ArtMesh, BindingAxis, Parameter};

    fn rig() -> Model {
        let mut model = Model::new();
        model.canvas.pixels_per_unit = 8.0;
        model.art_meshes.push(ArtMesh {
            id: "Mesh".into(),
            parent_part: None,
            parent_deformer: None,
            visible: true,
            enabled: true,
            texture: 0,
            flags: 0,
            blend: Default::default(),
            vertex_count: 3,
            uvs: vec![0.; 6],
            indices: vec![0, 1, 2],
            masks: vec![],
            clip_group: None,
            clip_inherit: false,
            binding: Default::default(),
            opacities: vec![0.],
            draw_orders: vec![500.],
            positions: vec![0., 0., 1., 0., 0., 1.],
            blend_shapes: vec![],
            multiply: vec![],
            screen: vec![],
            skin: None,
        });
        model
    }

    fn moving() -> Model {
        let mut m = rig();
        for id in ["Turn", "Other"] {
            m.parameters.push(Parameter {
                id: id.into(),
                min: 0.,
                max: 1.,
                default: 0.,
                repeat: false,
                decimals: 3,
                blend_shape: false,
            });
        }
        let mesh = &mut m.art_meshes[0];
        mesh.binding.axes.push(BindingAxis { parameter: 0, keys: vec![0., 1.] });
        mesh.positions.extend([0., 0., 1., 0., 1., 1.]);
        mesh.opacities.push(0.);
        mesh.draw_orders.push(500.);
        m
    }

    #[test]
    fn pose_file_rejects_duplicates_before_any_value_can_be_replaced() {
        for input in [
            r#"[{"Turn":1,"Turn":0}]"#,
            r#"[{"Turn":0,"Turn":1}]"#,
            r#"[{},{"Turn":4,"Turn":0}]"#,
            r#"[{"Turn":1,"\u0054urn":1}]"#,
        ] {
            let err = parse_poses(input.as_bytes()).unwrap_err();
            assert!(err.contains("Duplicate pose parameter") && err.contains("Turn"), "{err}");
        }
        for invalid in ["[]", "{}", "[[]]", "[null]", r#"[{"Turn":"high"}]"#] {
            assert!(parse_poses(invalid.as_bytes()).is_err());
        }
        let poses = parse_poses(b"\xef\xbb\xbf[{}, {\"Turn\":1}, {\"Turn\":0}]").unwrap();
        assert_eq!(
            poses,
            [Pose::new(), Pose::from([("Turn".into(), 1.)]), Pose::from([("Turn".into(), 0.)])]
        );
    }

    #[test]
    fn unused_map_rows_unknown_targets_and_collisions_cannot_pass() {
        let mut named = rig();
        named.art_meshes[0].id = "Named".into();
        let row = |a: &str, b: &str| (a.to_string(), b.to_string());
        let bad = MeshIdMap::new([row("Unused", "Absent")]).unwrap();
        assert!(compare(rig(), rig(), &bad, &[]).is_err());
        for rows in [
            vec![row("Typo", "Named")],
            vec![row("Mesh", "Typo")],
            vec![row("Mesh", "Named"), row("Unused", "Absent")],
        ] {
            let ids = MeshIdMap::new(rows).unwrap();
            assert!(compare(rig(), named.clone(), &ids, &[]).is_err());
        }
        let ids = MeshIdMap::new([row("Mesh", "Named")]).unwrap();
        let mut both = named.clone();
        both.art_meshes.push(rig().art_meshes.remove(0));
        assert!(compare(rig(), both.clone(), &ids, &[]).is_err());
        assert!(compare(both, named, &ids, &[]).is_err());
    }

    #[test]
    fn transparent_mesh_uses_exact_axis_boundary_and_worst_vertex() {
        let ids = MeshIdMap::default();
        let mut b = rig();
        b.art_meshes[0].positions[0] = 0.125;
        b.art_meshes[0].positions[1] = 0.125;
        let r = compare(rig(), b.clone(), &ids, &[]).unwrap();
        assert_eq!(r.meshes[0].max_px, 1.);
        assert_eq!(r.warnings().count(), 0);
        b.art_meshes[0].positions[5] = 0.75;
        let r = compare(rig(), b, &ids, &[]).unwrap();
        let actual = r.warnings().next().unwrap();
        assert_eq!((actual.axis, actual.vertex, actual.signed_px), ('Y', 2, -2.));
    }

    #[test]
    fn pose_values_follow_parameters_by_id_and_reset_between_samples() {
        let mut b = moving();
        b.parameters.swap(0, 1);
        b.parameters[1].default = 1.;
        b.art_meshes[0].binding.axes[0].parameter = 1;
        let poses = [Pose::from([("Turn".into(), 1.)]), Pose::new()];
        let r = compare(moving(), b.clone(), &Default::default(), &poses).unwrap();
        assert_eq!(r.changed_defaults, ["Turn"]);
        assert_eq!(r.meshes[0].max_px, 0.);
        b.art_meshes[0].positions[4] = 0.25;
        let r = compare(moving(), b, &Default::default(), &poses).unwrap();
        let row = r.warnings().next().unwrap();
        assert_eq!((row.pose, row.axis, row.vertex, row.max_px), (1, 'X', 2, 2.));
    }

    #[test]
    fn renamed_reordered_and_added_meshes_are_distinct_from_drift() {
        let mut output = rig();
        let mut extra = output.art_meshes[0].clone();
        extra.id = "New".into();
        extra.positions[1] = 7.;
        output.art_meshes[0].id = "Named".into();
        output.art_meshes.insert(0, extra);
        let ids = MeshIdMap::new([("Mesh".into(), "Named".into())]).unwrap();
        let r = compare(rig(), output.clone(), &ids, &[]).unwrap();
        assert!(!r.incomplete());
        assert_eq!((r.meshes.len(), r.vertices, r.warnings().count()), (1, 3, 0));
        assert_eq!(r.added, ["New"]);
        assert_eq!(r.meshes[0].reference_id, "Mesh");
        let r = compare(rig(), output, &Default::default(), &[]).unwrap();
        assert!(r.incomplete() && r.meshes.is_empty());
        assert_eq!(r.missing, ["Mesh"]);
    }

    #[test]
    fn topology_and_disabled_meshes_cannot_silently_pass() {
        let mut b = rig();
        b.art_meshes[0].indices.swap(0, 1);
        let r = compare(rig(), b, &Default::default(), &[]).unwrap();
        assert!(r.incomplete());
        assert_eq!(r.topology, ["Mesh"]);
        let mut b = rig();
        b.art_meshes[0].visible = false;
        let r = compare(rig(), b, &Default::default(), &[]).unwrap();
        assert!(r.incomplete() && r.meshes.is_empty());
        assert_eq!(r.inactive, ["Mesh"]);
    }

    #[test]
    fn bad_input_never_reports_zero_error() {
        let reject = |b| assert!(compare(rig(), b, &Default::default(), &[]).is_err());
        let mut b = rig();
        b.canvas.origin_y = 1.;
        reject(b);
        let mut b = rig();
        b.art_meshes[0].positions[1] = f32::NAN;
        reject(b);
        let mut b = rig();
        b.art_meshes.push(b.art_meshes[0].clone());
        reject(b);
        let mut b = moving();
        b.parameters[1].id = "Turn".into();
        reject(b);
        for (id, value) in [("Turn", 2.), ("Typo", 0.), ("Turn", f32::NAN)] {
            let pose = Pose::from([(id.into(), value)]);
            assert!(compare(moving(), moving(), &Default::default(), &[pose]).is_err());
        }
    }

    #[test]
    fn one_sided_controls_default_independently_and_can_be_exercised() {
        let r = compare(rig(), moving(), &Default::default(), &[]).unwrap();
        assert_eq!(r.added_parameters, ["Other", "Turn"]);
        assert_eq!(r.meshes[0].max_px, 0.);
        let pose = Pose::from([("Turn".into(), 1.)]);
        let r = compare(rig(), moving(), &Default::default(), &[pose]).unwrap();
        assert_eq!(r.meshes[0].max_px, 8.);
        assert_eq!(r.warnings().count(), 1);
    }
}
