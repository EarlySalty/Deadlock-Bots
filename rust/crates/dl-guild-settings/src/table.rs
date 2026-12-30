pub(crate) struct Table {
    pub(crate) select: &'static str,
    pub(crate) write: &'static str,
}

pub(crate) struct List {
    pub(crate) field: &'static str,
    pub(crate) select: &'static str,
    pub(crate) delete: &'static str,
    pub(crate) insert: &'static str,
    pub(crate) lane_kind: Option<&'static str>,
}
