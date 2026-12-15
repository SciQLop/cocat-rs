//! Completing a mention while typing a message: the word being typed at the end of the
//! text, when it starts with `@`, against the project's members.

/// The members whose email starts with what follows the `@` being typed.
pub fn suggestions<'a>(text: &str, people: &'a [String], me: &str) -> Vec<&'a str> {
    let Some(typed) = typing(text) else {
        return Vec::new();
    };
    let typed = typed.to_lowercase();
    people
        .iter()
        .filter(|email| *email != me && email.to_lowercase().starts_with(&typed))
        .map(String::as_str)
        .collect()
}

/// The text with the `@` word being typed replaced by the member's full mention.
pub fn complete(text: &str, email: &str) -> String {
    let start = last_word_start(text);
    format!("{}@{email} ", &text[..start])
}

fn last_word_start(text: &str) -> usize {
    text.char_indices()
        .rev()
        .find(|(_, c)| c.is_whitespace())
        .map_or(0, |(at, c)| at + c.len_utf8())
}

/// What follows the `@` of the last word, while that word is still being typed.
fn typing(text: &str) -> Option<&str> {
    let start = last_word_start(text);
    text[start..].strip_prefix('@')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn people() -> Vec<String> {
        ["alice@x.org", "bob@x.org", "Bobby@y.org"]
            .map(String::from)
            .to_vec()
    }

    #[test]
    fn suggestions_follow_the_at_word_being_typed() {
        let people = people();
        assert_eq!(
            suggestions("see @bo", &people, "alice@x.org"),
            ["bob@x.org", "Bobby@y.org"]
        );
        assert_eq!(
            suggestions("@", &people, "alice@x.org"),
            ["bob@x.org", "Bobby@y.org"],
            "not me"
        );
        assert!(
            suggestions("see @bo ", &people, "alice@x.org").is_empty(),
            "the word is done"
        );
        assert!(suggestions("mail bo", &people, "alice@x.org").is_empty());
        assert!(suggestions("", &people, "alice@x.org").is_empty());
    }

    #[test]
    fn completing_replaces_the_word_being_typed() {
        assert_eq!(complete("see @bo", "bob@x.org"), "see @bob@x.org ");
        assert_eq!(complete("@", "bob@x.org"), "@bob@x.org ");
        assert_eq!(
            complete("voir\u{a0}@bo", "bob@x.org"),
            "voir\u{a0}@bob@x.org "
        );
    }
}
