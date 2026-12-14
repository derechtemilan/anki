// Copyright: Anki Software, LLC and contributors
// License: GNU AGPL, version 3 or later; http://www.gnu.org/licenses/agpl.html

#![deny(unsafe_op_in_unsafe_fn)]

pub mod apkg_inspect;
pub mod ffi;
pub mod swift_gen;

pub use ffi::*;
