//! A Revit family document (`.rfa`) read into one BIMCraft family.
//!
//! A family document holds no graphics tree for "the family": it holds one for each of its forms (solids of its own, in the
//! family's axes) and one for each nested instance (a `GInstance` placing a symbol by a transform). Each top-level element's
//! drawing is read, checked against the boxes its graphics give, and comes in as mesh forms in its materials, unless a later
//! reader (types, forms, constraints, nested families: the hooks) carries it over as Revit made it.
use bimcraft_core::family::{Category, Family, Form, MAX_BUILT, MAX_FORMS, MAX_TRIANGLES};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use crate::import::{Facts, clip};
use crate::inventory::{FAMILY_RELEASES, Wants};
use crate::shapes::{NO_SOLID, Shape};
use crate::{Limits, Revit};

/// The inflated bytes of all of a family's partitions held at once; the largest sample inflates to a fraction of it.
const INFLATED_MAX: usize = 512 << 20;

/// The names tried for a family the project has one of already: `Box`, `Box (2)`… up to this many.
const MAX_NAME_TRIES: usize = 1000;

/// The most characters of text from the file a note quotes.
const QUOTED: usize = 80;

/// How a material of the file looks: its shading colour, and how much shows through it, 0 opaque to 1 clear.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MaterialLook {
    pub color: [u8; 3],
    pub transparency: f64,
}

/// A family read from a Revit family file.
#[derive(Debug, Clone)]
pub struct ImportedFamily {
    /// The family's name: the file's title, else the name given. Text from the file, clipped.
    pub name: String,
    /// The family's category, in words (`Generic`).
    pub category: String,
    /// The family, its nested families inside it (`Family::nested`).
    pub family: Family,
    /// `Revit 2017`.
    pub schema: String,
    /// What was left out or came in with a caveat, as `Imported::skipped` words it.
    pub skipped: Vec<String>,
    /// The look of each material the family's forms name, where the file gives one.
    pub looks: BTreeMap<String, MaterialLook>,
}

impl ImportedFamily {
    /// The commands that load it into a project, in order, as one undo step: a `material` for each material its
    /// forms name that the project lacks (with its look where the file gives one; a material the project has is
    /// never changed), then `family`, last, under a name the project has no family of (`Box`, `Box (2)`…).
    /// The name it is loaded under, and the commands. When no name is free in [`MAX_NAME_TRIES`], there are no commands.
    pub fn commands(
        &self,
        has_material: &dyn Fn(&str) -> bool,
        has_family: &dyn Fn(&str) -> bool,
    ) -> (String, Vec<(&'static str, serde_json::Value)>) {
        let base = clip(&self.name);
        let fresh =
            (1..=MAX_NAME_TRIES).map(|n| if n == 1 { base.clone() } else { format!("{base} ({n})") }).find(|name| !has_family(name));
        let Some(name) = fresh else { return (base, Vec::new()) };
        let mut commands = Vec::new();
        let used: BTreeSet<&str> = self.family.forms.iter().map(|f| f.material.as_str()).filter(|m| !m.is_empty()).collect();
        for material in used.into_iter().filter(|m| !has_material(m)) {
            let mut params = serde_json::json!({ "name": material });
            if let Some(look) = self.looks.get(material) {
                params["color"] = serde_json::json!(look.color);
                params["transparency"] = serde_json::json!((look.transparency * 100.0).round().clamp(0.0, 100.0) as u64);
            }
            commands.push(("material", params));
        }
        let definition = match serde_json::to_value(&self.family) {
            Ok(definition) => definition,
            Err(_) => return (name, Vec::new()),
        };
        // `no`: should the project have gained a family of the name meanwhile (a window's, listed before the load), it is kept
        // as it was; left out, the definition would be merged into it.
        commands.push(("family", serde_json::json!({ "name": name, "definition": definition, "overwrite": "no" })));
        (name, commands)
    }
}

/// Whether `path` names a Revit family: its extension is `rfa`, whatever its case. (A family of an early
/// release has no `PartAtom` stream, so the streams do not say.)
pub fn is_family_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("rfa"))
}

