//! SLA-67 offline acceptance tests: compile the real *The Last Drop*
//! fixtures into reusable Blender objects with zero executable content,
//! idempotent recompilation, and unmodified source assets. No `blender`
//! binary is required; the trusted loader is validated statically.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use sha2::{Digest, Sha256};
use slate_domain::{
    evaluate_shot_pose, validate_shot, GeometryDef, ShotDocument, ShotValidationLimits,
};
use slate_media::{
    compile_into, to_blender_payload_json, AssetCatalog, BlenderCompileError,
    BlenderObjectRegistry, BlenderSceneCompiler, CompiledMeshKind, SourceAssetCatalog,
    TRUSTED_BLENDER_LOADER_PY,
};
use slate_workflow::validate_shot_json;

const SHOT1: &str = "valid-shot-01-opening.json";
const SHOT2: &str = "valid-shot-02-descent-contact.json";
const SHOT3: &str = "valid-shot-03-payoff-hold.json";
const INVALIDS: [&str; 4] = [
    "invalid-unknown-asset.json",
    "invalid-unsupported-operation.json",
    "invalid-out-of-range-keyframe.json",
    "invalid-arbitrary-script.json",
];

fn fixture_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../docs/architecture/examples/shot-format")
}

fn fixture_raw(name: &str) -> String {
    let path = fixture_dir().join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("read {}: {e}", path.display()))
}

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn parse_valid(name: &str) -> ShotDocument {
    let raw = fixture_raw(name);
    validate_shot_json(&raw, "", &[], &ShotValidationLimits::default())
        .unwrap_or_else(|e| panic!("{name} must validate: {e}"))
}

/// Catalog hashes derived from the fixture bytes declaring each asset.
fn catalog_for(docs: &[&ShotDocument]) -> SourceAssetCatalog {
    let mut hashes: BTreeMap<String, String> = BTreeMap::new();
    for doc in docs {
        for entry in &doc.asset_manifest {
            hashes.entry(entry.asset_ref.clone()).or_insert_with(|| {
                let seed = format!("{}:{}", entry.asset_ref, doc.shot_id);
                sha256_hex(seed.as_bytes())
            });
        }
    }
    SourceAssetCatalog::from_entries(hashes)
}

fn all_docs() -> (ShotDocument, ShotDocument, ShotDocument) {
    (parse_valid(SHOT1), parse_valid(SHOT2), parse_valid(SHOT3))
}

fn approx(a: [f64; 3], b: [f64; 3]) -> bool {
    a.iter().zip(b.iter()).all(|(x, y)| (x - y).abs() <= 1e-9)
}

fn snapshot_fixture_hashes() -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for name in [SHOT1, SHOT2, SHOT3]
        .into_iter()
        .chain(INVALIDS.iter().copied())
    {
        out.insert(name.to_string(), sha256_hex(fixture_raw(name).as_bytes()));
    }
    out
}

