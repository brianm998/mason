# 2704: express is a testing pause, set until_empty

Status: accepted.

The queue-wide fast track reuses the testing pause (#2811) with scope `landing` and set `until_empty`, because that set already takes later arrivals and ends when landing is empty (running the one full test, #2813). A second mechanism would have to repeat both. `testing-pause` stays as the detailed form.
