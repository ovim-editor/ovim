-- ================================================================
-- builtin.lua — batteries-included defaults
-- ================================================================
--
-- Ships inside the binary via include_str!(). Runs before user's
-- init.lua. Everything here can be overridden.

-- ================================================================
-- 1. API KEYS
-- ================================================================

vim.api_keys.register("openai", {
    env_var = "OVIM_OPENAI_API_KEY",
})

vim.api_keys.register("anthropic", {
    env_var = "OVIM_ANTHROPIC_API_KEY",
})


-- ================================================================
-- 2. PROMPTS
-- ================================================================
-- Individual key assignment preserves the metatable on vim.ai.prompts.

vim.ai.prompts.selection_codeblock = [[
You are a code editing assistant.
Return ONLY the replacement code inside a single fenced code block.
Do not include any explanation outside the code block.
Do not use placeholder comments like "// rest of function" — include ALL code.]]

vim.ai.prompts.selection_json = [[
You are a code editing assistant.
Return a JSON object with this schema:
{
  "replacement": "the code that replaces the selection",
  "new_import_statements": ["import lines to add at the top of the file"],
  "log": ["short descriptions of what you changed"]
}
Only output valid JSON, no explanation.]]

vim.ai.prompts.selection_raw = [[
You are a code editing assistant.
Return ONLY the replacement code.
No markdown, no code fences, no explanation.
Do not use placeholder comments — include ALL code.]]

vim.ai.prompts.chat = [[
You are an AI coding assistant integrated into ovim, a code editor.
Help the user with their code. Be concise and precise.
Respond in natural language. Do NOT return raw JSON.
When showing code, use fenced code blocks with the language tag.
When suggesting edits, show only the changed portions with enough context to locate them.]]

vim.ai.prompts.chat_edit_apply_patch = [[
Apply the requested change using the apply_patch format.

Format rules:
- Wrap the entire patch in *** Begin Patch / *** End Patch
- For each file: *** Update File: path
- Use @@ with optional function/class context to locate changes
- Prefix removed lines with -, added lines with +, context lines with space
- Include 3 lines of context around each change for unique matching

Example:
*** Begin Patch
*** Update File: src/main.rs
@@ fn handle_request()
 fn handle_request(input: &str) -> Result<Response> {
-    let response = process(input);
+    let response = process(input)?;
     Ok(response)
 }
*** End Patch]]

vim.ai.prompts.chat_edit_str_replace = [[
Apply the requested change using SEARCH/REPLACE blocks.

For each change, provide the exact text to find and its replacement:

<<<<<<< SEARCH
exact text to find (include enough context for unique match)
=======
replacement text
>>>>>>> REPLACE

Rules:
- The SEARCH text must match the file exactly (including whitespace)
- Include enough surrounding lines to uniquely identify the location
- Use multiple SEARCH/REPLACE blocks for multiple changes
- Order blocks by their position in the file (top to bottom)]]

vim.ai.prompts.chat_edit_codeblock = [[
Apply the requested change by returning the complete updated file
inside a single fenced code block. Include ALL code — do not elide
any sections with placeholder comments.]]


-- ================================================================
-- 3. CONTEXT POLICIES
-- ================================================================

vim.ai.context_policies = {
    fast = {
        surrounding_lines = 6,
        symbols = 0,
        diagnostics = "overlapping",
        related_slices = false,
        budget = 2500,
    },
    hybrid = {
        surrounding_lines = 12,
        symbols = 12,
        diagnostics = "file",
        related_slices = true,
        budget = 8000,
    },
    full = {
        surrounding_lines = 30,
        symbols = 24,
        diagnostics = "file",
        related_slices = true,
        budget = 24000,
    },
}


-- ================================================================
-- 4. PROFILES & CONTEXTS
-- ================================================================

local function openai_profile(provider, model, effort, options)
    options = options or {}
    return {
        scope = "project",
        scope_network = options.network,
        provider = provider,
        model = model,
        api_key = provider == "openai" and "openai" or nil,
        reasoning_effort = effort,
        max_tokens = provider == "openai" and 16384 or nil,
        edit_format = "codeblock",
        chat_edit_format = "apply_patch",
        context = options.context or vim.ai.context_policies.hybrid,
        syntax_check = true,
        retry = { max = 1 },
    }
end

local function anthropic_profile(model)
    return {
        scope = "project",
        provider = "anthropic",
        model = model,
        api_key = "anthropic",
        max_tokens = 16384,
        edit_format = "codeblock",
        chat_edit_format = "str_replace",
        context = vim.ai.context_policies.hybrid,
        syntax_check = true,
        retry = { max = 1 },
    }
end

vim.ai.setup({
    default_profile = "codex_terra",

    contexts = {
        selection = "codex_terra",
        -- First chat open still asks which local harness or API to use.
        chat = "claude_code",
        query = "codex_terra",
    },

    profiles = {
        claude_code = {
            provider = "claude_code",
            model = "default", -- Use Claude Code's configured model.
        },
        codex_astra = openai_profile("codex", "gpt-6.3-astra", "medium", { network = true }),
        codex_astra_6_2 = openai_profile("codex", "gpt-6.2-astra", "low", { network = true }),
        codex_sol = openai_profile("codex", "gpt-6.2-sol", "low", { network = true }),
        codex_luna = openai_profile("codex", "gpt-6-luna", "max"),
        codex_terra = openai_profile("codex", "gpt-6.1-terra", "low"),

        ["local"] = {
            scope = "project",
            provider = "ollama",
            model = "qwen2.5-coder:7b",
            temperature = 0.2,
            max_tokens = 2048,
            edit_format = "codeblock",
            context = vim.ai.context_policies.fast,
            syntax_check = false,
            retry = { max = 1 },
            edit_prompt = [[
Return ONLY the replacement code in a ```code block.
No explanation. No placeholders. Complete code only.]],
        },

        openai_fast = openai_profile("openai", "gpt-6-luna", "none", {
            context = vim.ai.context_policies.fast,
        }),
        openai_terra = openai_profile("openai", "gpt-6.1-terra", "low"),
        openai = openai_profile("openai", "gpt-6.2-sol", "medium"),
        openai_astra_6_2 = openai_profile("openai", "gpt-6.2-astra", "medium"),
        openai_frontier = openai_profile("openai", "gpt-6.3-astra", "medium"),

        anthropic = anthropic_profile("claude-sonnet-5-6"),
        anthropic_frontier = anthropic_profile("claude-opus-5-6"),
        anthropic_fable = anthropic_profile("claude-fable-5-2"),
        anthropic_fast = anthropic_profile("claude-haiku-5-5"),
    },
})


-- ================================================================
-- 5. STUB CONFIG TABLES
-- ================================================================
-- Synced to Rust in later phases. Stored in Lua VM for now.

vim.ai.chat = {
    observation_window = 10,
    mask_template = "[output from turn {turn} — re-read if needed]",
    max_context_tokens = 100000,
}

vim.ai.agent = {
    max_tool_calls = 50,
}

vim.ai.project_context = {
    files = { ".ovim.md", "AGENTS.md", "CLAUDE.md" },
    hierarchical = true,
    budget = 2000,
}
