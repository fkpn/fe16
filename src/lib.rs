//! Fe16's editing core, shared by the window front end (fe16.exe) and the console
//! front end (fe16c.exe): the document model, editing state, search, text encodings,
//! row layout, settings and the clipboard.

// Lengths here are byte counts and offsets; nothing asks whether they are empty.
#![allow(clippy::len_without_is_empty)]

pub mod clipboard;
pub mod doc;
pub mod editor;
pub mod encoding;
pub mod layout;
pub mod search;
pub mod settings;
pub mod util;
