//! A family's native forms (extrusions, blends, revolves, sweeps), rebuilt from their sketches.

pub(crate) fn rebuild(
    _doc: &crate::family_doc::Doc,
    _reading: &crate::family_doc::Reading,
) -> std::collections::BTreeMap<u32, Result<bimcraft_core::family::Form, String>> {
    std::collections::BTreeMap::new()
}