/// Reads a Revit family file's bytes into a family; `name` is used where the file gives no title.
pub fn import_family(bytes: &[u8], name: &str) -> Result<ImportedFamily, String> {
    let mut revit = Revit::from_bytes(bytes.to_vec(), Limits::default()).map_err(|e| e.to_string())?;
    build(&mut revit, name).map(|(f, _)| f)
}

/// [`import_family`] of the file at `path`.
pub fn import_family_path(path: &Path, name: &str) -> Result<ImportedFamily, String> {
    let mut revit = Revit::open(path, Limits::default()).map_err(|e| e.to_string())?;
    build(&mut revit, name).map(|(f, _)| f)
}

/// [`import_family_path`], and how many types of nested families it passed by that draw a solid of their own: a measure of
/// what the filter of top-level elements drops, for the sample tests.
#[cfg(test)]
pub(crate) fn import_family_path_counted(path: &Path, name: &str) -> Result<(ImportedFamily, usize), String> {
    let mut revit = Revit::open(path, Limits::default()).map_err(|e| e.to_string())?;
    build(&mut revit, name)
}

/// A family document read once: what every reader of it is handed.
pub(crate) struct Doc<'a> {
    #[allow(dead_code)] // The readers of old releases and of types (phases 7 and 8) read it.
    pub release: u32,
    #[allow(dead_code)] // The types and forms readers (phases 8 and 9) read it.
    pub schema: &'a crate::schema::Schema,
    #[allow(dead_code)] // The types and forms readers (phases 8 and 9) read it.
    pub tags: &'a crate::records::Tags,
    /// Each partition's number and inflated bytes, ascending by number (the highest holds the newest copy).
    #[allow(dead_code)] // The types, forms and constraints readers (phases 8 to 10) read it.
    pub partitions: &'a [(u32, Vec<u8>)],
    /// The ids `Global/ElemTable` declares.
    #[allow(dead_code)] // The types and forms readers (phases 8 and 9) read it.
    pub ids: &'a [u32],
    /// Every record of every category.
    #[allow(dead_code)] // The types and forms readers (phases 8 and 9) read it.
    pub records: &'a [crate::records::Record],
    #[allow(dead_code)] // The nested families' reader (phase 11) reads it.
    pub gathered: &'a crate::inventory::Gathered,
    /// The solid each top-level element's own graphics draw, by element id.
    #[allow(dead_code)] // The forms reader (phase 9) reads it.
    pub bodies: &'a BTreeMap<u32, Shape>,
    /// The symbols each top-level element places, by element id.
    #[allow(dead_code)] // The nested families' reader (phase 11) reads it.
    pub placed: &'a BTreeMap<u32, Vec<(u32, crate::placement::Transform)>>,
}

/// What the readers build up, in order: types, then forms, then constraints.
#[derive(Clone)]
pub(crate) struct Reading {
    pub family: Family,
    pub notes: Vec<String>,
    /// A Revit parameter's element id and the BIMCraft parameter's name (the types reader fills it).
    #[allow(dead_code)] // The types reader (phase 8) fills it.
    pub params: BTreeMap<u32, String>,
    /// The type the file was saved with (the types reader sets it).
    #[allow(dead_code)] // The types reader (phase 8) sets it.
    pub saved_type: Option<String>,
    /// A Revit form element's id and its index in `family.forms` (the build fills it from the forms rebuilt).
    pub forms: BTreeMap<u32, usize>,
}

/// Text from the file as a note carries it: quoted, control characters and line breaks removed, at most [`QUOTED`] characters.
fn quoted(text: &str) -> String {
    let clean: String = text.chars().filter(|c| !c.is_control()).take(QUOTED).collect();
    format!("\"{}\"", clean.trim())
}

