//! Post service: creation, system messages, querying and rendering.
//!
//! This module is a thin facade over cohesive submodules; the public items are
//! re-exported so callers (and the module path `crate::services::posts::*`)
//! are unchanged by the decomposition.

mod posting;
mod query;
mod system;

use regex::Regex;

pub use posting::create_post;
pub use query::{
    get_post_by_id, get_posts, get_thread, normalize_post_avatar_urls, populate_files, PostsQuery,
    ThreadQuery,
};
pub use system::create_system_message;

/// Parse @mentions from a message, excluding code blocks, URLs, and emails.
pub(crate) fn parse_mentions(message: &str) -> Vec<String> {
    let mention_re = Regex::new(r"@([a-zA-Z0-9_\-\.]+)").expect("valid regex");
    let url_re = Regex::new(r"https?://\S+").expect("valid regex");
    let mut mentions = Vec::new();
    let mut in_code_block = false;

    for line in message.lines() {
        // Track fenced code blocks (```)
        if line.trim_start().starts_with("```") {
            in_code_block = !in_code_block;
            continue;
        }
        if in_code_block {
            continue;
        }

        // Byte spans of URL tokens, so a mention inside a URL such as
        // `https://example.com/@all` is not treated as a broadcast mention.
        let url_spans: Vec<(usize, usize)> = url_re
            .find_iter(line)
            .map(|m| (m.start(), m.end()))
            .collect();

        // Find mentions in this line, skipping inline code segments
        for mat in mention_re.find_iter(line) {
            let start = mat.start();
            let prefix = &line[..start];
            // Skip inline code: odd number of backticks before mention
            if prefix.matches('`').count() % 2 == 1 {
                continue;
            }
            // Skip a mention whose `@` lies inside a URL token.
            if url_spans
                .iter()
                .any(|&(url_start, url_end)| start >= url_start && start < url_end)
            {
                continue;
            }
            // Skip email-style matches like `user@example.com`.
            if let Some(previous) = prefix.chars().next_back() {
                if previous.is_alphanumeric() || matches!(previous, '.' | '_' | '+' | '-' | '@') {
                    continue;
                }
            }
            mentions.push(mat.as_str()[1..].to_string());
        }
    }

    mentions
}

#[cfg(test)]
mod tests {
    use super::parse_mentions;

    #[test]
    fn ignores_mentions_inside_urls() {
        for message in [
            "https://example.com/@all",
            "https://example.com/@channel",
            "https://x.test/@here",
            "see https://example.com/@all for details",
        ] {
            assert!(
                parse_mentions(message).is_empty(),
                "URL {message} should not parse a mention"
            );
        }
    }

    #[test]
    fn genuine_broadcast_mentions_are_still_parsed() {
        assert_eq!(parse_mentions("hello @all"), vec!["all"]);
        assert_eq!(parse_mentions("@channel heads up"), vec!["channel"]);
        assert_eq!(parse_mentions("ping @here"), vec!["here"]);
        assert_eq!(
            parse_mentions("@all @channel @here"),
            vec!["all", "channel", "here"]
        );
    }

    #[test]
    fn ignores_email_style_matches() {
        assert!(parse_mentions("user@example.com").is_empty());
        assert!(parse_mentions("contact first.last+tag@example.co.uk").is_empty());
        assert_eq!(
            parse_mentions("email user@example.com or ping @alice"),
            vec!["alice"]
        );
    }

    #[test]
    fn keeps_code_exclusions_working() {
        assert!(parse_mentions("`@all`").is_empty());
        assert!(parse_mentions("```\n@all\n```").is_empty());
        assert_eq!(parse_mentions("`x` @all"), vec!["all"]);
    }
}
