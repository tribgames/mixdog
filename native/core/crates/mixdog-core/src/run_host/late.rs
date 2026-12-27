/// A cell that is bound after the part of the composition that waits for it exists.
pub trait Bound {
    /// The cell's name, as the startup error reports it.
    fn cell(&self) -> &'static str;
    /// Whether the cell has been bound (and still holds what it was bound to).
    fn is_bound(&self) -> bool;
}

/// A late cell was left unbound at startup.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
#[error("the {cell} was not bound before the server accepted connections")]
pub struct Unbound {
    pub cell: &'static str,
}

/// Every cell bound, or the first one that is not.
pub fn require(cells: &[&dyn Bound]) -> Result<(), Unbound> {
    match cells.iter().find(|cell| !cell.is_bound()) {
        Some(cell) => Err(Unbound { cell: cell.cell() }),
        None => Ok(()),
    }
}
