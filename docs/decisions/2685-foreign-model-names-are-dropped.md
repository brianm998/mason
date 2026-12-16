# 2685: a model name of one provider is dropped before it reaches another's CLI

Status: decided in task 2961; no protected path touched.

**Decision.**

1. Model names from the definition, step, project or overlay, and the `validate_model`, `diagnose_model` and `diagnose_repeat_model` keys, belong to the project's preferred provider. On another provider's account they are dropped and the step provider's mapping decides.
2. Owner overrides (runtime, task) are dropped only when the name is of another provider's family, so a deliberate choice for the right provider stays.
3. Each adapter drops a foreign name itself and warns, so a launcher bug cannot fail a step. A name in neither family passes unchanged.
4. A project file naming another provider's model gets a warning, not a refusal.

Codex's tier mapping and `AgentCaps::models` are unchanged; the family test works with an empty list.
