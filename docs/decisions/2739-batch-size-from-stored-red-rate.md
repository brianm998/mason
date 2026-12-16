# 2739: batch size follows the stored red rate, always

Decision: the size a batch is formed at is `plan::batch_size(max_size, last 20 outcomes)` for every project, with the outcomes read from the `batches` table (new `went_red` column), not from memory and not only under speculation. A testing pause and `PrEach` still take precedence.

Why a column: `phase` and `round` cannot tell a batch that went red and was fixed from one that never did.
