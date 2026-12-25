//! The places in a JSON document that holds one long array.

/// What comes next in the document.
#[derive(Clone, Copy)]
pub(super) enum Phase {
    Start,
    /// A key, or also the end of the object if it is still empty.
    Key {
        first: bool,
    },
    Colon,
    /// A field's value: the wanted array, or something to keep.
    FieldValue,
    AfterField,
    ArrayStart,
    /// An item, or also the end of the array if it is still empty.
    Item {
        first: bool,
    },
    AfterItem,
    /// Only white space may follow.
    Tail,
    Ended,
}
