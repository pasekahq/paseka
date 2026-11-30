//! The web client, embedded in the binary (ADR-0130 section 5): plain files under `src/web/`,
//! served as they are, with their sha256 as a strong `ETag`.

use std::fmt::Write as _;
use std::sync::OnceLock;

use sha2::{Digest as _, Sha256};

/// One embedded file.
#[derive(Debug)]
pub struct Asset {
    /// The request path that serves it.
    pub path: &'static str,
    /// Its `Content-Type`.
    pub content_type: &'static str,
    /// Its bytes.
    pub bytes: &'static [u8],
}

/// Every file of the client; `/` serves `index.html`.
pub const ASSETS: &[Asset] = &[
    Asset {
        path: "/index.html",
        content_type: "text/html; charset=utf-8",
        bytes: include_bytes!("web/index.html"),
    },
    Asset {
        path: "/app.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("web/app.js"),
    },
    Asset {
        path: "/views.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("web/views.js"),
    },
    Asset {
        path: "/i18n.js",
        content_type: "text/javascript; charset=utf-8",
        bytes: include_bytes!("web/i18n.js"),
    },
    Asset {
        path: "/base.css",
        content_type: "text/css; charset=utf-8",
        bytes: include_bytes!("web/base.css"),
    },
    Asset {
        path: "/theme-tetrad.css",
        content_type: "text/css; charset=utf-8",
        bytes: include_bytes!("web/theme-tetrad.css"),
    },
    Asset {
        path: "/theme-schitok.css",
        content_type: "text/css; charset=utf-8",
        bytes: include_bytes!("web/theme-schitok.css"),
    },
    Asset {
        path: "/theme-spisok.css",
        content_type: "text/css; charset=utf-8",
        bytes: include_bytes!("web/theme-spisok.css"),
    },
    Asset {
        path: "/icon.svg",
        content_type: "image/svg+xml",
        bytes: include_bytes!("web/icon.svg"),
    },
];

/// The theme names, the suffix of their `theme-<name>.css`.
pub const THEMES: &[&str] = &["tetrad", "schitok", "spisok"];

/// The component types of a C12 view spec (ADR-0126 section 7) the client renders.
pub const COMPONENTS: &[&str] = &[
    "stat",
    "ledger",
    "matrix",
    "series",
    "list",
    "waiting",
    "form",
    "catalogue",
    "settings",
];

/// The file `path` serves, `/` the index.
pub fn find(path: &str) -> Option<(usize, &'static Asset)> {
    let path = if path == "/" { "/index.html" } else { path };
    ASSETS.iter().enumerate().find(|(_, a)| a.path == path)
}

/// The quoted strong `ETag` of the asset at `index` of [`ASSETS`].
pub fn etag(index: usize) -> &'static str {
    static TAGS: OnceLock<Vec<String>> = OnceLock::new();
    let tags = TAGS.get_or_init(|| {
        ASSETS
            .iter()
            .map(|a| {
                let mut tag = String::from("\"");
                for b in &Sha256::digest(a.bytes)[..16] {
                    let _ = write!(tag, "{b:02x}");
                }
                tag.push('"');
                tag
            })
            .collect()
    });
    tags.get(index).map_or("\"\"", String::as_str)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_asset_is_there_and_every_component_has_a_renderer() {
        for asset in ASSETS {
            assert!(!asset.bytes.is_empty(), "{} is empty", asset.path);
        }
        let views = find("/views.js").map(|(_, a)| a.bytes).unwrap_or_default();
        let views = String::from_utf8_lossy(views);
        for component in COMPONENTS {
            assert!(
                views.contains(&format!("RENDERERS.{component} = ")),
                "no renderer of component {component} in views.js"
            );
        }
        for theme in THEMES {
            assert!(
                find(&format!("/theme-{theme}.css")).is_some(),
                "theme {theme}"
            );
        }
        assert!(find("/").is_some_and(|(_, a)| a.path == "/index.html"));
        assert_ne!(etag(0), etag(1));
    }

    /// The read-only note of Settings → Models is for the owner: plain words, no config key
    /// (ADR-0130 section 9).
    #[test]
    fn the_read_only_note_of_the_models_page_names_no_config_key() {
        let i18n = find("/i18n.js").map(|(_, a)| a.bytes).unwrap_or_default();
        let i18n = String::from_utf8_lossy(i18n);
        let notes: Vec<&str> = i18n
            .lines()
            .filter(|line| line.trim_start().starts_with("mod_why_read_only:"))
            .collect();
        assert_eq!(notes.len(), 2, "one note per language");
        for note in notes {
            assert!(
                !note.contains("models_edit") && !note.contains("= false"),
                "a config key in the owner's note: {note}"
            );
        }
    }
}
