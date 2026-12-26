use super::{redact, resume};

#[test]
fn a_session_is_gone_on_with_by_a_plain_id_only() {
    assert_eq!(resume("claude", "0b867d73-405b-4b03-8c46-aee7648f1bd7").as_deref(), Some("claude --resume 0b867d73-405b-4b03-8c46-aee7648f1bd7"));
    assert_eq!(resume("codex", "Ses_1").as_deref(), Some("codex resume Ses_1"));
    assert_eq!(resume("omp", "Ses_1"), None, "this agent has no such command");
    for bad in ["", "x; touch FILE #", "a b", "a\nb", "$(id)", "a.b", "ก", "--dangerously-skip-permissions"] {
        assert_eq!(resume("claude", bad), None, "{bad:?}");
    }
}

/// The secret is made here, so that no scanner reads this file as a leak.
#[test]
fn a_token_of_relic5_is_masked_wherever_it_stands() {
    let secret = "aB3-_xY9".repeat(6)[..43].to_string();
    for mark in ["r5t_", "r5s_", "r5o_", "r5r_", "r5c_"] {
        let tok = format!("{mark}{secret}");
        let masked = format!("[relic5-token:{mark}…47]");
        // {} is the token: alone, in a line of the token file, twice, in a header, an assignment, a link, after a written-out line break
        for text in ["{}", "https://hub.example.ts.net:8796 {}", "ก{} {}", "Authorization: Bearer {}", "token={}", r#"{"token":"{}"}"#, "/login#c={}&next=%2F",
                     "next=%2Flogin%23t%3D{}", r"Invalid header value b'Bearer x\n{}'", r#"[\"{}\"]"#, "a\n{}\n"] {
            let (clean, kinds) = redact(&text.replace("{}", &tok));
            assert_eq!((clean, kinds.as_str()), (text.replace("{}", &masked), "relic5-token"), "{text}");
        }
    }
    let blob = format!("{}r5t_{secret}{}", "Zk9".repeat(80), "q7L".repeat(80));
    for stays in [blob, format!("r5t_{}", &secret[..42]), "layer5b_attention_output_weight_of_the_first_block_in_the_model".into(), "r5t_ marks a token".into()] {
        assert_eq!(redact(&stays), (stays.clone(), String::new()), "{stays}");
    }
}
