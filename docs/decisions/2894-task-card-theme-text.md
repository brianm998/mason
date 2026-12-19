# 2894: task-card text uses the theme and the text zoom

Decision: the card draws all text with the theme's styles and scales its box and line metrics by the text
zoom; the card size (XS-XXL) only picks how many lines show. Metrics were re-derived for 14 pt body text
and the boxes widened (about 1.35x) so each size keeps its line budget.
Why: 9-11 pt card text next to 14 pt sidebar rows forced owners to zoom the whole UI to read cards.
Cost: fewer cards fit a page at zoom 1 (M is 192x92, was 144x64); Auto sizes and column counts follow.
Guard: a source scan in each client fails on a literal font size outside the theme file; nothing is
allow-listed.
