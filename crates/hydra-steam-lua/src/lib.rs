//! Steam lua files, as the desktop fork's `steam-lua-file.ts` treats them.
//!
//! A lua is text a source publishes; the unlocker executes it. Every function
//! here is pure text-in/text-out so the rules can be tested without Steam, and
//! the file never carries anything but the handful of declarations a game needs.

use std::sync::OnceLock;

use regex::Regex;

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static lua pattern")
}

fn allowed_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        re(r"(?i)^\s*(?:--.*|(?:addappid|addtoken|setmanifestid|setappticket|seteticket|setstat|setlegacycdkey|seteticketurl|addprocess|forcedenuvo)\s*\([^\n]*\)\s*;?\s*(?:--.*)?)$")
    })
}

fn add_app_id_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r"(?i)^\s*addappid\s*\("))
}

fn uncommented_pin() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r"(?i)^(\s*)(setmanifestid\s*\()"))
}

fn commented_pin() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r"(?i)^(\s*)--\s*(setmanifestid\s*\()"))
}

fn keyed_app_id() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r#"(?i)addappid\s*\(\s*\d+\s*,\s*\d+\s*,\s*"[0-9a-f]{16,}""#))
}

fn keyless_app_id() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r"(?i)addappid\s*\(\s*\d+\s*\)"))
}

fn active_pin() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r"(?i)^\s*setmanifestid\s*\("))
}

fn depot_key() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r#"(?i)addappid\s*\(\s*(\d+)\s*,\s*[^,]+,\s*"([0-9a-f]{64})""#))
}

fn manifest_pin() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r#"(?i)setmanifestid\s*\(\s*(\d+)\s*,\s*"(\d+)""#))
}

fn entry_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        re(r"(?i)^(\s*)(--\s*)?(addappid|setmanifestid)\s*\(\s*(\d+)\s*(?:,\s*[^)]*)?\)")
    })
}

fn keyed_depot_line() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r#"(?i)addappid\s*\(\s*\d+\s*,\s*[^,]+,\s*""#))
}

fn entry_gid() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r#"(?i)setmanifestid\s*\(\s*\d+\s*,\s*"(\d+)""#))
}

/// A file larger than this is not a game lua.
pub const MAX_LUA_BYTES: usize = 1024 * 1024;

/// A lua may only declare things the unlocker understands; anything else is
/// executable code and is refused.
pub fn validate(text: &str) -> Result<(), String> {
    if text.trim().is_empty() {
        return Err("file is empty".into());
    }
    if text.len() > MAX_LUA_BYTES {
        return Err("file is larger than 1 MB".into());
    }
    let mut has_app_id = false;
    for raw in text.lines() {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        if !allowed_line().is_match(line) {
            return Err(format!("unexpected line: {}", &line[..line.len().min(160)]));
        }
        if add_app_id_line().is_match(line) {
            has_app_id = true;
        }
    }
    if !has_app_id {
        return Err("no addappid() line".into());
    }
    Ok(())
}

