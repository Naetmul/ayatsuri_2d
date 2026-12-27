use super::{Cmo3, Patched, curved_model, from_cmo3, gradient_model, patch_project, written};
use ayatsuri_core::{
    edit::{self, Target},
    visibility::{self, Options},
};
use ayatsuri_format::model::{DeformerKind, flags};

fn parameter(c: &mut Cmo3) -> usize {
    let p =
        edit::create_parameter(&mut c.imported.model, "ParamVisible".into(), -2., -2., 2.).unwrap();
    c.param_names.push("Visibility".into());
    p
}

fn roundtrip(c: &Cmo3, source: &[u8]) -> Cmo3 {
    let bytes = match patch_project(c, source) {
        Patched::Done { bytes, changed } => {
            assert!(changed > 0);
            bytes
        }
        Patched::Rebuild(why) => panic!("unexpected rebuild: {why}"),
    };
    let saved = from_cmo3(&bytes, "curve").unwrap();
    let Patched::Done { bytes: again, changed: 0 } = patch_project(&saved, &bytes) else {
        panic!("second save changed the project")
    };
    assert!(bytes == again);
    assert_eq!(saved.imported.textures, c.imported.textures);
    saved
}

fn runtime_copy(m: &ayatsuri_format::model::Model) -> ayatsuri_format::model::Model {
    crate::from_moc3(&crate::to_moc3(m, crate::ExportVersion::V5_00).unwrap()).unwrap()
}

#[test]
fn existing_parameter_range_and_visibility_keys_save_in_one_patch() {
    let mut input = gradient_model();
    let p = edit::create_parameter(&mut input.model, "Control".into(), 0., 0., 1.).unwrap();
    let (source, _) = written(&input);
    for fade in [false, true] {
        let mut c = from_cmo3(&source, "range").unwrap();
        let m = &mut c.imported.model;
        m.parameters[p].min = -1.;
        let target = Target::ArtMesh(0);
        if fade {
            visibility::bind(m, &[target], p, Options::default()).unwrap();
        } else {
            assert!(edit::add_keys(m, target, p, &[-1., 1.]));
        }
        let saved = roundtrip(&c, &source);
        for m in [&saved.imported.model, &runtime_copy(&saved.imported.model)] {
            assert_eq!(m.parameters[p].min, -1.);
            assert_eq!(m.parameters[p].default, 0.);
            assert_eq!(m.art_meshes[0].binding.axes[0].keys, [-1., 1.]);
            assert_eq!(m.art_meshes[0].opacities, [1., if fade { 0. } else { 1. }]);
        }
        c.imported.model.parameters[p].repeat = true;
        assert!(matches!(patch_project(&c, &source), Patched::Rebuild(_)));
    }
}

#[test]
fn precise_mask_endpoints_survive_project_and_runtime_export() {
    for (decimals, gap) in [(2, 0.004), (3, 0.0005), (3, 0.004)] {
        let mut input = gradient_model();
        let p = edit::create_parameter(&mut input.model, "Control".into(), 0., 0., 1.).unwrap();
        input.model.parameters[p].decimals = decimals;
        let (source, _) = written(&input);
        for show_at_max in [false, true] {
            let mut c = from_cmo3(&source, "mask").unwrap();
            let near = |v| if show_at_max { v } else { 1. - v };
            let options =
                Options { show_at_max, collapse_from: Some(near(gap)), ..Default::default() };
            let change =
                visibility::bind(&mut c.imported.model, &[Target::ArtMesh(0)], p, options).unwrap();
            let saved = roundtrip(&c, &source);
            for m in [runtime_copy(&saved.imported.model), saved.imported.model] {
                assert_eq!(m.parameters[p].decimals, decimals);
                assert_eq!(m.art_meshes[0].binding.axes[0].keys[1], change.collapse_from.unwrap());
                let mut puppet = ayatsuri_core::Puppet::new(m);
                for v in [near(1.), change.collapse_from.unwrap(), near(0.), near(1.)] {
                    puppet.set_value(p, v);
                    puppet.update();
                    let a = puppet.drawables().next().unwrap();
                    let pinned =
                        a.positions.as_chunks::<2>().0.iter().all(|p| p == &a.positions[..2]);
                    assert_eq!(pinned, v == near(0.));
                    assert!((a.opacity - near(v)).abs() < 1e-6);
                }
            }
        }
    }
}

