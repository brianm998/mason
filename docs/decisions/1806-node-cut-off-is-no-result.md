# 1806: a node job cut off without a failing test is no result

A node's timeout was a red; a node slow for outside reasons cost agents hours. The same test as GitHub's `remote::no_result` now applies: no failing test named and none running means no result. The first time the run goes elsewhere through the existing environmental path; the second time the answer is a no-result, never a failure. Reds that name a test, or leave tests running, stay red, so no gate weakens.
