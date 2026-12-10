# 2016: Compose LLM Providers page

Decision: the Compose providers page follows the Swift page: fixed-width wrapping cards ordered by
priority, usage inline, order labels, a drag status chosen by a pure function of (from, to), and
policy help as hover text. The window width picks the layout (compact below 520 dp is one list).
Accessibility ids and test tags are unchanged; only visible names became "LLM Providers".
Alternative rejected: a lazy grid, since drag needs every card's measured size.