/// Notes of what was left out, one for each reason: `N <one>/<many> left out, <reason> (ids …)`.
fn left_out(notes: &mut Vec<String>, one: &str, many: &str, by_reason: BTreeMap<String, Vec<u32>>) {
    for (reason, ids) in by_reason {
        let what = if ids.len() == 1 { one } else { many };
        let ids: Vec<String> = ids.iter().map(u32::to_string).collect();
        notes.push(format!("{} {what} left out, {reason} (ids {})", ids.len(), ids.join(", ")));
    }
}

/// `family.check` with any project's materials; a family with no type yet (the build adds one last) is checked as if it
/// had one.
fn checked(family: &Family, name: &str) -> Result<(), String> {
    if family.types.is_empty() {
        let mut typed = family.clone();
        typed.types.insert(name.to_string(), BTreeMap::new());
        return typed.check(&|_| true);
    }
    family.check(&|_| true)
}

/// Runs `hook` on `reading` as a transaction: when the family it leaves breaks a rule, the reading is put back and a note
/// says `<what> not carried over: <why>`.
fn transaction(reading: &mut Reading, name: &str, what: &str, hook: impl FnOnce(&mut Reading)) {
    let before = reading.clone();
    hook(reading);
    if let Err(why) = checked(&reading.family, name) {
        *reading = before;
        reading.notes.push(format!("{what} not carried over: {why}"));
    }
}

/// What a top-level element draws, in the family's axes: its triangles (millimetres) and the material of each.
struct Drawn {
    triangles: Vec<[[f64; 3]; 3]>,
    materials: Vec<Option<u32>>,
}