/// Comments out every manifest pin, leaving the gids visible in the file.
pub fn unpin_manifests(lua: &str) -> String {
    lua.split('\n')
        .map(|line| {
            if line.trim_start().starts_with("--") {
                line.to_string()
            } else {
                uncommented_pin().replace(line, "${1}-- ${2}").to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The inverse of [`unpin_manifests`]: "lock this build".
pub fn pin_manifests(lua: &str) -> String {
    lua.split('\n')
        .map(|line| commented_pin().replace(line, "${1}${2}").to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Summary {
    /// Keyed depots.
    pub depots: usize,
    /// Keyless (DLC/entitlement) entries.
    pub dlcs: usize,
    /// Active manifest pins.
    pub pinned: usize,
}

pub fn summarize(lua: &str) -> Summary {
    Summary {
        depots: keyed_app_id().find_iter(lua).count(),
        dlcs: keyless_app_id().find_iter(lua).count(),
        pinned: lua.lines().filter(|line| active_pin().is_match(line)).count(),
    }
}

/// App id (and build id when the name carries one) of a dropped lua file.
pub fn parse_dropped_lua_name(file_name: &str) -> Option<(u32, Option<String>)> {
    let base = file_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(file_name);
    let re = re(r"(?i)^(\d{1,10})(?:_(\d+))?(?:\s*\(\d+\))?\.lua$");
    let caps = re.captures(base)?;
    let app_id = caps.get(1)?.as_str().parse().ok()?;
    let build = caps.get(2).map(|m| m.as_str().to_string());
    Some((app_id, build))
}

/// `.manifest` files are content-addressed as `<depot>_<gid>.manifest`.
pub fn is_depot_manifest_name(file_name: &str) -> bool {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    re(r"(?i)^\d+_\d+\.manifest$").is_match(base)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Depot {
    pub depot_id: u64,
    pub manifest_id: String,
    pub key: String,
}

/// Depots with both a decryption key and a pinned build: content we can fetch.
pub fn depots_for_app(lua: &str) -> Vec<Depot> {
    let mut keys = std::collections::BTreeMap::new();
    for caps in depot_key().captures_iter(lua) {
        let id: u64 = caps[1].parse().unwrap_or(0);
        keys.insert(id, caps[2].to_string());
    }
    let mut out = Vec::new();
    for caps in manifest_pin().captures_iter(lua) {
        let id: u64 = caps[1].parse().unwrap_or(0);
        if let Some(key) = keys.get(&id) {
            out.push(Depot {
                depot_id: id,
                manifest_id: caps[2].to_string(),
                key: key.clone(),
            });
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Depot,
    Dlc,
    Pin,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// Line index in the file, for toggles.
    pub index: usize,
    pub id: u64,
    pub kind: Kind,
    pub active: bool,
    /// `setManifestid`'s gid.
    pub manifest_id: Option<String>,
}

/// Every depot, DLC and pin the lua declares, active or commented out.
pub fn list_entries(lua: &str) -> Vec<Entry> {
    let mut entries = Vec::new();
    for (index, line) in lua.lines().enumerate() {
        let Some(caps) = entry_line().captures(line) else {
            continue;
        };
        let active = caps.get(2).is_none();
        let call = caps[3].to_lowercase();
        let kind = if call == "setmanifestid" {
            Kind::Pin
        } else if keyed_depot_line().is_match(line) {
            Kind::Depot
        } else {
            Kind::Dlc
        };
        let manifest_id = entry_gid()
            .captures(line)
            .map(|caps| caps[1].to_string());
        entries.push(Entry {
            index,
            id: caps[4].parse().unwrap_or(0),
            kind,
            active,
            manifest_id,
        });
    }
    entries
}

/// Comment or un-comment one line, keeping its indentation.
pub fn toggle_entry(lua: &str, index: usize, active: bool) -> String {
    let mut lines: Vec<String> = lua.split('\n').map(str::to_string).collect();
    let Some(line) = lines.get(index).cloned() else {
        return lua.to_string();
    };
    if active {
        lines[index] = uncomment(&line);
    } else if !comment_prefix().is_match(&line) {
        lines[index] = indent_only().replace(&line, "${1}-- ").to_string();
    }
    lines.join("\n")
}

/// `"  -- addappid(1)"` -> `"  addappid(1)"` (the regex crate has no look-ahead).
fn uncomment(line: &str) -> String {
    let indent_len = line.len() - line.trim_start().len();
    let (indent, rest) = line.split_at(indent_len);
    match rest.strip_prefix("--") {
        Some(tail) => format!("{indent}{}", tail.trim_start()),
        None => line.to_string(),
    }
}

fn comment_prefix() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r"^\s*--"))
}

fn indent_only() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| re(r"^(\s*)"))
}

/// Lock one depot to a build by writing its `setManifestid`, or drop the pin
/// (`None`) so Steam asks for whatever the public branch ships today.
pub fn set_manifest_pin(lua: &str, depot_id: u64, gid: Option<&str>) -> String {
    let mut lines: Vec<String> = lua.split('\n').map(str::to_string).collect();
    let pin = re(&format!(
        r"(?i)^(\s*)(?:--\s*)?setmanifestid\s*\(\s*{depot_id}\s*,[^)]*\)"
    ));
    let index = lines.iter().position(|line| pin.is_match(line));

    match (gid, index) {
        (None, None) => lua.to_string(),
        (None, Some(index)) => {
            lines.remove(index);
            lines.join("\n")
        }
        (Some(gid), Some(index)) => {
            let indent = indent_only()
                .captures(&lines[index])
                .map(|caps| caps[1].to_string())
                .unwrap_or_default();
            lines[index] = format!("{indent}setManifestid({depot_id}, \"{gid}\")");
            lines.join("\n")
        }
        (Some(gid), None) => {
            let pin = format!("setManifestid({depot_id}, \"{gid}\")");
            let depot_line = lines.iter().position(|line| {
                re(&format!(
                    r"(?i)^\s*(?:--\s*)?addappid\s*\(\s*{depot_id}\s*[,)]"
                ))
                .is_match(line)
            });
            match depot_line {
                Some(depot_line) => lines.insert(depot_line + 1, pin),
                None => lines.push(pin),
            }
            lines.join("\n")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LUA: &str = "addappid(1091500)\naddappid(1091501,0,\"c05cfb0a3b8a0c9a8d0b9d8f7e6d5c4b3a2f1e0d9c8b7a6f5e4d3c2b1a0f9e8d\")\nsetManifestid(1091501,\"1234567890\")\n";

    #[test]
    fn accepts_a_real_lua_and_rejects_code() {
        assert!(validate(LUA).is_ok());
        assert!(validate("addappid(1)\nos.execute('rm -rf /')").is_err());
        assert!(validate("http_get('https://x')").is_err());
        assert_eq!(validate("").unwrap_err(), "file is empty");
        assert_eq!(validate("-- only a comment").unwrap_err(), "no addappid() line");
    }

    #[test]
    fn pins_go_and_come_back() {
        let unpinned = unpin_manifests(LUA);
        assert!(unpinned.contains("-- setManifestid(1091501"));
        assert!(validate(&unpinned).is_ok());
        assert_eq!(pin_manifests(&unpinned), LUA);
        // an already commented pin is not double-commented
        let twice = unpin_manifests(&unpin_manifests(LUA));
        assert_eq!(twice.matches("-- setManifestid").count(), 1);
    }

    #[test]
    fn summarizes_depots_dlcs_and_pins() {
        let summary = summarize(LUA);
        assert_eq!(summary.depots, 1);
        assert_eq!(summary.dlcs, 1);
        assert_eq!(summary.pinned, 1);
        assert_eq!(summarize("").pinned, 0);
    }

    #[test]
    fn dropped_names() {
        assert_eq!(parse_dropped_lua_name("730.lua"), Some((730, None)));
        assert_eq!(
            parse_dropped_lua_name("/tmp/730_18234567.lua"),
            Some((730, Some("18234567".into())))
        );
        assert_eq!(parse_dropped_lua_name("730 (1).lua"), Some((730, None)));
        assert_eq!(parse_dropped_lua_name("notes.txt"), None);
        assert!(is_depot_manifest_name("1091501_1234567890.manifest"));
        assert!(!is_depot_manifest_name("manifest.manifest"));
    }

    #[test]
    fn depots_need_a_key_and_a_pin() {
        let depots = depots_for_app(LUA);
        assert_eq!(depots.len(), 1);
        assert_eq!(depots[0].depot_id, 1091501);
        assert_eq!(depots[0].manifest_id, "1234567890");
        // a pin without its key (the DLC line is keyless) is not fetchable
        assert!(depots_for_app("addappid(1)\nsetManifestid(1,\"9\")").is_empty());
    }

    #[test]
    fn entries_can_be_toggled_and_pinned() {
        let entries = list_entries(LUA);
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[1].kind, Kind::Depot);
        assert_eq!(entries[2].kind, Kind::Pin);
        assert_eq!(entries[2].manifest_id.as_deref(), Some("1234567890"));

        let off = toggle_entry(LUA, 1, false);
        assert!(off.lines().nth(1).unwrap().starts_with("-- addappid(1091501"));
        assert_eq!(toggle_entry(&off, 1, true), LUA);

        let moved = set_manifest_pin(LUA, 1091501, Some("999"));
        assert!(moved.contains("setManifestid(1091501, \"999\")"));
        let removed = set_manifest_pin(LUA, 1091501, None);
        assert!(!removed.contains("setManifestid"));
        let added = set_manifest_pin("addappid(5,0,\"k\")\n", 5, Some("42"));
        assert!(added.contains("addappid(5,0,\"k\")\nsetManifestid(5, \"42\")"));
    }
}
