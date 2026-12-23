use super::resume;

#[test]
fn a_session_is_gone_on_with_by_a_plain_id_only() {
    assert_eq!(resume("claude", "0b867d73-405b-4b03-8c46-aee7648f1bd7").as_deref(), Some("claude --resume 0b867d73-405b-4b03-8c46-aee7648f1bd7"));
    assert_eq!(resume("codex", "Ses_1").as_deref(), Some("codex resume Ses_1"));
    assert_eq!(resume("omp", "Ses_1"), None, "this agent has no such command");
    for bad in ["", "x; touch FILE #", "a b", "a\nb", "$(id)", "a.b", "ก", "--dangerously-skip-permissions"] {
        assert_eq!(resume("claude", bad), None, "{bad:?}");
    }
}
