//! Finding the members a message mentions.

/// The members `text` mentions, as `@` then their email, case ignored; each once, in the
/// order of `members`.
pub fn mentions(text: &str, members: &[String]) -> Vec<String> {
    let text = text.to_lowercase();
    members
        .iter()
        .filter(|member| mentioned(&text, &member.to_lowercase()))
        .cloned()
        .collect()
}

/// `@email` where the address ends: `@bob@x.org` does not mention `bob@x.or`, but a
/// sentence may end right after it.
fn mentioned(text: &str, email: &str) -> bool {
    let tag = format!("@{email}");
    text.match_indices(&tag)
        .any(|(at, _)| !continues_address(&text[at + tag.len()..]))
}

fn continues_address(rest: &str) -> bool {
    let mut chars = rest.chars();
    match chars.next() {
        Some('.') => chars.next().is_some_and(char::is_alphanumeric),
        Some(next) => next.is_alphanumeric() || "-_+@".contains(next),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mentions_are_members_emails_after_an_at_sign() {
        let members = ["bob@x.org", "Carol@X.org", "dan@x.org"].map(String::from);

        let found = mentions(
            "@bob@x.org and @carol@x.org, see this; @bob@x.org again, mail dan@x.org, @eve@x.org",
            &members,
        );

        assert_eq!(found, ["bob@x.org", "Carol@X.org"]);
    }

    #[test]
    fn an_address_that_goes_on_is_not_a_mention() {
        let members = ["bob@x.or".to_owned()];
        assert!(mentions("@bob@x.org", &members).is_empty());
        assert_eq!(mentions("ask @bob@x.or.", &members), ["bob@x.or"]);
    }
}
