// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* clock — unix millis for the timestamps the backend mints (bookmark ctime,
   file history). std::time::SystemTime::now() panics on wasm32-unknown-unknown,
   so a front end without a std clock installs its own once at start
   (crates/web: js Date.now). Native front ends need not call set_clock. */
use std::sync::OnceLock;

static CLOCK: OnceLock<fn() -> u64> = OnceLock::new();

/// Install the clock (first call wins).
pub fn set_clock(f: fn() -> u64) {
    let _ = CLOCK.set(f);
}

/// unix time in milliseconds (0 when no clock is available)
pub fn now_ms() -> u64 {
    if let Some(f) = CLOCK.get() {
        return f();
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
    }
    #[cfg(target_arch = "wasm32")]
    {
        0
    }
}