#[test]
fn builds_chute_bead_basin_and_flower_from_real_fixtures() {
    let (doc1, doc2, doc3) = all_docs();
    let catalog = catalog_for(&[&doc1, &doc2, &doc3]);
    let mut registry = BlenderObjectRegistry::new();
    let scene = BlenderSceneCompiler::compile_into(&mut registry, &doc1, &catalog)
        .expect("shot 1 compiles");

    // Stable-ID objects for the benchmark subjects and their children.
    for node_id in [
        "node:chute",
        "node:chute-rail-left",
        "node:chute-rail-right",
        "node:bead",
        "node:basin",
        "node:basin-floor",
        "node:basin-wall-front",
        "node:flower",
        "node:flower-stem",
        "node:flower-hub",
        "node:flower-petal-1",
        "node:flower-petal-5",
    ] {
        let obj = scene
            .object(node_id)
            .unwrap_or_else(|| panic!("missing compiled object {node_id}"));
        assert_eq!(obj.blender_name, format!("slate_obj::{node_id}"));
        assert!(registry.object(node_id).is_some());
    }
    assert_eq!(scene.objects.len(), 19);
    assert_eq!(registry.objects.len(), 19);
    assert_eq!(
        scene
            .object("node:basin-floor")
            .unwrap()
            .parent_slate_id
            .as_deref(),
        Some("node:basin")
    );
    assert_eq!(
        scene
            .object("node:flower-petal-1")
            .unwrap()
            .parent_slate_id
            .as_deref(),
        Some("node:flower-hub")
    );

    // Primitive meshes: bead sphere, chute box, stem cylinder.
    let bead_mesh = scene
        .meshes
        .iter()
        .find(|m| m.slate_id == "node:bead")
        .expect("bead mesh");
    assert_eq!(bead_mesh.blender_name, "slate_mesh::node:bead");
    assert_eq!(bead_mesh.kind, CompiledMeshKind::Sphere { radius: 0.13 });
    assert_eq!(bead_mesh.asset_ref.as_deref(), Some("bead@3"));
    let chute_mesh = scene
        .meshes
        .iter()
        .find(|m| m.slate_id == "node:chute")
        .expect("chute mesh");
    assert_eq!(chute_mesh.kind.shape(), "box");
    let stem_mesh = scene
        .meshes
        .iter()
        .find(|m| m.slate_id == "node:flower-stem")
        .expect("stem mesh");
    assert_eq!(stem_mesh.kind.shape(), "cylinder");
    // Group nodes (basin, flower) carry no mesh of their own.
    assert!(scene.object("node:basin").unwrap().mesh_name.is_none());
    assert!(scene.object("node:flower").unwrap().mesh_name.is_none());

    // Materials, lights, camera.
    let material_names: BTreeSet<&str> = scene
        .materials
        .iter()
        .map(|m| m.blender_name.as_str())
        .collect();
    assert!(material_names.contains("slate_mat::mat:cobalt"));
    assert!(material_names.contains("slate_mat::mat:amber"));
    assert_eq!(scene.materials.len(), 6);
    let light_names: BTreeSet<&str> = scene
        .lights
        .iter()
        .map(|l| l.blender_name.as_str())
        .collect();
    assert!(light_names.contains("slate_light::light:key"));
    assert_eq!(scene.lights.len(), 3);
    assert_eq!(scene.camera.blender_name, "slate_cam::camera:shot");
    assert_eq!(scene.camera.slate_id, "camera:shot");
    assert_eq!(scene.camera.lens_mm, 35.0);
    assert_eq!(scene.camera.sensor_width_mm, 36.0);
    assert_eq!(scene.camera.clip_start, 0.1);
    assert_eq!(scene.camera.clip_end, 100.0);
    assert_eq!(
        (scene.camera.width_px, scene.camera.height_px),
        (1080, 1920)
    );
    assert_eq!(scene.stats.created, registry.total_datablocks());
    assert_eq!(scene.stats.total_objects, 19);

    // World transforms match evaluate_shot_pose at the start frame.
    let pose = evaluate_shot_pose(&doc1, doc1.frame_interval.start_frame).unwrap();
    for obj in &scene.objects {
        let expected = pose.world_location_of(&obj.slate_id).unwrap();
        assert!(
            approx(obj.world_location, expected),
            "world mismatch for {}: {:?} vs {:?}",
            obj.slate_id,
            obj.world_location,
            expected
        );
        let translation = [
            obj.world_matrix[0][3],
            obj.world_matrix[1][3],
            obj.world_matrix[2][3],
        ];
        assert!(
            approx(translation, expected),
            "matrix mismatch for {}",
            obj.slate_id
        );
    }
    // Bead waits above the chute in shot 1.
    assert!(approx(
        scene.object("node:bead").unwrap().world_location,
        [-0.82, 0.0, 0.62]
    ));

    // Shot 2 (descent/contact) and shot 3 (payoff) compile too.
    let scene2 = BlenderSceneCompiler::compile_into(&mut registry, &doc2, &catalog).unwrap();
    assert!(scene2.object("node:bead").is_some());
    assert!(scene2.object("node:flower").is_none());
    let pose2 = evaluate_shot_pose(&doc2, doc2.frame_interval.start_frame).unwrap();
    assert!(approx(
        scene2.object("node:bead").unwrap().world_location,
        pose2.world_location_of("node:bead").unwrap()
    ));
    let scene3 = BlenderSceneCompiler::compile_into(&mut registry, &doc3, &catalog).unwrap();
    assert!(scene3.object("node:flower").is_some());
    assert!(approx(
        scene3.object("node:bead").unwrap().world_location,
        [0.62, 0.0, -0.56]
    ));
    // Petal bloom channel is carried as data on the hub.
    let petal = scene3
        .keyframes
        .channels
        .iter()
        .find(|c| c.property == "petalOpeningAngleDeg")
        .expect("petal channel");
    assert_eq!(petal.slate_id, "node:flower-hub");
    assert_eq!(petal.keyframes.last().unwrap().frame, 359);
}

