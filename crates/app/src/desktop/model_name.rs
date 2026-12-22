//! A model's name as people write it, from the id a CLI takes.

/// The model `id` names, such as "Opus 5.6" for `claude-opus-5-6:high` and
/// "GPT-6.3 Astra" for `gpt-6.3-astra`: without the effort it runs at, its
/// date or its context size. An id of any other shape is given back as it is.
pub(super) fn model_name(id: &str) -> String {
    named(id).unwrap_or_else(|| id.to_owned())
}

fn effort(word: &str) -> bool {
    matches!(
        word,
        "none" | "minimal" | "low" | "medium" | "high" | "xhigh" | "max"
    )
}

fn number(part: &str) -> bool {
    part.starts_with(|ch: char| ch.is_ascii_digit())
        && part.chars().all(|ch| ch.is_ascii_digit() || ch == '.')
}

/// `part` with a capital, when it is a word.
fn word(part: &str) -> Option<String> {
    let mut letters = part.chars();
    let first = letters.next()?;
    part.chars()
        .all(|ch| ch.is_ascii_lowercase())
        .then(|| format!("{}{}", first.to_ascii_uppercase(), letters.as_str()))
}

fn named(id: &str) -> Option<String> {
    let id = match id.split_once(':') {
        Some((id, at)) if effort(at) => id,
        Some(_) => return None,
        None => id,
    };
    let parts: Vec<&str> = id.strip_suffix("[1m]").unwrap_or(id).split('-').collect();
    let words = |parts: &[&str]| {
        parts
            .iter()
            .map(|part| word(part))
            .collect::<Option<Vec<_>>>()
    };
    match parts.as_slice() {
        [alias @ ("fable" | "opus" | "sonnet" | "haiku")] => word(alias),
        ["claude", family, version @ ..] => {
            let version = match version {
                [version @ .., date] if date.len() == 8 && number(date) => version,
                version => version,
            };
            (matches!(version.len(), 1 | 2) && version.iter().all(|part| number(part)))
                .then(|| Some(format!("{} {}", word(family)?, version.join("."))))?
        }
        ["gpt", version, rest @ ..] if number(version) => {
            let mut name = words(rest)?;
            name.insert(0, format!("GPT-{version}"));
            Some(name.join(" "))
        }
        ["gemini", version, rest @ ..] if number(version) => {
            let rest = match rest {
                [rest @ .., last] if effort(last) => rest,
                rest => rest,
            };
            let mut name = words(rest)?;
            name.insert(0, format!("Gemini {version}"));
            Some(name.join(" "))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::model_name;

    #[test]
    fn a_known_id_reads_as_its_name_and_any_other_as_itself() {
        for (id, name) in [
            ("claude-opus-5-6:high", "Opus 5.6"),
            ("claude-fable-5-2", "Fable 5.2"),
            ("claude-opus-5", "Opus 5"),
            ("claude-sonnet-4-5-20250929", "Sonnet 4.5"),
            ("claude-opus-5-5[1m]", "Opus 5.5"),
            ("opus", "Opus"),
            ("gpt-6.3-astra:high", "GPT-6.3 Astra"),
            ("gpt-5.4", "GPT-5.4"),
            ("gemini-4-neon-high", "Gemini 4 Neon"),
            ("gemini-3-pro", "Gemini 3 Pro"),
        ] {
            assert_eq!(model_name(id), name, "{id}");
        }
        for id in [
            "",
            "default",
            "opencode-go/glm-5.4",
            "claude-code",
            "claude-3-5-sonnet-20241022",
            "claude-opus-5-6:nightly",
            "gpt-example",
            "gpt-6.3-Astra_2",
        ] {
            assert_eq!(model_name(id), id);
        }
    }
}
