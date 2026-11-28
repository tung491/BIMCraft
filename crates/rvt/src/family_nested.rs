//! The families a family document nests, and the symbols of them it places.

/// Each nested symbol's id and its family's name; empty means "flatten".
pub(crate) fn symbols(_doc: &crate::family_doc::Doc) -> std::collections::BTreeMap<u32, String> {
    std::collections::BTreeMap::new()
}