#[test]
fn recompilation_is_idempotent_and_never_duplicates_or_touches_sources() {
    let (doc1, doc2, doc3) = all_docs();
    let catalog = catalog_for(&[&doc1, &doc2, &doc3]);
    let files_before = snapshot_fixture_hashes();

    let mut registry = BlenderObjectRegistry::new();
    let first = BlenderSceneCompiler::compile_into(&mut registry, &doc1, &catalog).unwrap();
    assert!(first.stats.created > 0);
    let ids_after_first = (
        registry.object_ids(),
        registry.mesh_ids(),
        registry.material_ids(),
        registry.light_ids(),
        registry.camera_ids(),
    );
    let counts_after_first = (
        registry.objects.len(),
        registry.meshes.len(),
        registry.materials.len(),
        registry.lights.len(),
        registry.cameras.len(),
        registry.keyframes.len(),
    );
    let registry_after_first = registry.clone();
    let assets_after_first = registry.source_assets.clone();

    // Identical recompile: zero created, everything reused.
    let second = BlenderSceneCompiler::compile_into(&mut registry, &doc1, &catalog).unwrap();
    assert_eq!(second.stats.created, 0, "recompile must create nothing");
    assert_eq!(second.stats.updated, 0);
    assert!(second.stats.reused > 0);
    assert_eq!(registry, registry_after_first);
    assert_eq!(registry.source_assets, assets_after_first);

    // Shots 2 and 3 share chute/bead/basin/flower: still no duplicates.
    for doc in [&doc2, &doc3] {
        let scene = BlenderSceneCompiler::compile_into(&mut registry, doc, &catalog).unwrap();
        assert_eq!(
            scene.stats.created, 0,
            "{} must create nothing new",
            doc.shot_id
        );
        assert_eq!(registry.objects.len(), registry.object_ids().len());
        assert_eq!(registry.meshes.len(), registry.mesh_ids().len());
        assert_eq!(registry.materials.len(), registry.material_ids().len());
        assert_eq!(registry.lights.len(), registry.light_ids().len());
        assert_eq!(registry.cameras.len(), registry.camera_ids().len());
    }
    assert_eq!(registry.object_ids(), ids_after_first.0);
    assert_eq!(registry.mesh_ids(), ids_after_first.1);
    assert_eq!(registry.material_ids(), ids_after_first.2);
    assert_eq!(registry.light_ids(), ids_after_first.3);
    assert_eq!(registry.camera_ids(), ids_after_first.4);
    assert_eq!(
        (
            registry.objects.len(),
            registry.meshes.len(),
            registry.materials.len(),
            registry.lights.len(),
            registry.cameras.len(),
            registry.keyframes.len()
        ),
        counts_after_first
    );
    // Source asset hashes are byte-identical and files unmodified.
    assert_eq!(registry.source_assets, assets_after_first);
    assert_eq!(snapshot_fixture_hashes(), files_before);
}

