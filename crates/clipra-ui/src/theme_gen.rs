//! Generates `ui/theme.slint` from `design/tokens.json`: the design tokens are the only source
//! of colours, type, radii, spacing and sizes (CLAUDE.md: never hardcode them in screens).
//! `cargo xtask theme` writes the file; a test checks it is in sync.

use std::fmt::Write;

fn ident(key: &str) -> String {
    let mut out = String::new();
    for (i, c) in key.chars().enumerate() {
        if c.is_ascii_uppercase() {
            if i > 0 {
                out.push('-');
            }
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

fn color(value: &str) -> String {
    if let Some(rgba) = value
        .strip_prefix("rgba(")
        .and_then(|v| v.strip_suffix(')'))
    {
        let parts: Vec<f64> = rgba.split(',').map(|p| p.trim().parse().unwrap()).collect();
        let a = (parts[3] * 255.0).round() as u8;
        return format!(
            "#{:02X}{:02X}{:02X}{:02X}",
            parts[0] as u8, parts[1] as u8, parts[2] as u8, a
        );
    }
    value.to_uppercase()
}

/// The `theme.slint` source for the tokens in `tokens_json`.
pub fn generate(tokens_json: &str) -> String {
    let tokens: serde_json::Value = serde_json::from_str(tokens_json).expect("design/tokens.json");
    let mut out = String::from(
        "// Generated from design/tokens.json by `cargo xtask theme`. Do not edit by hand.\n\nexport global Theme {\n",
    );
    let colors =
        |prefix: &str, map: &serde_json::Map<String, serde_json::Value>, out: &mut String| {
            for (k, v) in map {
                if let Some(s) = v.as_str() {
                    let name = if prefix.is_empty() {
                        ident(k)
                    } else {
                        format!("{prefix}-{}", ident(k))
                    };
                    writeln!(out, "    out property <color> {name}: {};", color(s)).unwrap();
                }
            }
        };
    let color_map = tokens["color"].as_object().unwrap();
    colors("", color_map, &mut out);
    for group in ["clip", "record", "support"] {
        if let Some(m) = color_map.get(group).and_then(|v| v.as_object()) {
            colors(group, m, &mut out);
        }
    }
    for (k, v) in tokens["radius"].as_object().unwrap() {
        writeln!(
            out,
            "    out property <length> radius-{}: {}px;",
            ident(k),
            v
        )
        .unwrap();
    }
    for (k, v) in tokens["type"].as_object().unwrap() {
        let name = ident(k);
        writeln!(
            out,
            "    out property <length> {name}-size: {}px;",
            v["size"]
        )
        .unwrap();
        writeln!(
            out,
            "    out property <int> {name}-weight: {};",
            v["weight"]
        )
        .unwrap();
        let family = tokens["font"][v["font"].as_str().unwrap()]["family"]
            .as_str()
            .unwrap();
        writeln!(
            out,
            "    out property <string> {name}-family: \"{family}\";"
        )
        .unwrap();
    }
    for (k, v) in tokens["size"].as_object().unwrap() {
        if let Some(n) = v.as_f64() {
            writeln!(out, "    out property <length> size-{}: {}px;", ident(k), n).unwrap();
        }
    }
    for (i, v) in tokens["space"].as_array().unwrap().iter().enumerate() {
        writeln!(out, "    out property <length> space-{i}: {}px;", v).unwrap();
    }
    let t = &tokens["timeline"];
    writeln!(
        out,
        "    out property <float> timeline-pixels-per-second: {};",
        t["tabletPixelsPerSecond"]
    )
    .unwrap();
    writeln!(
        out,
        "    out property <length> timeline-header-width: {}px;",
        t["tabletLayerHeaderWidth"]
    )
    .unwrap();
    for layer in ["L1", "L2", "L3", "L4", "L5", "L6"] {
        let lane = &t["tabletLaneTopAndHeight"][layer];
        let l = layer.to_lowercase();
        writeln!(
            out,
            "    out property <length> lane-{l}-top: {}px;",
            lane[0]
        )
        .unwrap();
        writeln!(
            out,
            "    out property <length> lane-{l}-height: {}px;",
            lane[1]
        )
        .unwrap();
    }
    out.push_str("}\n");
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn theme_slint_is_in_sync_with_the_tokens() {
        // The workspace root: the first folder up that has the design tokens.
        let mut root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        while !root.join("design/tokens.json").exists() {
            assert!(root.pop(), "design/tokens.json not found");
        }
        let tokens = std::fs::read_to_string(root.join("design/tokens.json")).unwrap();
        let theme = std::fs::read_to_string(root.join("crates/clipra-ui/ui/theme.slint")).unwrap();
        // A checkout with CRLF line ends (Git on Windows without .gitattributes) is still in sync.
        let theme = theme.replace("\r\n", "\n");
        assert_eq!(theme, super::generate(&tokens), "run `cargo xtask theme`");
    }
}