fn pose(model: &ayatsuri_format::model::Model, shape: f32, visibility: f32) -> (f32, Vec<f32>) {
    let mut puppet = ayatsuri_core::Puppet::new(model.clone());
    for (i, p) in model.parameters.iter().enumerate() {
        match p.id.as_str() {
            "Shape" => puppet.set_value(i, shape),
            "ParamVisible" => puppet.set_value(i, visibility),
            _ => (),
        }
    }
    puppet.update();
    let a = puppet.drawables().next().unwrap();
    (a.opacity, a.positions.to_vec())
}

#[test]
fn blend_shape_opacity_fades_after_morphing_and_keeps_motion_in_each_space() {
    use ayatsuri_format::model::BlendShape;
    for space in ["root", "warp", "rotation"] {
        let mut input = gradient_model();
        let m = &mut input.model;
        let p = edit::create_parameter(m, "Shape".into(), 0., 0., 1.).unwrap();
        m.parameters[p].blend_shape = true;
        if space == "warp" {
            let d = edit::create_warp_deformer(m, &[0], 2, 2, "Lattice".into()).unwrap();
            let DeformerKind::Warp(w) = &mut m.deformers[d].kind else { unreachable!() };
            w.positions[8] += 0.08;
        } else if space == "rotation" {
            let d = edit::create_rotation_deformer(m, &[0], None, "Rotate".into()).unwrap();
            let DeformerKind::Rotation(r) = &mut m.deformers[d].kind else { unreachable!() };
            r.angles[0] = 20.;
            r.scales[0] = 1.3;
        }
        let a = &mut m.art_meshes[0];
        a.opacities = vec![0.4];
        let mut positions = a.positions.clone();
        positions[0] += 0.05;
        a.blend_shapes.push(BlendShape {
            parameter: p as u32,
            keys: vec![1.],
            opacities: vec![0.9],
            positions,
            ..Default::default()
        });
        let (source, _) = written(&input);
        for show_at_max in [false, true] {
            let mut c = from_cmo3(&source, "opacity").unwrap();
            let original = c.imported.model.clone();
            let param = parameter(&mut c);
            let targets = [Target::ArtMesh(0)];
            let opt = Options { show_at_max, ..Default::default() };
            let preview = visibility::preview(&c.imported.model, &targets, param, opt).unwrap();
            assert_eq!(preview.opacity_parents, 1);
            assert_eq!(visibility::bind(&mut c.imported.model, &targets, param, opt), Ok(preview));
            assert_eq!(
                visibility::preview(&c.imported.model, &targets, param, opt),
                Err(visibility::Error::Bound)
            );
            let saved = roundtrip(&c, &source);
            let moc = runtime_copy(&saved.imported.model);
            let visible = if show_at_max { 2. } else { -2. };
            for m in [&c.imported.model, &saved.imported.model, &moc] {
                for shape in [0., 0.5, 1.] {
                    let (alpha, points) = pose(&original, shape, 0.);
                    assert!((alpha - (0.4 + 0.5 * shape)).abs() < 1e-5);
                    for (v, gain) in [(visible, 1.), (0., 0.5), (-visible, 0.)] {
                        let (opacity, posed) = pose(m, shape, v);
                        assert!(
                            (opacity - alpha * gain).abs() < 1e-5,
                            "{space} {shape} {v} {opacity}"
                        );
                        assert_eq!(points.len(), posed.len());
                        assert!(
                            points.iter().zip(&posed).all(|(x, y)| (x - y).abs() < 1e-5),
                            "{space}: {points:?} vs {posed:?}"
                        );
                    }
                }
            }
            let parent = c.imported.model.art_meshes[0].parent_deformer.unwrap() as usize;
            c.imported.model.deformers[parent].enabled = false;
            assert!(matches!(patch_project(&c, &source), Patched::Rebuild(_)));
        }
    }
}

