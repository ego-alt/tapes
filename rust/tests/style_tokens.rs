//! Tapes' sizes come from static/css/tokens.css: no other stylesheet sets a raw font size,
//! and there are at most five, so the type scale can't creep back to sizes a pixel apart.

use std::path::Path;

use fancy_regex::Regex;

fn css(name: &str) -> String {
    let text = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../static/css").join(name)).unwrap();
    Regex::new(r"(?s)/\*.*?\*/").unwrap().replace_all(&text, "").into_owned()
}

fn sheets() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../static/css");
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().into_string().unwrap())
        .filter(|n| n.ends_with(".css") && n != "tokens.css")
        .collect();
    names.sort();
    names
}

#[test]
fn font_sizes_come_from_tokens() {
    let allowed = Regex::new(r"^(var\(--text-[\w-]+\)|inherit|0|[\d.]+(em|%)|clamp\([^)]*cqw[^)]*\))$").unwrap();
    let size = Regex::new(r"font-size:\s*([^;}!]+)").unwrap();
    let shorthand = Regex::new(r"(?<![\w-])font:\s*([^;}]+)").unwrap();
    let first = Regex::new(r"(var\(--text-[\w-]+\)|[\d.]+(?:px|rem|em|%))").unwrap();
    let mut raw = vec![];
    for name in sheets() {
        let text = css(&name);
        let mut found: Vec<String> =
            size.captures_iter(text.as_str()).map(|c| c.unwrap()[1].trim().to_string()).collect();
        for c in shorthand.captures_iter(text.as_str()) {
            let value = c.unwrap()[1].trim().to_string();
            if value != "inherit"
                && let Some(m) = first.captures(value.as_str()).unwrap()
            {
                found.push(m[1].to_string());
            }
        }
        raw.extend(
            found.into_iter().filter(|v| !allowed.is_match(v.as_str()).unwrap()).map(|v| format!("{name}: {v}")),
        );
    }
    assert!(raw.is_empty(), "use a --text-* token from tokens.css:\n{}", raw.join("\n"));
}

#[test]
fn type_scale_is_small() {
    let count = Regex::new(r"--text-[\w-]+:").unwrap().find_iter(&css("tokens.css")).count();
    assert!(count <= 5, "{count} type sizes in tokens.css; keep to five");
}