/// The family, and how many types of nested families with a solid of their own were passed by.
fn build(revit: &mut Revit, name: &str) -> Result<(ImportedFamily, usize), String> {
    let err = |e: crate::Error| e.to_string();
    let has_atom = revit.stream_len("PartAtom").is_some();
    if revit.stream_len("ProjectInformation").is_some() && !has_atom {
        return Err("this is a Revit project, not a family: open it as a project".to_string());
    }
    let mut notes = Vec::new();
    let atom = if has_atom {
        match revit.document_atom() {
            Ok(atom) => atom,
            Err(e) => {
                notes.push(format!("its PartAtom is not read ({e}): its title and category are not known"));
                None
            }
        }
    } else {
        None
    };
    let survey = revit.survey_in(&|_| true, &FAMILY_RELEASES).map_err(err)?;
    let records = survey.records.clone();
    let release = survey.release;
    let (facts, _) = Facts::of(survey);
    let wants = Wants { materials: facts.materials.clone(), drawings: facts.ids.iter().copied().collect(), ..Wants::default() };
    let g = revit.gather(release, &facts.tags, &facts.ids, &wants).map_err(err)?;
    let schema = revit.schema().map_err(err)?;
    let layouts =
        crate::graphics::Layouts::of(&schema).ok_or("its schema has no graphics classes, so it draws nothing the reader reads")?;

    // The top-level elements: not a symbol another element places, and not a type of a nested family, which nothing may place
    // (drawn, it would stand at the origin).
    let (mut kept, mut bodies, mut placed) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    let (mut unfilled, mut broken): (BTreeMap<String, Vec<u32>>, BTreeMap<String, Vec<u32>>) = Default::default();
    let mut unread: BTreeMap<String, usize> = BTreeMap::new();
    let mut passed_by = 0;
    for (id, drawing) in &g.drawn {
        if g.shapes.contains_key(id) {
            continue;
        }
        if g.names.contains_key(id) {
            passed_by += usize::from(drawing.as_ref().is_ok_and(|d| d.body.is_some()));
            continue;
        }
        let d = match drawing {
            Ok(d) => d,
            Err(why) => {
                *unread.entry(why.clone()).or_default() += 1;
                continue;
            }
        };
        // A flat element (a 2D symbol) has no solid to bring.
        if (0..3).any(|k| d.tight[k + 3] - d.tight[k] <= 1e-6) {
            continue;
        }
        let mut triangles = d.body.as_ref().map(|b| b.triangles.clone()).unwrap_or_default();
        let mut materials = d.body.as_ref().map(|b| b.materials.clone()).unwrap_or_default();
        materials.resize(triangles.len(), None);
        let mut marks = d.marks.clone();
        let mut why_not = None;
        for (symbol, t) in &d.placed {
            let placing = match g.shapes.get(symbol) {
                Some(Err(why)) if why == NO_SOLID => continue,
                Some(Err(why)) => Err(why.clone()),
                None => Err("the file holds no graphics of the symbol it places".to_string()),
                Some(Ok(shape)) => crate::shapes::place(shape, t, &mut triangles, &mut marks, &mut materials),
            };
            if let Err(why) = placing {
                why_not = Some(why);
                break;
            }
        }
        if let Some(why) = why_not {
            broken.entry(why).or_default().push(*id);
            continue;
        }
        if !crate::shapes::fills_either(&triangles, &marks, &d.tight, &d.whole) {
            unfilled.entry("what they draw is not the box their graphics give".to_string()).or_default().push(*id);
            continue;
        }
        materials.resize(triangles.len(), None);
        if let Some(body) = &d.body {
            bodies.insert(*id, body.clone());
        }
        placed.insert(*id, d.placed.clone());
        kept.insert(*id, Drawn { triangles, materials });
    }
    left_out(&mut notes, "form", "forms", unfilled);
    left_out(&mut notes, "nested part", "nested parts", broken);

    // Every partition inflated, for the readers that walk records of their own; held to a bound.
    let streams: Vec<String> = revit.stream_names().into_iter().filter(|n| n.starts_with("Partitions/")).map(String::from).collect();
    let (mut partitions, mut total) = (Vec::new(), 0usize);
    for stream in streams {
        let number = stream.rsplit('/').next().and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
        let bytes = revit.inflate_all(&stream).map_err(err)?.bytes;
        total = total.saturating_add(bytes.len());
        if total > INFLATED_MAX {
            return Err("the family's partitions inflate to more than 512 MiB: it is not read".to_string());
        }
        partitions.push((number, bytes));
    }
    partitions.sort_by_key(|(number, _)| *number);

    // A PartAtom that is not read has said so already.
    let atom_broken = has_atom && atom.is_none();
    let category = family_category(atom.as_ref(), atom_broken, &mut notes);
    let name = atom.as_ref().and_then(|a| a.title.as_deref()).filter(|t| !t.trim().is_empty()).map_or_else(|| clip(name), clip);
    let doc = Doc {
        release,
        schema: &schema,
        tags: &facts.tags,
        partitions: &partitions,
        ids: &facts.ids,
        records: &records,
        gathered: &g,
        bodies: &bodies,
        placed: &placed,
    };
    let family = Family { category, ..Family::default() };
    let mut reading = Reading { family, notes, params: BTreeMap::new(), saved_type: None, forms: BTreeMap::new() };

    transaction(&mut reading, &name, "its types and parameters", |r| crate::family_types::read(&doc, r));
    let rebuilt = crate::family_forms::rebuild(&doc, &reading);
    transaction(&mut reading, &name, "its forms", |r| {
        let mut fixed: BTreeMap<String, Vec<u32>> = BTreeMap::new();
        for (id, form) in rebuilt {
            match form {
                Ok(form) => {
                    r.forms.insert(id, r.family.forms.len());
                    r.family.forms.push(form);
                }
                Err(why) => fixed.entry(why).or_default().push(id),
            }
        }
        for (why, ids) in fixed {
            let ids: Vec<String> = ids.iter().map(u32::to_string).collect();
            r.notes.push(format!("{} forms come in as fixed shapes, {why} (ids {})", ids.len(), ids.join(", ")));
        }
    });
    mesh_forms(&mut reading, &kept, &g.materials);
    transaction(&mut reading, &name, "its constraints", |r| crate::family_constraints::carry(&doc, r));
    // Nested families are read from phase 11 on; until then their parts come in drawn into the forms above.
    let _nested = crate::family_nested::symbols(&doc);

    let Reading { mut family, mut notes, .. } = reading;
    if family.forms.is_empty() {
        let reasons: Vec<String> = unread.iter().map(|(why, n)| format!("{n} not read: {why}")).collect();
        let mut why = "the file draws no solid the reader can read".to_string();
        if !reasons.is_empty() {
            why = format!("{why} ({})", reasons.join("; "));
        }
        return Err(why);
    }
    if family.types.is_empty() {
        family.types.insert(name.clone(), BTreeMap::new());
    }
    if family.forms.len() > MAX_FORMS {
        return Err(format!("it has {} forms, past the {MAX_FORMS} a family may have", family.forms.len()));
    }
    let triangles: usize = family.forms.iter().map(|f| f.mesh.len()).sum();
    if triangles.saturating_mul(family.types.len()) > MAX_BUILT {
        return Err(format!(
            "its {} types of {triangles} triangles build past the {MAX_BUILT} triangles a family's types may build",
            family.types.len()
        ));
    }
    let mut looks = BTreeMap::new();
    let used: BTreeSet<&str> = family.forms.iter().map(|f| f.material.as_str()).filter(|m| !m.is_empty()).collect();
    for (id, material) in &g.materials {
        let material = material.trim();
        if let (true, Some(look)) = (used.contains(material), g.looks.get(id)) {
            looks.insert(material.to_string(), MaterialLook { color: look.color, transparency: look.transparency });
        }
    }
    if !layouts.has(layouts.element, "m_tightbBox") {
        notes.push(
            "its solids are checked against the box round all the file draws: this release gives no box round the solids alone".into(),
        );
    }
    family.check(&|_| true)?;
    let family =
        ImportedFamily { name, category: format!("{category:?}"), family, schema: format!("Revit {release}"), skipped: notes, looks };
    Ok((family, passed_by))
}

