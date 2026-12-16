# 2714: A new error on a job an open ticket names is filed

The watcher dedupes by job name, so a later, different error of the same job went under the first ticket unseen. It now remembers the errors each ticket stands for and files for errors it does not know, and frees a canceled ticket whose error has changed. It only files more, never less; no gate changes. Tickets with unknown signatures keep the old behaviour.
