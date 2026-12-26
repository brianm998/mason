# 3515: a rate limit on a landing batch's CI read is a wait, not a failure

A used-up API quota says nothing about the code and clears by itself, so the runs-floor read waits
it out instead of ending the batch. It waits as the other CI calls of a batch do (`ask`): as long
as GitHub says, else backing off, and no longer than the CI `timeout_s`. CI must still answer
before anything lands.
