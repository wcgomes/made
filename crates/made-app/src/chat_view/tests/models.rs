//! The list of models with what the agents tell about them.

use made_chat::{AgentOption, Maker, ModelFacts, OptionKind, OptionValue, Price, Provider};

use super::pictures::options;
use super::*;

const ZEN: (&str, &str) = ("opencode", "OpenCode Zen");
const COPILOT: (&str, &str) = ("github-copilot", "GitHub Copilot");
const PLUS: (&str, &str) = ("openai", "ChatGPT Plus");

/// A model of a provider as the connection with OpenCode reports it.
fn sold(
    by: (&str, &str),
    id: &str,
    name: &str,
    context: Option<u64>,
    price: Option<Price>,
) -> OptionValue {
    let mut value = OptionValue::new(format!("{}/{id}", by.0), name);
    value.model = ModelFacts {
        provider: Some(Provider {
            id: by.0.into(),
            name: by.1.into(),
            known_as: None,
        }),
        maker: Maker::of(id),
        context,
        price,
    };
    value
}

fn costs(input: u64, output: u64) -> Option<Price> {
    Some(Price::Tokens {
        input: input * 1_000_000,
        output: output * 1_000_000,
        from: false,
    })
}

type Told = (Vec<OptionValue>, &'static str);

pub(super) fn opencode() -> Told {
    let (small, large) = (Some(200_000), Some(1_000_000));
    let tiers = Some(Price::Tokens {
        input: 1_250_000,
        output: 10_000_000,
        from: true,
    });
    let values = vec![
        sold(
            ZEN,
            "deepseek-v4.1-flash",
            "DeepSeek V4.1 Flash",
            small,
            Some(Price::Free),
        ),
        sold(ZEN, "big-pickle", "Big Pickle", small, Some(Price::Free)),
        sold(
            ZEN,
            "claude-opus-5-6",
            "Claude Opus 5.6",
            large,
            costs(5, 25),
        ),
        sold(
            ZEN,
            "claude-sonnet-5-6",
            "Claude Sonnet 5.6",
            large,
            costs(3, 15),
        ),
        sold(
            ZEN,
            "gemini-helium",
            "Gemini Helium",
            Some(1_048_576),
            tiers,
        ),
        sold(ZEN, "kimi-k3", "Kimi K3", Some(262_144), costs(1, 3)),
        sold(ZEN, "glm-5.5", "GLM 5.5", small, costs(1, 3)),
        sold(ZEN, "qwen4-coder", "Qwen4 Coder", None, costs(1, 5)),
        sold(ZEN, "minimax-m3", "MiniMax M3", small, None),
        sold(
            COPILOT,
            "claude-sonnet-5-6",
            "Claude Sonnet 5.6",
            small,
            None,
        ),
        sold(COPILOT, "gpt-6-sol", "GPT-6 Sol", Some(400_000), None),
        sold(COPILOT, "grok-4.7", "Grok 4.7", Some(256_000), None),
        sold(PLUS, "gpt-6-luna", "GPT-6 Luna", Some(400_000), None),
    ];
    (values, "opencode/claude-opus-5-6")
}

fn made(id: &str, name: &str, details: &str, maker: Maker, context: Option<u64>) -> OptionValue {
    let mut value = OptionValue::new(id, name);
    value.description = (!details.is_empty()).then(|| details.into());
    value.model.maker = Some(maker);
    value.model.context = context;
    value
}

pub(super) fn antigravity() -> Told {
    let model = |id: &str, name: &str| made(id, name, "", Maker::of(id).unwrap(), None);
    let values = vec![
        model("gemini-4-neon", "Gemini Neon"),
        model("gemini-helium", "Gemini Helium"),
        model("claude-opus-5-5", "Claude Opus 5.5"),
        model("claude-sonnet-5-5", "Claude Sonnet 5.5"),
    ];
    (values, "gemini-4-neon")
}

pub(super) fn claude() -> Told {
    let model =
        |id: &str, name: &str, details: &str| made(id, name, details, Maker::Anthropic, None);
    let values = vec![
        model(
            "default",
            "Default (recommended)",
            "Opus 5.6 · For complex work and everyday tasks",
        ),
        model("opus", "Opus 5.6", "For complex work and everyday tasks"),
        model("sonnet", "Sonnet 5.6", "Efficient for routine tasks"),
        model("haiku", "Haiku 5.5", "Fastest for quick answers"),
    ];
    (values, "opus")
}

pub(super) fn grok() -> Told {
    let values = vec![made("grok-4.7", "Grok 4.7", "", Maker::XAi, Some(256_000))];
    (values, "grok-4.7")
}

/// `count` models of a provider for every twelve.
pub(super) fn many(count: usize) -> Vec<OptionValue> {
    let starts = ["claude", "gpt", "gemini", "grok", "deepseek", "own"];
    let values = (1..=count).map(|index| {
        let provider = index / 12;
        let (id, name) = (format!("p{provider}"), format!("Provider {provider}"));
        let start = starts[index % starts.len()];
        let mut value = sold(
            (&id, &name),
            &format!("m{index}"),
            &format!("Model {index} of {start}"),
            Some(1_000 * index as u64),
            costs(index as u64, 5),
        );
        value.model.maker = Maker::of(start);
        value
    });
    values.collect()
}

/// The settings of an agent with these models.
pub(super) fn told(values: Vec<OptionValue>, current: &str) -> Event {
    let Event::Options(mut options) = options() else {
        unreachable!()
    };
    options[0] = AgentOption::new(OptionKind::Model, Some(current.into()), values);
    Event::Options(options)
}

fn opened((values, current): Told) -> Bench {
    let mut bench = Bench::with(vec![user("u", "Hello")]);
    bench.say(told(values, current));
    bench.frames(2);
    bench.press("Model: ");
    bench.settle();
    bench
}

/// The models in sight with all that is said of them, from the top.
fn rows(bench: &Bench) -> Vec<String> {
    let controls = bench.controls.iter();
    let mut rows: Vec<&Control> = controls
        .filter(|known| known.role == accesskit::Role::RadioButton)
        .filter(|known| !known.name.starts_with("Effort: "))
        .collect();
    rows.sort_by(|one, other| one.rect.top().total_cmp(&other.rect.top()));
    rows.into_iter().map(|row| row.name.clone()).collect()
}

fn choice(id: &str) -> ChatIntent {
    ChatIntent::SetOption {
        option: OptionKind::Model,
        value: id.into(),
    }
}

/// The marks that were painted, by the images they come from.
fn marks(bench: &Bench) -> Vec<String> {
    let names = ["claude-code", "google", "openai", "antigravity", "xai"];
    let forgets = |name: &&&str| {
        let uri = match **name {
            "claude-code" | "antigravity" => format!("bytes://{name}.svg"),
            _ => format!("bytes://model-marks/{name}.svg"),
        };
        bench.ctx.try_load_bytes(&uri).is_ok()
    };
    names
        .iter()
        .filter(forgets)
        .map(|name| (*name).to_owned())
        .collect()
}

/// Scenario: Many providers.
#[test]
fn a_model_of_two_providers_is_found_under_each() {
    let mut bench = opened(opencode());
    assert!(bench.has("OpenCode Zen") && bench.has("Prices in US$ per million tokens"));
    // It has the keyboard at once, and shows the model in use.
    assert_eq!(bench.focused_name(), "Filter models");
    assert!(bench.has("Claude Opus 5.6"));
    bench.write("sonn");
    assert_eq!(
        rows(&bench),
        [
            "Claude Sonnet 5.6. OpenCode Zen. 1M-token context · $3 in / $15 out",
            "Claude Sonnet 5.6. GitHub Copilot. 200K-token context",
        ]
    );
    let above = |one: &str, other: &str| bench.at(one).top() < bench.at(other).top();
    assert!(above("OpenCode Zen", "GitHub Copilot"));
    assert!(!bench.has("ChatGPT Plus"));
    assert_eq!(marks(&bench)[0], "claude-code");
    bench.key(Key::ArrowDown);
    bench.key(Key::Enter);
    let change = choice("github-copilot/claude-sonnet-5-6");
    assert_eq!(bench.intents, [change]);
    bench.settle();
    assert!(bench.control("Filter models").is_none());
    assert_eq!(
        bench.focused_name(),
        "Model: Claude Sonnet 5.6…, Effort: High"
    );
}

/// Scenario: Another maker's model.
#[test]
fn antigravity_shows_the_makers_of_its_models() {
    let mut bench = Bench::with(vec![user("u", "Hello")]);
    bench.say(told(antigravity().0, "gemini-4-neon"));
    bench.settle();
    assert_eq!(marks(&bench), ["google"], "beside the message field");
    bench.press("Model: ");
    bench.settle();
    assert_eq!(marks(&bench), ["claude-code", "google"]);
    let rows = rows(&bench);
    assert_eq!(rows[0], "Gemini Neon");
    assert_eq!(rows.len(), 4);
    // Few models of one provider: no filter, no groups, no prices.
    assert!(bench.control("Filter models").is_none() && !bench.has("Prices in"));
    assert_eq!(bench.focused_name(), "Gemini Neon");
    for key in [Key::ArrowDown, Key::ArrowDown, Key::Enter] {
        bench.key(key);
        bench.frames(1);
    }
    assert_eq!(bench.intents, [choice("claude-opus-5-5")]);
}

#[test]
fn only_what_the_agent_told_shows() {
    let bench = opened(claude());
    assert_eq!(rows(&bench)[2], "Sonnet 5.6. Efficient for routine tasks");
    assert!(!bench.has("context") && !bench.has("$"));
    let bench = opened(grok());
    assert_eq!(rows(&bench), ["Grok 4.7. 256K-token context"]);

    let mut bench = opened(opencode());
    bench.write("zen");
    let shown = rows(&bench);
    assert_eq!(
        shown[0],
        "DeepSeek V4.1 Flash. OpenCode Zen. 200K-token context. Free"
    );
    assert!(bench.has("9"), "how many it sells");
    bench.key(Key::Escape);
    bench.write("helium");
    assert_eq!(
        rows(&bench),
        ["Gemini Helium. OpenCode Zen. 1M-token context · from $1.25 in / $10 out"]
    );
    bench.key(Key::Escape);
    bench.write("minimax");
    assert_eq!(
        rows(&bench),
        ["MiniMax M3. OpenCode Zen. 200K-token context"]
    );
    assert!(!bench.has("Prices in") && !bench.has("Free"));
}

#[test]
fn escape_clears_the_filter_and_then_closes_the_list() {
    let mut bench = opened(opencode());
    bench.write("sonar");
    assert!(bench.has("No model matches “sonar”"));
    assert!(rows(&bench).is_empty() && !bench.has("GitHub Copilot"));
    bench.key(Key::Enter);
    bench.key(Key::ArrowDown);
    assert!(bench.intents.is_empty());
    bench.key(Key::Escape);
    assert!(bench.has("OpenCode Zen") && bench.has("Claude Opus 5.6"));
    assert_eq!(bench.focused_name(), "Filter models");
    bench.key(Key::Escape);
    bench.settle();
    assert!(bench.control("Filter models").is_none());
    assert!(bench.intents.is_empty(), "the answer is not stopped");
    assert_eq!(bench.focused_name(), "Model: Claude Opus 5.6, Effort: High");
}

#[test]
fn a_filter_takes_words_of_the_model_and_its_provider() {
    let mut bench = opened(opencode());
    bench.write("copilot GPT");
    assert_eq!(
        rows(&bench),
        ["GPT-6 Sol. GitHub Copilot. 400K-token context"]
    );
    bench.key(Key::Enter);
    assert_eq!(bench.intents, [choice("github-copilot/gpt-6-sol")]);
}

#[test]
fn enter_of_an_input_method_chooses_nothing() {
    let mut bench = opened(opencode());
    let preedit = egui::ImeEvent::Preedit {
        text: "に".into(),
        active_range_chars: None,
    };
    bench.frame(vec![egui::Event::Ime(preedit)]);
    bench.key(Key::Enter);
    assert!(bench.intents.is_empty());
    assert!(bench.control("Filter models").is_some());
}

#[test]
fn the_model_in_use_is_in_sight_and_the_keys_reach_every_other() {
    let mut bench = opened((many(500), "p20/m241"));
    let row = "Model 241 of gpt";
    let seen = |bench: &Bench, text: &str| {
        let found = bench.texts.iter().find(|item| item.text == text);
        found.is_some_and(|item| item.seen == item.rect)
    };
    assert!(seen(&bench, row));
    let Event::Options(options) = told(many(500), "p20/m241") else {
        unreachable!()
    };
    let used = options[0].current_value().unwrap();
    let provider = used.model.provider.as_ref().unwrap().name.to_string();
    assert!(seen(&bench, &provider), "{provider} stands over its models");
    bench.key(Key::Enter);
    assert!(bench.intents.is_empty(), "it is in use already");
    bench.settle();
    assert!(rows(&bench).is_empty());

    bench.press("Model: ");
    bench.settle();
    for index in 242..262 {
        bench.key(Key::ArrowDown);
        bench.frames(1);
        let start = format!("Model {index} of ");
        let row = bench
            .texts
            .iter()
            .find(|item| item.text.starts_with(&start));
        let row = row.unwrap_or_else(|| panic!("{start}is not on screen"));
        assert_eq!(row.seen, row.rect, "{start}is cut off");
    }
    bench.key(Key::Enter);
    assert_eq!(bench.intents, [choice("p21/m261")]);
}

#[test]
fn the_list_stands_on_its_control_while_it_shrinks() {
    let mut bench = opened(opencode());
    let end = |bench: &Bench| bench.at("Prices in US$").bottom();
    let before = end(&bench);
    for letter in "sonnet".chars() {
        bench.frame(vec![egui::Event::Text(letter.to_string())]);
        assert!((end(&bench) - before).abs() < 1.0, "in no frame elsewhere");
    }
}

#[test]
fn a_list_that_changes_while_it_is_open_keeps_its_place() {
    let mut bench = opened(opencode());
    let (mut values, current) = opencode();
    bench.key(Key::ArrowDown);
    values.remove(0);
    bench.say(told(values, current));
    bench.frames(2);
    bench.key(Key::Enter);
    assert_eq!(bench.intents, [choice("opencode/claude-sonnet-5-6")]);
}
