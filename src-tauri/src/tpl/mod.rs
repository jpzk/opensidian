// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
// SPDX-License-Identifier: GPL-3.0-or-later
/* tpl — the Templates engine core: a Templater-compatible template language
   implemented as an interpreter (no eval, no JS engine). Independent
   implementation written from Templater's public documentation and tested
   black-box against Templater's documented behaviour; no Templater source code
   was used. Not wired to any UI yet (inert at runtime).
   Modules: date (moment-compatible date subset), lex (tags + whitespace
   control), js (JS-subset parser), check (static allow-list), value/eval
   (interpreter), api (check/render surface). */

pub mod api;
pub mod check;
pub mod date;
pub mod eval;
pub mod js;
pub mod lex;
pub mod value;

#[cfg(test)]
mod tests;
