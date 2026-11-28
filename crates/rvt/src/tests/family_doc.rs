//! Tests of `family_doc.rs`.
#[allow(unused_imports)]
use super::*;

use crate::project_fixture::{Project, family_file, family_file_in};

/// The box round every point of the family's mesh forms, millimetres.
fn extent(f: &crate::ImportedFamily) -> [f64; 6] {
    let mut b = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for p in f.family.forms.iter().flat_map(|form| form.mesh.iter()).flatten() {
        for k in 0..3 {
            b[k] = b[k].min(p[k]);
            b[k + 3] = b[k + 3].max(p[k]);
        }
    }
    b
}

#[test]
fn a_family_file_comes_in_as_a_family_of_its_solids() {
    let f = crate::import_family(&family_file(Some("Box")).file(), "fallback").unwrap();
    assert_eq!((f.name.as_str(), f.schema.as_str(), f.category.as_str()), ("Box", "Revit 2024", "Generic"));
    assert_eq!(f.family.forms.iter().map(|form| form.mesh.len()).sum::<usize>(), 12);
    let want = [0.0, 0.0, 0.0, 609.6, 304.8, 914.4];
    let got = extent(&f);
    assert!(got.iter().zip(want).all(|(g, w)| (g - w).abs() < 0.01), "{got:?}");
}

#[test]
fn a_family_file_with_no_atom_is_named_as_given() {
    let f = crate::import_family(&family_file(None).file(), "fallback").unwrap();
    assert_eq!(f.name, "fallback");
    assert!(f.skipped.iter().any(|n| n.contains("names no category")), "{:?}", f.skipped);
}

#[test]
fn a_project_file_is_not_a_family() {
    let mut p = Project::new(2024);
    p.extra_streams.push(("ProjectInformation".to_string(), b"not a zip".to_vec()));
    let e = crate::import_family(&p.file(), "x").unwrap_err();
    assert!(e.contains("a Revit project, not a family"), "{e}");
}

#[test]
fn a_family_is_told_by_its_extension() {
    assert!(crate::is_family_file(Path::new("a.rfa")));
    assert!(crate::is_family_file(Path::new("A.RFA")));
    assert!(!crate::is_family_file(Path::new("a.rvt")));
    assert!(!crate::is_family_file(Path::new("a")));
}

#[test]
fn a_synthetic_file_can_hold_another_stream() {
    let mut p = crate::project_fixture::Project::new(2024);
    p.extra_streams.push(("PartAtom".to_string(), b"x".to_vec()));
    let r = Revit::from_bytes(p.file(), Limits::default()).unwrap();
    assert_eq!(r.stream_len("PartAtom"), Some(1));
}

#[test]
fn a_family_read_loads_through_the_engine() {
    use bimcraft_core::engine::Session;
    let f = crate::import_family(&family_file(Some("Box")).file(), "fallback").unwrap();
    let mut s = Session::new();
    let load = |s: &mut Session| {
        let model = std::sync::Arc::clone(&s.model);
        let (_, commands) = f.commands(&|m| model.materials.contains_key(m), &|n| model.families.contains_key(n));
        s.transaction("Load Family", |s| commands.iter().map(|(c, p)| s.execute(c, p)).collect::<Result<Vec<_>, _>>())
    };
    assert!(load(&mut s).is_ok());
    let before = serde_json::to_value(&s.model.families["Box"]).unwrap();
    assert!(load(&mut s).is_ok());
    assert!(s.model.families.contains_key("Box (2)"));
    assert_eq!(serde_json::to_value(&s.model.families["Box"]).unwrap(), before, "the family the project had is unchanged");
    s.execute("undo", &serde_json::json!({})).unwrap();
    assert!(s.model.families.contains_key("Box") && !s.model.families.contains_key("Box (2)"));
}

/// A damaged family file is refused or read, never a panic, and what is read loads or is refused by the engine.
#[test]
fn a_damaged_family_file_is_refused_or_read_and_never_panics() {
    use bimcraft_core::engine::Session;
    let p = family_file(Some("Box"));
    let (read_ok, refused) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
    let try_one = |file: Vec<u8>| {
        let read = std::panic::catch_unwind(|| crate::import_family(&file, "x"));
        let Ok(read) = read else { panic!("the reader panicked") };
        if read.is_ok() {
            read_ok.set(read_ok.get() + 1)
        } else {
            refused.set(refused.get() + 1)
        }
        if let Ok(f) = read {
            let mut s = Session::new();
            let (_, commands) = f.commands(&|_| false, &|_| false);
            let loaded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                s.transaction("Load Family", |s| commands.iter().map(|(c, p)| s.execute(c, p)).collect::<Result<Vec<_>, _>>())
            }));
            assert!(loaded.is_ok(), "loading what was read panicked");
        }
    };
    let bytes = p.partition_bytes();
    for at in (0..bytes.len()).step_by(7) {
        let mut bad = bytes.clone();
        bad[at] = 0xff;
        try_one(p.file_from(&bad));
    }
    let atom = p.extra_streams[0].1.clone();
    for at in 0..atom.len() {
        let mut q = p.clone();
        q.extra_streams[0].1[at] = 0xff;
        try_one(q.file());
    }
    assert!(!atom.is_empty());
    assert!(read_ok.get() > 0 && refused.get() > 0, "{} read, {} refused: the damage reached both outcomes", read_ok.get(), refused.get());
}

