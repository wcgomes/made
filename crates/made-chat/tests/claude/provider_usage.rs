use super::*;

#[test]
fn subscription_usage_and_paid_fallback_are_reported_without_raw_data() {
    let mut chat = Chat::start(|_| {});
    chat.greet(json!({
        "account": {
            "subscriptionType": "pro",
            "apiProvider": "firstParty",
            "tokenSource": "claudeai",
            "email": "private-contact@example.invalid"
        },
    }));
    chat.until(|chat| *chat.activity() == Activity::Idle(Outcome::None));
    let asked = loop {
        let message = chat.hear_all();
        if message["request"]["subtype"] == "get_usage" {
            break message;
        }
    };
    chat.respond(
        &asked,
        json!({
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": {"utilization": 25.0, "resets_at": "2026-12-29T18:00:00Z"},
                "seven_day": {"utilization": 55.0},
                "extra_usage": {"is_enabled": true},
                "raw_marker": "private-response"
            }
        }),
    );
    chat.until(|chat| chat.provider_usage().is_some());
    let usage = chat.conversation.provider_usage().unwrap();
    assert_eq!(usage.plan.as_deref(), Some("Pro"));
    assert_eq!(usage.windows[0].remaining_percent, Some(75.0));
    assert_eq!(usage.windows[1].remaining_percent, Some(45.0));
    assert_eq!(usage.fallback_enabled, Some(true));
    assert_eq!(usage.billing, None);

    chat.say(json!({
        "type": "rate_limit_event",
        "rate_limit_info": {
            "rateLimitType": "five_hour",
            "status": "rejected",
            "isUsingOverage": true
        }
    }));
    chat.until(|chat| {
        chat.provider_usage()
            .is_some_and(|usage| usage.billing == Some(UsageBilling::ExtraCredits))
    });
    let usage = chat.conversation.provider_usage().unwrap();
    assert_eq!(usage.triggered_windows, ["five_hour"]);
    assert_eq!(usage.windows[0].remaining_percent, Some(0.0));
    assert_eq!(usage.windows[1].remaining_percent, Some(45.0));
    let events = serde_json::to_string(&chat.seen).unwrap();
    assert!(!events.contains("private-response"));
    assert!(!events.contains("private-contact"));
}

#[test]
fn direct_api_has_unknown_balance_and_ignores_subscription_events() {
    let mut chat = Chat::start(|open| {
        let address = "https://api.anthropic.com".into();
        open.environment
            .push(("ANTHROPIC_BASE_URL".into(), address));
    });
    chat.greet(json!({
        "account": {
            "subscriptionType": "Claude API",
            "apiProvider": "firstParty",
            "apiKeySource": "ANTHROPIC_API_KEY"
        }
    }));
    chat.settings();
    chat.until(|chat| chat.provider_usage().is_some());
    let usage = chat.conversation.provider_usage().unwrap();
    assert_eq!(usage.billing, Some(UsageBilling::Api));
    assert!(usage.balance.is_none());
    assert!(usage.windows.is_empty());

    chat.say(json!({
        "type": "rate_limit_event",
        "rate_limit_info": {
            "rateLimitType": "five_hour",
            "status": "allowed",
            "utilization": 0.4
        }
    }));
    chat.system("session_title_changed", json!({ "title": "Event barrier" }));
    chat.until(|chat| {
        chat.title()
            .is_some_and(|title| title.as_str() == "Event barrier")
    });
    assert!(chat
        .conversation
        .provider_usage()
        .unwrap()
        .windows
        .is_empty());
}

#[test]
fn an_api_key_for_another_address_is_not_shown_as_paid_use() {
    let mut chat = Chat::start(|open| {
        let address = "https://proxy.invalid".into();
        open.environment
            .push(("ANTHROPIC_BASE_URL".into(), address));
    });
    chat.greet(json!({
        "account": { "apiProvider": "firstParty", "apiKeySource": "ANTHROPIC_API_KEY" }
    }));
    chat.settings();
    assert!(chat.conversation.provider_usage().is_none());
}

