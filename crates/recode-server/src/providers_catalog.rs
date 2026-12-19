//! Built-in starter model catalog for the Models panel.

pub(super) fn built_in_catalog() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("anthropic", "claude-opus-5-5", "Claude Opus 5.5"),
        ("anthropic", "claude-sonnet-5-5", "Claude Sonnet 5.5"),
        ("anthropic", "claude-haiku-5-5", "Claude Haiku 5.5"),
        ("chatgpt", "gpt-5.4", "GPT-5.4 (ChatGPT plan)"),
        ("chatgpt", "gpt-5.3-codex", "GPT-5.3 Codex (ChatGPT plan)"),
        ("chatgpt", "gpt-5.4-mini", "GPT-5.4 Mini (ChatGPT plan)"),
        ("openai", "gpt-5", "GPT-5"),
        ("openai", "gpt-5-mini", "GPT-5 Mini"),
        ("openai", "o3", "OpenAI o3"),
        ("deepseek", "deepseek-flash", "DeepSeek V4.1 Flash (1214)"),
        ("deepseek", "deepseek-chat", "DeepSeek Chat"),
        ("deepseek", "deepseek-reasoner", "DeepSeek Reasoner"),
        (
            "openrouter",
            "anthropic/claude-sonnet-4",
            "Claude Sonnet 4 (OpenRouter)",
        ),
        ("openrouter", "openai/gpt-5", "GPT-5 (OpenRouter)"),
        (
            "openrouter",
            "deepseek/deepseek-v4.1-flash-1214",
            "DeepSeek V4.1 Flash 1214 (OpenRouter)",
        ),
        (
            "openrouter",
            "deepseek/deepseek-r1",
            "DeepSeek R1 (OpenRouter)",
        ),
        ("gemini", "gemini-4-neon", "Gemini 4 Neon"),
        ("gemini", "gemini-4-hydrogen", "Gemini 4 Hydrogen"),
        ("gemini", "gemini-3.5-flash-lite", "Gemini 3.5 Flash-Lite"),
        ("local", "qwen2.5-coder:14b", "Local Qwen 2.5 Coder 14B"),
    ]
}
