//! One place that turns repack titles into presentable game names.
//!
//! Port of the desktop fork's `main/services/game-name.ts` (the file that owns
//! display names and Steam search queries, so nothing else re-strips versions):
//! same edition and packaging word lists, same "first 6 words" search query.

const EDITIONS: &[&str] = &[
    "complete",
    "collector's",
    "collectors",
    "collector",
    "edition",
    "deluxe",
    "ultimate",
    "premium",
    "definitive",
    "goty",
    "game of the year",
    "remastered",
    "redux",
    "anniversary",
    "enhanced",
    "legacy",
    "bundle",
    "collection",
];

const PACKAGING: &[&str] = &[
    "repack",
    "rip",
    "free download",
    "pre-installed",
    "pre installed",
    "portable",
    "multi",
    "denuvoless",
    "drm-free",
    "drm free",
    "elamigos",
    "fitgirl",
    "steamrip",
    "online-fix",
    "online fix",
    "gog",
    "codex",
    "plaza",
    "skidrow",
];

const STORES: &[&str] = &[
    "ms store",
    "microsoft store",
    "windows store",
    "xbox store",
    "epic store",
    "steam store",
    "gog store",
    "ea app",
    "ubisoft connect",
    "battle.net",
];

fn tidy(text: &str) -> String {
    let mut out = text
        .replace("&amp;", "&")
        .replace(['™', '®', '©'], "")
        .replace(['“', '”', '„'], "\"")
        .replace(['‘', '’'], "'");
    // Collapse whitespace.
    out = out.split_whitespace().collect::<Vec<_>>().join(" ");
    // Separator debris left behind: "Game: ," -> "Game".
    while out.contains(":,") || out.contains(",,") || out.contains(" ;") {
        out = out.replace(":,", ":").replace(",,", ",").replace(" ;", ";");
    }
    out.trim_matches(|c: char| c.is_whitespace() || ",;:-–—".contains(c))
        .to_string()
}

fn strip_bracketed(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for (index, chunk) in text.split('[').enumerate() {
        if index == 0 {
            out.push_str(chunk);
            continue;
        }
        match chunk.split_once(']') {
            Some((_, rest)) => out.push_str(rest),
            None => {}
        }
    }
    out
}

fn strip_noisy_parentheses(text: &str) -> String {
    let noisy = [
        "dlc",
        "update",
        "build",
        "repack",
        "multi",
        "fix",
        "bonus",
        "soundtrack",
    ];
    let mut out = String::with_capacity(text.len());
    let mut depth = 0usize;
    let mut buffer = String::new();
    for c in text.chars() {
        match c {
            '(' => {
                depth += 1;
                buffer.clear();
            }
            ')' if depth > 0 => {
                depth -= 1;
                let lower = buffer.to_lowercase();
                if !noisy.iter().any(|word| lower.contains(word)) {
                    out.push('(');
                    out.push_str(&buffer);
                    out.push(')');
                }
            }
            _ if depth > 0 => buffer.push(c),
            _ => out.push(c),
        }
    }
    out
}

fn cut_version_tail(text: &str) -> String {
    // `, v1.2.3 ...`, ` v1.4.8`, ` Build 16031108`, ` Update 3`.
    let lower = text.to_lowercase();
    let mut cut = text.len();
    for marker in [", v", ", ver", " v1", " v2", " build ", " update ", ", version"] {
        if let Some(index) = lower.find(marker) {
            cut = cut.min(index);
        }
    }
    text[..cut].to_string()
}

/// Case-insensitive `haystack.replace(needle, " ")` that keeps the original
/// case of everything it keeps.
fn replace_ci(haystack: &str, needle: &str) -> String {
    let lower_hay = haystack.to_lowercase();
    let lower_needle = needle.to_lowercase();
    if lower_needle.is_empty() || lower_hay.len() != haystack.len() {
        return haystack.to_string();
    }
    let mut out = String::with_capacity(haystack.len());
    let mut cursor = 0;
    while let Some(offset) = lower_hay[cursor..].find(&lower_needle) {
        let start = cursor + offset;
        out.push_str(&haystack[cursor..start]);
        out.push(' ');
        cursor = start + lower_needle.len();
    }
    out.push_str(&haystack[cursor..]);
    out
}

fn remove_words(text: &str, words: &[&str]) -> String {
    let mut out = text.to_string();
    for word in words {
        for variant in [format!(" {word} "), format!(" {word}"), format!("{word} ")] {
            out = replace_ci(&out, &variant);
        }
    }
    out
}

/// Display name: no versions, DLC tails, packaging or edition noise.
pub fn clean_game_name(raw: &str) -> String {
    let head = raw.split(" / ").next().unwrap_or(raw);
    let head = head.split('/').next().unwrap_or(head);
    let mut name = strip_noisy_parentheses(&strip_bracketed(head));
    name = cut_version_tail(&name);
    if let Some((before, _)) = name.split_once(" + ") {
        name = before.to_string();
    }
    name = remove_words(&name, PACKAGING);
    name = remove_words(&name, EDITIONS);
    name = remove_words(&name, STORES);
    tidy(&name)
}

/// Shortest query likely to hit Steam's search for that title.
pub fn search_name(raw: &str) -> String {
    let clean = clean_game_name(raw).replace(['"', '\''], "");
    let words: Vec<&str> = clean.split_whitespace().collect();
    if words.len() > 6 {
        words[..6].join(" ")
    } else {
        clean
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn editions_and_packaging_go() {
        assert_eq!(
            clean_game_name("DOOM Eternal Deluxe Edition"),
            "DOOM Eternal"
        );
        assert_eq!(
            clean_game_name("Hades Free Download (Build 15241669)"),
            "Hades"
        );
        assert_eq!(clean_game_name("Cyberpunk 2077 / GTA 5"), "Cyberpunk 2077");
        assert_eq!(clean_game_name("#DRIVE Rally v1.4.8"), "#DRIVE Rally");
        assert_eq!(
            clean_game_name("#BLUD Build 16031108 + Claws for Alarm DLC"),
            "#BLUD"
        );
        assert_eq!(
            clean_game_name("The Talos Principle 2, v1.2 + Bonus"),
            "The Talos Principle 2"
        );
    }

    #[test]
    fn the_search_query_is_short() {
        assert_eq!(search_name("Hades"), "Hades");
        assert_eq!(
            search_name("Warhammer 40,000: Dawn of War IV Definitive Edition"),
            "Warhammer 40,000: Dawn of War IV"
        );
    }
}
