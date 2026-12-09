# 1939: The New Project session is an owner session the daemon finishes

Decision: the New Project wizard's agent is a taskless, projectless owner session (`newproject`) whose only effects are a stored brief and files in its scratch directory. The daemon, not the agent, creates the repository, calls the host and registers the project, when the owner presses Create after the agent called `ready_to_create`.

Why: a session that could create repositories or read tokens would hand the agent the owner's accounts. Here the brief names a token by reference only (an `env:` token variable, or a file inside the config directory), the GitHub API URL comes from `daemon.toml`, the draft files are read by the daemon as regular files inside one directory, and what the owner pastes is scrubbed of secrets before it is stored or sent. A repository created on a host is kept and reused on a retry rather than deleted.

Alternatives not taken: letting the agent run `gh repo create` (needs credentials in the agent's hands, and no rollback); one tool per stage in the contract (each later stage would change the protected contract again); a project-less adapter (the chat borrows another project's agent settings instead; see the stage note for the gap).

Trust: changes `crates/adapter-api/src/contract.rs`, which is protected (the step contract's validation): the new `StepKind::NewProject`, its tools and their argument validation need the owner's approval. This is the whole tool surface of #2114-#2116, so they need no further contract change. No other protected path.
