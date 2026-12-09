// SPDX-License-Identifier: GPL-3.0-or-later
//! Thin tauri adapter: the table transforms live in opensidian-core
//! (crates/core/src/mdtable.rs, shared with the web build); only the IPC
//! command and its input-size guard stay here.
pub use opensidian_core::mdtable::*;

#[tauri::command]
pub fn table_op(src: String, op: String, row: usize, col: usize) -> Result<String, String> {
    if src.len() > 1 << 20 {
        return Err("table too large".into());
    }
    apply(&src, &op, row, col)
}