#[test]
fn opacity_parent_keeps_the_blended_deformer_and_its_child_together() {
    use ayatsuri_format::model::BlendShape;
    for warp in [false, true] {
        let mut input = gradient_model();
        let m = &mut input.model;
        let p = edit::create_parameter(m, "Shape".into(), 0., 0., 1.).unwrap();
        m.parameters[p].blend_shape = true;
        let i = if warp {
            edit::create_warp_deformer(m, &[0], 2, 2, "Rig".into()).unwrap()
        } else {
            edit::create_rotation_deformer(m, &[0], None, "Rig".into()).unwrap()
        };
        let d = &mut m.deformers[i];
        let mut shape = BlendShape {
            parameter: p as u32,
            keys: vec![1.],
            opacities: vec![0.9],
            ..Default::default()
        };
        match &mut d.kind {
            DeformerKind::Warp(w) => {
                w.opacities[0] = 0.4;
                shape.positions = w.positions.clone();
                shape.positions[8] += 0.04;
            }
            DeformerKind::Rotation(r) => {
                r.opacities[0] = 0.4;
                shape.angles = vec![20.];
            }
            _ => unreachable!(),
        }
        d.blend_shapes.push(shape);
        let (source, _) = written(&input);
        let mut c = from_cmo3(&source, "deformer").unwrap();
        let original = c.imported.model.clone();
        let param = parameter(&mut c);
        visibility::bind(&mut c.imported.model, &[Target::Deformer(i)], param, Options::default())
            .unwrap();
        let saved = roundtrip(&c, &source);
        let moc = runtime_copy(&saved.imported.model);
        for m in [&c.imported.model, &saved.imported.model, &moc] {
            assert_eq!(m.deformers.len(), 2);
            assert_eq!(m.art_meshes[0].parent_deformer, Some(1));
            assert_eq!(m.deformers[1].parent_deformer, Some(0));
            for shape in [0., 1.] {
                let (alpha, points) = pose(&original, shape, -2.);
                assert!((alpha - (0.4 + 0.5 * shape)).abs() < 1e-5);
                for (v, gain) in [(-2., 1.), (0., 0.5), (2., 0.)] {
                    let (opacity, pos) = pose(m, shape, v);
                    assert!((opacity - alpha * gain).abs() < 1e-5);
                    assert_eq!(pos.len(), points.len());
                    assert!(points.iter().zip(&pos).all(|(a, b)| (a - b).abs() < 1e-5));
                }
            }
        }
    }
}

#[test]
fn opacity_parent_preserves_extended_morph_positions_and_invalidates_moved_parent() {
    let mut input = curved_model();
    let m = &mut input.model;
    let p = edit::create_parameter(m, "Shape".into(), 0., 0., 1.).unwrap();
    m.parameters[p].blend_shape = true;
    let mesh = &mut m.art_meshes[0];
    mesh.blend_shapes.push(ayatsuri_format::model::BlendShape {
        parameter: p as u32,
        keys: vec![1.],
        opacities: vec![0.4],
        ..Default::default()
    });
    let source = super::super::write::with_extended_morphs(&super::Cmo3Export {
        name: "morph",
        model: &input.model,
        textures: &input.textures,
        param_names: &[],
        part_names: &input.part_names,
        mesh_names: &input.mesh_names,
        deformer_names: &[],
        param_groups: &[],
        editing: Default::default(),
    })
    .unwrap();
    let mut c = from_cmo3(&source, "morph").unwrap();
    assert_eq!(c.imported.model.art_meshes[0].binding.keyform_count(), 3);
    let mut original = c.imported.model.clone();
    assert_eq!(c.saved_curves.apply(&mut original), 1);
    let param = parameter(&mut c);
    visibility::bind(&mut c.imported.model, &[Target::ArtMesh(0)], param, Options::default())
        .unwrap();
    let saved = roundtrip(&c, &source);
    let mut live = c.imported.model.clone();
    let mut reopened = saved.imported.model.clone();
    assert_eq!(c.saved_curves.apply(&mut live), 1);
    assert_eq!(saved.saved_curves.apply(&mut reopened), 1);
    for m in [live, reopened] {
        let mesh = &m.art_meshes[0];
        assert_eq!(mesh.binding.keyform_count(), 13);
        let before = &original.art_meshes[0];
        assert_eq!(mesh.positions.len(), before.positions.len());
        assert!(mesh.positions.iter().zip(&before.positions).all(|(a, b)| (a - b).abs() < 1e-5));
        assert!((pose(&m, 1., -2.).0 - 0.4).abs() < 1e-5);
        assert_eq!(pose(&m, 1., 2.).0, 0.);
    }
    let DeformerKind::Rotation(r) = &mut c.imported.model.deformers[0].kind else { unreachable!() };
    r.angles[0] = 1.;
    assert_eq!(c.saved_curves.apply(&mut c.imported.model), 0);
    assert!(matches!(patch_project(&c, &source), Patched::Rebuild(_)));
}

