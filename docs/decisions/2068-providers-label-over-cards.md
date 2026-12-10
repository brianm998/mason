# 2068: the top bar's "LLM providers:" label sits over the cards

Status: accepted (task 2261).

- In the Swift monitor the "LLM providers:" label sits on its own line above the provider cards, left-aligned with them. Before, it was beside the card column. Reason: the label's width was spent beside every card row, so the group was wider than it needed to be. The owner asked for the label above the cards to save width in the bar.
- This matches the Compose monitor, which already had the label over the cards. Reason: the two clients keep the same layout.
- The group may be one small line taller. Nothing was shrunk to make up for it. Reason: the bar is short of width, not height.
