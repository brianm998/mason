# 2785: a budget raise goes past twice the usage

Decision: keep `raises` as the stored figure; `raises_after` picks the smallest count whose
limits are all at least twice the usage. No limit is raised beyond what the owner's "double it"
implies for the task's actual use.