#[test]
fn sampled_visibility_axis_preserves_all_anchors_and_rejects_a_moved_vertex() {
    let mut imported = curved_model();
    let mesh = &mut imported.model.art_meshes[0];
    mesh.opacities = vec![0.4, 0.5, 0.9];
    mesh.draw_orders = vec![400., 401., 406.];
    mesh.multiply = [0.5, 0.6, 0.4].repeat(3);
    mesh.screen = [0.1, 0.2, 0.4].repeat(3);
    let (source, _) = written(&imported);
    let mut c = from_cmo3(&source, "curve").unwrap();
    let mut before = c.imported.model.clone();
    assert_eq!(c.saved_curves.apply(&mut before), 1);
    let old = &before.art_meshes[0];
    let p = parameter(&mut c);
    visibility::bind(
        &mut c.imported.model,
        &[Target::ArtMesh(0)],
        p,
        Options { show_at_max: true, collapse_from: Some(-1.), fade_additive: false },
    )
    .unwrap();
    let saved = roundtrip(&c, &source);
    let sparse = &saved.imported.model.art_meshes[0];
    assert_eq!(sparse.binding.axes[0].keys, [-30., 0., 30.]);
    assert_eq!(sparse.binding.axes[1].keys, [-2., -1., 2.]);
    assert_eq!(sparse.opacities, [0., 0., 0., 0.1, 0.125, 0.225, 0.4, 0.5, 0.9]);
    assert_eq!(sparse.draw_orders, [400., 401., 406.].repeat(3));
    let mut export = c.imported.model.clone();
    let mut reopened = saved.imported.model.clone();
    assert_eq!(c.saved_curves.apply(&mut export), 1);
    assert_eq!(saved.saved_curves.apply(&mut reopened), 1);
    let m = &export.art_meshes[0];
    assert_eq!(m.binding.axes[0].keys.len(), 13);
    assert_eq!(m.opacities.len(), 39);
    let width = old.vertex_count as usize * 2;
    for (source, hidden) in old.positions.chunks_exact(width).zip(m.positions.chunks_exact(width)) {
        let points = source.as_chunks::<2>().0;
        for axis in 0..2 {
            let mean = points.iter().map(|p| f64::from(p[axis])).sum::<f64>() / points.len() as f64;
            assert!((f64::from(hidden[axis]) - mean).abs() < 1e-6);
        }
        assert!(hidden.as_chunks::<2>().0.iter().all(|p| p == &hidden[..2]));
    }
    assert_eq!(&m.positions[old.positions.len()..], old.positions.repeat(2));
    assert_eq!(&m.opacities[26..], old.opacities);
    assert_eq!(m.multiply, old.multiply.repeat(3));
    assert_eq!(m.screen, old.screen.repeat(3));
    assert_eq!(m.positions, reopened.art_meshes[0].positions);
    assert_eq!(m.opacities, reopened.art_meshes[0].opacities);
    c.imported.model.art_meshes[0].positions[0] += 0.125;
    assert_eq!(c.saved_curves.apply(&mut c.imported.model), 0);
    assert!(matches!(patch_project(&c, &source), Patched::Rebuild(_)));
}

#[test]
fn collapsed_rotation_offsets_keep_source_units_until_a_vertex_is_edited() {
    let mut input = gradient_model();
    let m = &mut input.model;
    m.canvas.pixels_per_unit = 10.;
    edit::create_rotation_deformer(m, &[0], None, "Spin".into()).unwrap();
    m.art_meshes[0].positions = vec![0.1, 0., 0.3, 0., 0.3, 0.4, 0.2, 0.4];
    let (source, _) = written(&input);
    let mut c = from_cmo3(&source, "offset").unwrap();
    let p = parameter(&mut c);
    let opt = Options { collapse_from: Some(1.), ..Default::default() };
    visibility::bind(&mut c.imported.model, &[Target::ArtMesh(0)], p, opt).unwrap();
    let saved = roundtrip(&c, &source);
    let mut edited = c.imported.model.clone();
    let mut reopened = saved.imported.model.clone();
    c.saved_curves.apply(&mut edited);
    saved.saved_curves.apply(&mut reopened);
    let positions = &edited.art_meshes[0].positions;
    assert_eq!(positions, &reopened.art_meshes[0].positions);
    assert_eq!(&positions[16..], [2.25, 2.].repeat(4));
    let mesh = &mut c.imported.model.art_meshes[0];
    mesh.positions[16] = mesh.positions[16].next_up();
    let changed = mesh.positions.clone();
    c.saved_curves.apply(&mut c.imported.model);
    assert_eq!(c.imported.model.art_meshes[0].positions, changed);
}