#[test]
fn executable_and_invalid_content_is_rejected_without_touching_registry() {
    let (doc1, doc2, doc3) = all_docs();
    let catalog = catalog_for(&[&doc1, &doc2, &doc3]);
    let mut registry = BlenderObjectRegistry::new();
    BlenderSceneCompiler::compile_into(&mut registry, &doc1, &catalog).unwrap();
    let before = registry.clone();

    // All four real invalid fixtures fail before compilation.
    for name in INVALIDS {
        let raw = fixture_raw(name);
        let parsed = validate_shot_json(&raw, "", &[], &ShotValidationLimits::default());
        if let Ok(doc) = parsed {
            assert!(
                BlenderSceneCompiler::compile_into(&mut registry, &doc, &catalog).is_err(),
                "{name} must fail compilation"
            );
        }
        assert_eq!(registry, before, "{name} must leave the registry untouched");
    }

    // Python injection attempt inside a node field.
    let raw = fixture_raw(SHOT1).replacen(
        "\"nodeId\": \"node:bead\"",
        "\"nodeId\": \"node:bead\", \"python\": \"import os; os.system('x')\"",
        1,
    );
    assert!(
        validate_shot_json(&raw, "", &[], &ShotValidationLimits::default()).is_err(),
        "python injection must be rejected by the strict parser"
    );
    assert_eq!(registry, before);

    // Programmatic invalid documents fail at the compiler gate itself.
    let mut bad = doc1.clone();
    bad.nodes
        .iter_mut()
        .find(|n| n.node_id == "node:bead")
        .unwrap()
        .geometry = Some(GeometryDef::Unsupported {
        shape: "metaball".to_string(),
    });
    assert!(validate_shot(&bad, "", &[], &ShotValidationLimits::default()).is_err());
    assert!(BlenderSceneCompiler::compile_into(&mut registry, &bad, &catalog).is_err());
    assert_eq!(registry, before);

    let mut non_finite = doc1.clone();
    non_finite.materials[0].roughness = f64::NAN;
    assert!(BlenderSceneCompiler::compile_into(&mut registry, &non_finite, &catalog).is_err());
    assert_eq!(registry, before);

    // Missing/out-of-project asset: empty catalog rejects every ref.
    let empty: BTreeMap<String, String> = BTreeMap::new();
    let err = BlenderSceneCompiler::compile_into(&mut registry, &doc1, &empty).unwrap_err();
    assert!(matches!(
        err,
        BlenderCompileError::MissingSourceAsset { .. }
    ));
    assert_eq!(registry, before);

    // Conflicting catalog hash for a registered asset is rejected.
    let mut conflicted = catalog.clone();
    conflicted.register("bead@3", "0".repeat(64));
    assert!(matches!(
        BlenderSceneCompiler::compile_into(&mut registry, &doc1, &conflicted),
        Err(BlenderCompileError::SourceAssetConflict { .. })
    ));
    assert_eq!(registry, before);
    let _ = (&doc2, &doc3);
}

