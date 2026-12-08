pub(crate) struct SourceWork {
    pub event_id: String,
    pub project: String,
    pub event_digest: String,
    pub objective: String,
    pub path: String,
    pub spec: crate::source_work::TaskSpec,
}