#[test]
fn regular_key_command_tiles_curves_without_fading() {
    let (source, _) = written(&curved_model());
    let mut c = from_cmo3(&source, "curve").unwrap();
    let p = parameter(&mut c);
    assert!(edit::add_keys(&mut c.imported.model, Target::ArtMesh(0), p, &[-1., 0., 0.75, 1.]));
    let mut saved = roundtrip(&c, &source);
    assert_eq!(saved.saved_curves.apply(&mut saved.imported.model), 1);
    assert_eq!(saved.imported.model.art_meshes[0].opacities, vec![1.; 52]);
}

#[test]
fn warp_and_rotation_opacity_survive_source_patch() {
    for warp in [true, false] {
        let mut imported = gradient_model();
        if warp {
            edit::create_warp_deformer(&mut imported.model, &[0], 2, 2, "Warp".into()).unwrap();
        } else {
            edit::create_rotation_deformer(&mut imported.model, &[0], None, "Spin".into()).unwrap();
        }
        let (source, _) = written(&imported);
        let mut c = from_cmo3(&source, "curve").unwrap();
        let p = parameter(&mut c);
        let opt = Options { collapse_from: warp.then_some(1.), ..Default::default() };
        let change =
            visibility::bind(&mut c.imported.model, &[Target::Deformer(0)], p, opt).unwrap();
        assert_eq!(change.meshes, 1);
        let saved = roundtrip(&c, &source);
        let d = &saved.imported.model.deformers[0];
        match &d.kind {
            DeformerKind::Warp(w) => {
                assert_eq!(w.opacities, [1., 0.25, 0.]);
                let width = w.positions.len() / 3;
                let points = &w.positions[2 * width..];
                assert!(points.as_chunks::<2>().0.iter().all(|p| p == &points[..2]));
            }
            DeformerKind::Rotation(r) => {
                assert_eq!(r.opacities, [1., 0.]);
                assert_eq!(r.angles[0], r.angles[1]);
            }
            _ => panic!("wrong kind"),
        }
    }
}

#[test]
fn nested_shadows_reuse_original_samples_and_patch_both_axes_in_one_save() {
    use visibility::Operation::Create;
    for shared in [false, true] {
        let mut imported = curved_model();
        let mut masks = vec![0u32];
        for id in ["Other", "Constant", "Shade"] {
            let mut copy = imported.model.art_meshes[0].clone();
            copy.id = id.into();
            if id == "Shade" {
                copy.masks = masks.clone();
                copy.flags |= flags::BLEND_MULTIPLICATIVE;
                copy.opacities = vec![0.15, 0.5, 0.25];
            } else if id != "Constant" || shared {
                masks.push(imported.model.art_meshes.len() as u32);
            }
            edit::insert_art_mesh(&mut imported.model, copy, None, None);
            imported.mesh_names.push(id.into());
        }
        let (source, _) = written(&imported);
        let mut c = from_cmo3(&source, "curve").unwrap();
        let p = parameter(&mut c);
        let q = edit::create_parameter(&mut c.imported.model, "Second".into(), 0., 0., 1.).unwrap();
        c.param_names.push("Second".into());
        for (step, axis) in [p, q].into_iter().enumerate() {
            let m = &mut c.imported.model;
            let shade = m.art_meshes.iter().find(|a| a.id == "Shade").unwrap();
            let target = Target::ArtMesh(shade.masks[step] as usize);
            let options = Options {
                show_at_max: step == 1,
                collapse_from: (step == 0).then_some(1.5),
                fade_additive: false,
            };
            let changes =
                visibility::bind(m, &[target], axis, Create { options, fade_multiply: true })
                    .unwrap();
            for (k, i) in changes.split.into_iter().enumerate() {
                c.imported.mesh_names.insert(i + k, format!("Shadow {step} {k}"));
            }
        }
        let saved = roundtrip(&c, &source);
        let mut direct = c.imported.model.clone();
        let mut reopened = saved.imported.model.clone();
        let expected = if shared { 7 } else { 6 };
        assert_eq!(direct.art_meshes.len(), expected);
        assert_eq!(c.saved_curves.apply(&mut direct), expected);
        assert_eq!(saved.saved_curves.apply(&mut reopened), expected);
        assert_eq!(direct.art_meshes.len(), reopened.art_meshes.len());
        for (a, b) in direct.art_meshes.iter().zip(&reopened.art_meshes) {
            assert_eq!(a.id, b.id);
            assert_eq!(a.masks, b.masks);
            assert_eq!(a.binding, b.binding);
            assert_eq!(a.positions, b.positions);
            assert_eq!(a.opacities, b.opacities);
            if !a.masks.is_empty() {
                assert_eq!(a.opacities.len(), 13 * 3 * 2);
            }
        }
        let mut broken = c;
        let copy = broken
            .imported
            .model
            .art_meshes
            .iter_mut()
            .find(|x| !x.masks.is_empty() && x.id != "Shade")
            .unwrap();
        copy.opacities[0] += 0.02;
        assert!(matches!(patch_project(&broken, &source), Patched::Rebuild(_)));
    }
}