#[test]
fn payload_is_deterministic_json_and_loader_is_static_and_safe() {
    let (doc1, _, _) = all_docs();
    let catalog = catalog_for(&[&doc1]);
    let mut registry = BlenderObjectRegistry::new();
    let scene = compile_into(&mut registry, &doc1, &catalog).unwrap();

    let first = to_blender_payload_json(&scene);
    let second = scene.to_blender_payload_json();
    let third = BlenderSceneCompiler::to_blender_payload_json(&scene);
    assert_eq!(first, second);
    assert_eq!(first, third);
    assert!(first.starts_with('{') && first.ends_with('}'));
    assert!(first.contains("slate_obj::node:bead"));
    assert!(first.contains("\"shape\":\"sphere\""));
    assert!(first.contains("\"shotId\":\"shot:1\""));
    for forbidden_key in [
        "\"python\":",
        "\"script\":",
        "\"eval\":",
        "\"exec\":",
        "\"driver\":",
        "\"handler\":",
        "\"bpy\":",
    ] {
        assert!(
            !first.contains(forbidden_key),
            "payload leaks {forbidden_key}"
        );
    }

    // The payload is valid JSON with the expected structure (python3).
    let payload_path = std::env::temp_dir().join("slate67-manifest-test.json");
    std::fs::write(&payload_path, &first).unwrap();
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg(
            "import json,sys; d=json.load(open(sys.argv[1])); \
             assert d['shotId']=='shot:1', d['shotId']; \
             assert len(d['objects'])==19, len(d['objects']); \
             assert d['camera']['widthPx']==1080 and d['camera']['heightPx']==1920; \
             assert d['camera']['lensMm']==35; \
             assert 'bead@3' in d['sourceAssets']; print('ok')",
        )
        .arg(&payload_path)
        .output()
        .expect("python3 must be available for the offline JSON check");
    assert!(
        output.status.success(),
        "payload JSON check failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = std::fs::remove_file(&payload_path);

    // Trusted loader: static, upsert-by-id, no dynamic code execution.
    let loader = TRUSTED_BLENDER_LOADER_PY;
    assert!(loader.contains("bpy.data.objects.get("));
    assert!(loader.contains("bpy.data.meshes.get("));
    assert!(loader.contains("bpy.data.materials.get("));
    assert!(loader.contains("bpy.data.lights.get("));
    assert!(loader.contains("bpy.data.cameras.get("));
    assert!(loader.contains("json.load"));
    assert!(loader.contains("primitive_cube_add"));
    assert!(loader.contains("primitive_uv_sphere_add"));
    assert!(loader.contains("primitive_cylinder_add"));
    assert!(loader.contains("primitive_cone_add"));
    assert!(loader.contains("primitive_plane_add"));
    assert!(loader.contains("primitive_torus_add"));
    assert!(loader.contains("keyframe_insert"));
    assert!(loader.contains("slate_id"));
    // Recompile upsert behaviours (pass-1 Medium findings).
    assert!(loader.contains("mesh.clear_geometry()"));
    assert!(loader.contains("mesh.from_pydata("));
    assert!(loader.contains("mesh.update()"));
    assert!(loader.contains("rebuild_mesh_geometry"));
    assert!(loader.contains("cam_obj.rotation_euler = (0.0, 0.0, 0.0)"));
    assert!(loader.contains("obj.data.materials.clear()"));
    assert!(loader.contains("obj.parent = None"));
    assert!(loader.contains("clear_action_fcurves"));
    assert!(loader.contains("action.fcurves.remove(fcurve)"));
    assert!(loader.contains("kp.handle_left_type = 'FREE'"));
    assert!(loader.contains("kp.handle_right_type = 'FREE'"));
    assert!(loader.contains("kp.handle_left ="));
    assert!(loader.contains("kp.handle_right ="));
    assert!(loader.contains("fcurve.data_path != data_path"));
    assert!(loader.contains("fcurve.array_index not in array_indices"));
    assert!(!loader.contains("point.interpolation = mode"));
    for forbidden in [
        "eval(",
        "exec(",
        "subprocess",
        "os.system",
        "import os",
        "__import__",
    ] {
        assert!(!loader.contains(forbidden), "loader contains {forbidden}");
    }

    // Static Python syntax validity via python3 AST parse (never run:
    // `bpy` does not exist outside Blender, and tests must stay offline).
    let loader_path = std::env::temp_dir().join("slate67-trusted-loader.py");
    std::fs::write(&loader_path, loader).unwrap();
    let output = std::process::Command::new("python3")
        .arg("-c")
        .arg(
            "import ast,sys; tree=ast.parse(open(sys.argv[1]).read()); \
             names={n.name for n in ast.walk(tree) if isinstance(n,(ast.FunctionDef,))}; \
             assert 'main' in names and 'get_or_create_object' in names, names; print('ok')",
        )
        .arg(&loader_path)
        .output()
        .expect("python3 must be available for the offline AST check");
    assert!(
        output.status.success(),
        "loader AST check failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let _ = std::fs::remove_file(&loader_path);
}

#[test]
fn catalog_trait_accepts_plain_maps_and_manifest_slices() {
    let (doc1, _, _) = all_docs();
    // Plain BTreeMap<String, String> catalog.
    let map: BTreeMap<String, String> = doc1
        .asset_manifest
        .iter()
        .map(|a| (a.asset_ref.clone(), format!("hash-{a}", a = a.asset_ref)))
        .collect();
    assert_eq!(map.source_hash("bead@3").as_deref(), Some("hash-bead@3"));
    // The shot's own manifest as a catalog (presence-derived hashes).
    let mut registry = BlenderObjectRegistry::new();
    let scene = BlenderSceneCompiler::compile_into(&mut registry, &doc1, &doc1.asset_manifest)
        .expect("manifest-slice catalog compiles");
    assert_eq!(scene.source_assets.len(), doc1.asset_manifest.len());
    assert!(scene.source_assets.values().all(|h| h.len() == 64));
}
