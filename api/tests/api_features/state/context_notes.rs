#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub enum NoteOutcome {
    Saved,
    InvalidInput,
    NotFound,
}

#[derive(Default)]
pub struct ContextNotes {
    pub last_outcome: Option<NoteOutcome>,
}
