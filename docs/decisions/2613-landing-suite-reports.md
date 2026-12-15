# 2613 — Keep the evidence for each landing suite round

A batch can verify several trees and run suites concurrently. Save one record per round and suite in the store's meta table, serialized by its writer. Collect the reason during narrowing and snapshot the placement text and median before this run changes the history. Keep the actual host separately since a job can fall back. Record runner acquisition and pickup before the run and keep reruns in order.

The batch detail and CLI use the same observations. Old batches without evidence have no new rows. Reading a view needs no diff, coverage computation or placement decision. Missing historical counts and estimates stay unknown. These observations are display only and a failed write cannot change the result of a run.