#[test]
fn additive_pair_shares_artwork_and_keeps_the_other_mask() {
    shared_mask_roundtrip(false);
}

#[test]
fn multiply_pair_keeps_curved_keys_and_hands_off_at_the_last_full_size_key() {
    shared_mask_roundtrip(true);
}

fn shared_mask_roundtrip(multiply: bool) {
    let mut imported = curved_model();
    for id in ["Other", "Glow"] {
        let mut copy = imported.model.art_meshes[0].clone();
        copy.id = id.into();
        if id == "Glow" {
            copy.masks = vec![0, 1];
            copy.flags |=
                if multiply { flags::BLEND_MULTIPLICATIVE } else { flags::BLEND_ADDITIVE };
            copy.opacities = vec![0.15, 0.5, 0.25];
        }
        edit::insert_art_mesh(&mut imported.model, copy, None, None);
        imported.mesh_names.push(id.into());
    }
    let (source, _) = written(&imported);
    let mut c = from_cmo3(&source, "curve").unwrap();
    let p = parameter(&mut c);
    let effect = c.imported.model.art_meshes.iter().position(|a| a.masks.len() == 2).unwrap();
    let mask = c.imported.model.art_meshes[effect].masks[0] as usize;
    let changes = visibility::bind(
        &mut c.imported.model,
        &[Target::ArtMesh(mask)],
        p,
        visibility::Operation::Create {
            options: Options {
                collapse_from: Some(1.5),
                fade_additive: !multiply,
                ..Default::default()
            },
            fade_multiply: multiply,
        },
    )
    .unwrap();
    assert_eq!(changes.split, [effect]);
    c.imported.mesh_names.insert(effect, "Masked light".into());
    assert_eq!(visibility::mask_source(&c.imported.model, effect), Some(effect + 1));
    let saved = roundtrip(&c, &source);
    assert_eq!(saved.imported.model.art_meshes.len(), 4);
    assert_eq!(saved.imported.mesh_names[effect], "Masked light");
    assert_eq!(visibility::mask_source(&saved.imported.model, effect), Some(effect + 1));
    let mut edited = c.imported.model.clone();
    let mut reopened = saved.imported.model.clone();
    assert_eq!(c.saved_curves.apply(&mut edited), 4);
    assert_eq!(saved.saved_curves.apply(&mut reopened), 4);
    for (a, b) in edited.art_meshes.iter().zip(&reopened.art_meshes) {
        assert_eq!(a.id, b.id);
        assert_eq!(a.masks, b.masks);
        assert_eq!(a.positions, b.positions);
        assert_eq!(a.opacities, b.opacities);
    }
    let pair = &reopened.art_meshes[effect..=effect + 1];
    assert_eq!(pair[0].masks, pair[1].masks[1..]);
    for (i, (&a, &b)) in pair[0].opacities.iter().zip(&pair[1].opacities).enumerate() {
        assert!((a + b - pair[1].opacities[i % 13]).abs() < 1e-6);
        if multiply {
            assert_eq!(if i < 13 { a } else { b }, 0.);
        }
    }
}
