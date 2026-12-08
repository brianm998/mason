# 1873: an option with owner steps says it opens instructions

An option carrying owner steps now shows "Open instructions: N step(s) on <hosts> ›" and a
one-line preview (60 characters) of the first command under its label, and its tooltip /
accessibility text says it opens the instructions and sends no answer. Return still opens the
dialog. The text comes from `OwnerStepsRules.hint/preview/accessibility` in both clients.
