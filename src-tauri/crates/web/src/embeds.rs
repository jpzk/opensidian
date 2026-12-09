// SPDX-License-Identifier: GPL-3.0-or-later
// opensidian, a vault-compatible markdown notes app.
// Copyright (C) 2026 Jendrik Poloczek
/* WebEmbeds — the browser's media embeds for core::render. The desktop points
   <img src> at its custom vault scheme; OPFS files have no URL, so a resolved
   embed is emitted with its vault path in data-web-media and the shim swaps in a
   blob: URL read from OPFS (media_read). Unresolved targets read as on desktop. */
use opensidian_core::html::esc;
use opensidian_core::links::resolve;
use opensidian_core::render::{is_remote_img, Embeds};

pub struct WebEmbeds;

fn missing(target: &str) -> String {
    format!("<span class=\"imgmiss\">\u{201c}{}\u{201d} could not be found.</span>", esc(target))
}

fn resolved<'a>(imgs: &'a [String], target: &str) -> Option<&'a String> {
    resolve(imgs, target).map(|i| &imgs[i])
}

impl Embeds for WebEmbeds {
    fn image(&self, imgs: &[String], target: &str, alt: &str) -> String {
        if is_remote_img(target) {
            // the strict CSP allows no remote media: same placeholder the desktop shows when blocked
            return "<span class=\"imgmiss\">\u{201c}remote image\u{201d} was blocked.</span>".into();
        }
        match resolved(imgs, target) {
            Some(rel) => format!("<img class=\"vimg\" data-web-media=\"{}\" alt=\"{}\">", esc(rel), esc(alt)),
            None => missing(target),
        }
    }
    fn pdf(&self, imgs: &[String], target: &str, _frag: &str, _alt: &str) -> String {
        match resolved(imgs, target) {
            Some(rel) => format!("<span class=\"imgmiss\" data-web-media=\"{}\">{}</span>", esc(rel), esc(rel)),
            None => missing(target),
        }
    }
    fn audio(&self, target: &str, _alt: &str) -> String {
        format!("<audio class=\"vaudio\" controls data-web-media=\"{}\"></audio>", esc(target))
    }
}