#[test]
fn scoped_usage_does_not_survive_a_model_change_or_late_query() {
    let mut chat = Chat::start(|_| {});
    chat.greet(json!({
        "account": {
            "subscriptionType": "max",
            "apiProvider": "firstParty",
            "tokenSource": "claudeai"
        }
    }));
    chat.until(|chat| *chat.activity() == Activity::Idle(Outcome::None));
    let initial = loop {
        let message = chat.hear_all();
        if message["request"]["subtype"] == "get_usage" {
            break message;
        }
    };
    let begin = |model| json!({"model": model, "permissionMode": "default"});
    chat.system("init", begin("claude-opus-4-8"));
    chat.say(json!({
        "type": "rate_limit_event",
        "rate_limit_info": {
            "rateLimitType": "seven_day_opus",
            "status": "allowed",
            "utilization": 0.9
        }
    }));
    chat.until(|chat| {
        chat.provider_usage().is_some_and(|usage| {
            usage
                .windows
                .iter()
                .any(|window| window.id == "seven_day_opus")
        })
    });
    chat.system("init", begin("claude-sonnet-5-5"));
    chat.respond(
        &initial,
        json!({
            "rate_limits_available": true,
            "rate_limits": {
                "five_hour": {"utilization": 80.0},
                "seven_day_opus": {"utilization": 90.0}
            }
        }),
    );
    chat.system("session_title_changed", json!({ "title": "Scope barrier" }));
    chat.until(|chat| {
        chat.title()
            .is_some_and(|title| title.as_str() == "Scope barrier")
    });
    assert!(chat.conversation.provider_usage().is_none());
}

#[test]
fn effective_settings_scope_quota_before_the_first_prompt_and_after_a_model_change() {
    let mut chat = Chat::start(|_| {});
    chat.greet(json!({
        "account": {
            "subscriptionType": "max",
            "apiProvider": "firstParty",
            "tokenSource": "claudeai"
        }
    }));
    chat.until(|chat| *chat.activity() == Activity::Idle(Outcome::None));
    let ask_usage = |chat: &mut Chat| loop {
        let request = chat.hear_all();
        if request["request"]["subtype"] == "get_usage" {
            break request;
        }
    };
    let unscoped = ask_usage(&mut chat);
    let setting = chat.settings.clone();
    chat.respond(&setting, settings("claude-opus-4-8", json!("low")));
    let opus = ask_usage(&mut chat);
    let limits = json!({
        "rate_limits_available": true,
        "rate_limits": {
            "five_hour": {"utilization": 25, "utilization_precise": 25.5},
            "seven_day_opus": {"utilization": 12},
            "limits": [
                {"kind": "weekly_scoped", "scope": {"model": {"display_name": "Sonnet"}}, "percent": 35, "percent_precise": 35.5}
            ]
        }
    });
    chat.respond(&opus, limits.clone());
    chat.until(|chat| {
        chat.provider_usage().is_some_and(|usage| {
            usage.windows.iter().any(|window| {
                window.id == "seven_day_opus" && window.remaining_percent == Some(88.0)
            })
        })
    });
    let usage = chat.conversation.provider_usage().unwrap();
    assert_eq!(usage.windows[0].remaining_percent, Some(74.5));
    assert!(!usage
        .windows
        .iter()
        .any(|window| window.id == "seven_day_sonnet"));

    let change = chat
        .conversation
        .set_option(OptionKind::Model, &"small".into())
        .unwrap();
    chat.act(change);
    let set = chat.hear();
    assert_eq!(set["request"]["subtype"], "set_model");
    chat.respond(&set, Value::Null);
    let setting = chat.hear();
    assert_eq!(setting["request"]["subtype"], "get_settings");
    chat.respond(&setting, settings("claude-sonnet-5-5", Value::Null));
    let sonnet = ask_usage(&mut chat);
    chat.respond(&sonnet, limits);
    chat.respond(
        &unscoped,
        json!({"rate_limits": {"five_hour": {"utilization": 100}}}),
    );
    chat.system("session_title_changed", json!({"title":"Usage barrier"}));
    chat.until(|chat| {
        chat.title()
            .is_some_and(|title| title.as_str() == "Usage barrier")
    });
    let usage = chat.conversation.provider_usage().unwrap();
    assert_eq!(usage.windows[0].remaining_percent, Some(74.5));
    assert!(usage.windows.iter().any(|window| {
        window.id == "seven_day_sonnet" && window.remaining_percent == Some(64.5)
    }));
    assert!(!usage
        .windows
        .iter()
        .any(|window| window.id == "seven_day_opus"));
}
