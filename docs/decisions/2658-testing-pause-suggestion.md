# 2658: the daemon suggests a testing pause, and never starts one

Decision: a stuck landing queue (20 or more tasks, batches averaging 1 h or more) holding an urgent task or a base-red fix raises one needs_you card per episode. The pause itself starts only from the owner's answer to the owner-only endpoint.

- An episode ends when the queue is under half the threshold or a pause is on; "Not now" hides the card 4 h; "Don't ask" hides it for the episode.
- Episode state is in memory: simple, and the worst a restart does is raise the card again.
- Thresholds are local constants until #2814's hint exists.
