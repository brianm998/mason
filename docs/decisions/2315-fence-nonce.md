# 2315: fence outside text with a per-prompt nonce

Outside text, the exploration plan, failed-check output and titles go into prompts inside fences closed by `=== END <nonce> ===`, one random 12-hex nonce per prompt. Lines of the text that look like delimiters are indented and the nonce is removed from the text, so no text can produce the closing line. Titles in labels are flattened to one line and cut to 120 characters.

Why: the old fixed closing line could be written by anyone whose text reached a prompt, and the plan and feedback had no fence at all. The fence only makes following injected text less likely; the principal and socket-token work limits what an injected agent can do.

Builders take the fence from the caller so tests and the prompt eval use a fixed nonce. Prompt packs that place `{plan}` or `{feedback}` receive the fenced blocks. Done in s2540; `prompts.rs` and `triage.rs` changes need the owner's approval.