/// The family's category: the first term of the Atom's categories BIMCraft has; else generic, with a note saying why.
fn family_category(atom: Option<&crate::atom::Atom>, unread: bool, notes: &mut Vec<String>) -> Category {
    let terms = atom.map(|a| a.categories.as_slice()).unwrap_or_default();
    if let Some(category) = terms.iter().find_map(|t| crate::generic::category_named(t)) {
        return category;
    }
    // The OmniClass number is a term too, and no category's name.
    match terms.iter().find(|t| !t.chars().all(|c| c.is_ascii_digit() || c == '.')) {
        Some(term) => notes.push(format!("its category {} has no BIMCraft category: it comes in as a generic model", quoted(term))),
        None if unread => {}
        None => notes.push("the file names no category: it comes in as a generic model".to_string()),
    }
    Category::Generic
}

/// Mesh forms for every kept element no rebuilt form stands for: its triangles grouped by material name (the empty name
/// for none), each group in forms of at most [`MAX_TRIANGLES`].
fn mesh_forms(reading: &mut Reading, kept: &BTreeMap<u32, Drawn>, names: &BTreeMap<u32, String>) {
    let mut by_material: BTreeMap<String, Vec<[[f64; 3]; 3]>> = BTreeMap::new();
    for (id, drawn) in kept {
        if reading.forms.contains_key(id) {
            continue;
        }
        for (t, m) in drawn.triangles.iter().zip(&drawn.materials) {
            // As the `material` command keeps a name: trimmed.
            let name = m.and_then(|m| names.get(&m)).map(|n| n.trim().to_string()).unwrap_or_default();
            by_material.entry(name).or_default().push(*t);
        }
    }
    for (material, triangles) in by_material {
        for chunk in triangles.chunks(MAX_TRIANGLES) {
            reading.family.forms.push(Form { mesh: Arc::new(chunk.to_vec()), material: material.clone(), ..Form::default() });
        }
    }
}