#[test]
fn a_family_whose_release_gives_no_box_round_its_solids_says_what_its_solids_were_checked_against() {
    use crate::project_fixture::{V, box_tree, graphics_block, root_without_tight, tree_bytes};
    let mut p = Project::new(2024);
    p.tight_box = false;
    let mut tree = box_tree(100, [2.0, 1.0, 3.0], None);
    tree.insert(2, root_without_tight(100, vec![V::Own(3, "Geometry")], [0.0, 0.0, 0.0, 2.0, 1.0, 3.0]));
    p.graphics.extend(graphics_block(100, &tree_bytes(&tree)));
    p.extra_ids.push(100);
    let f = crate::import_family(&p.file(), "Box").unwrap();
    assert_eq!(f.family.forms.iter().map(|form| form.mesh.len()).sum::<usize>(), 12);
    assert!(f.skipped.iter().any(|n| n.contains("no box round the solids alone")), "{:?}", f.skipped);
}

/// The family samples of Revit 2015 and later come in, and load through the engine. Prints, per sample, what came in or why
/// not. Skips when `BIMCRAFT_RFA_SAMPLES` is unset.
#[test]
fn family_files_of_2015_and_later_come_in() {
    use bimcraft_core::engine::Session;
    let (mut loaded, mut pinned, mut dropping) = (0, 0, 0);
    for path in super::rfa_samples() {
        let Some(release) = super::release_of(&path).filter(|r| *r >= 2015) else { continue };
        let id = super::sample_id(&path);
        let (f, passed_by) = match crate::family_doc::import_family_path_counted(&path, "sample") {
            Ok(read) => read,
            Err(why) => {
                println!("{id} release {release}: refused by the reader ({} characters of reason)", why.len());
                continue;
            }
        };
        let triangles: usize = f.family.forms.iter().map(|form| form.mesh.len()).sum();
        let mut b = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for p in f.family.forms.iter().flat_map(|form| form.mesh.iter()).flatten() {
            for k in 0..3 {
                b[k] = b[k].min(p[k]);
                b[k + 3] = b[k + 3].max(p[k]);
            }
        }
        let size = [b[3] - b[0], b[4] - b[1], b[5] - b[2]];
        let mut s = Session::new();
        let (_, commands) = f.commands(&|_| false, &|_| false);
        let ok = s.transaction("Load Family", |s| commands.iter().map(|(c, p)| s.execute(c, p)).collect::<Result<Vec<_>, _>>()).is_ok();
        println!(
            "{id} release {release}: {triangles} triangles, {} forms, {:.0} x {:.0} x {:.0} mm, {passed_by} nested types with a body passed by, {}",
            f.family.forms.len(),
            size[0],
            size[1],
            size[2],
            if ok { "loaded" } else { "refused by the engine" }
        );
        loaded += usize::from(ok);
        dropping += usize::from(passed_by > 0);
        let want = [6131.0, 2438.0, 2896.0];
        pinned += usize::from(ok && size.iter().zip(want).all(|(g, w)| (g - w).abs() <= 2.0));
    }
    if super::rfa_samples().is_empty() {
        return;
    }
    assert!(loaded >= 29, "{loaded} loaded");
    assert_eq!(pinned, 1, "the pinned box");
    assert!(dropping <= 3, "{dropping} samples pass by nested types with a body");
}

#[test]
fn a_familys_material_comes_with_its_look_and_loads_before_the_family() {
    use bimcraft_core::engine::Session;
    let f = crate::import_family(&family_file_in(Some("Box"), Some(("Zinc", [120, 130, 140], 0.25))).file(), "x").unwrap();
    assert!(f.family.forms.iter().all(|form| form.material == "Zinc"), "{:?}", f.skipped);
    assert_eq!(f.looks.get("Zinc"), Some(&crate::MaterialLook { color: [120, 130, 140], transparency: 0.25 }));
    let (_, commands) = f.commands(&|_| false, &|_| false);
    assert_eq!(commands.iter().map(|(c, _)| *c).collect::<Vec<_>>(), ["material", "family"]);
    assert_eq!(
        (commands[0].1["color"].clone(), commands[0].1["transparency"].clone()),
        (serde_json::json!([120, 130, 140]), serde_json::json!(25))
    );
    let mut s = Session::new();
    s.transaction("Load Family", |s| commands.iter().map(|(c, p)| s.execute(c, p)).collect::<Result<Vec<_>, _>>()).unwrap();
    assert_eq!(s.model.materials["Zinc"].color, [120, 130, 140]);
    // A material the project has is never changed: no command for it.
    let (_, again) = f.commands(&|m| m == "Zinc", &|_| false);
    assert_eq!(again.iter().map(|(c, _)| *c).collect::<Vec<_>>(), ["family"]);
}

#[test]
fn a_family_of_a_name_the_project_gained_meanwhile_is_never_merged_into() {
    // The name was free when asked (a window's project, listed before the load), and is not when the load comes.
    use bimcraft_core::engine::Session;
    let f = crate::import_family(&family_file(Some("Box")).file(), "x").unwrap();
    let mut s = Session::new();
    s.execute(
        "family",
        &serde_json::json!({"name": "Box", "category": "furniture", "types": {"Mine": {}},
        "forms": [{"profile": [[0, 0], [100, 0], [100, 100], [0, 100]], "to": 100}]}),
    )
    .unwrap();
    let mine = serde_json::to_value(&s.model.families["Box"]).unwrap();
    let (_, commands) = f.commands(&|_| false, &|_| false);
    let _ = s.transaction("Load Family", |s| commands.iter().map(|(c, p)| s.execute(c, p)).collect::<Result<Vec<_>, _>>());
    assert_eq!(serde_json::to_value(&s.model.families["Box"]).unwrap(), mine, "the project's own family is kept as it was");
}
