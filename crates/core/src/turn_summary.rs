/// The gentle-shell TPS extension's end-of-run notification (its
/// `ctx.ui.notify` at `agent_end`, e.g. `TPS 29.5 tok/s. out 347, in 119,
/// cache r/w 569,280/0, total 569,746, 11.8s · 2026-12-27 07:49`): it is the
/// agent's own output, shown verbatim in the conversation and never
/// translated.
pub fn is_turn_summary(text: &str) -> bool {
    let text = text.trim();
    text.starts_with("TPS ")
        && text.contains(" tok/s. out ")
        && text.contains(", cache r/w ")
        && text.contains(", total ")
}

#[cfg(test)]
mod tests {
    use super::is_turn_summary;

    const SUMMARY: &str =
        "TPS 29.5 tok/s. out 1,025, in 1,750, cache r/w 4,100/50, total 6,925, 2.5s";

    #[test]
    fn matches_the_end_of_run_line_without_a_date() {
        assert!(is_turn_summary(SUMMARY));
    }

    #[test]
    fn matches_the_end_of_run_line_with_the_local_date() {
        assert!(is_turn_summary(&format!("{SUMMARY} · 2026-12-27 07:49")));
    }

    #[test]
    fn rejects_other_texts() {
        assert!(!is_turn_summary(""));
        assert!(!is_turn_summary("TPS report"));
        assert!(!is_turn_summary(
            "Claude rate limit warning: 51% used (seven_day)"
        ));
        assert!(!is_turn_summary("TPS 410.0 tok/s. out 1,025"));
        assert!(!is_turn_summary(
            "TPS was 1,025 tokens per second during the whole session"
        ));
    }
}
