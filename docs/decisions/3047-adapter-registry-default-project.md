# 3047: the adapter registry default-project test stays as it is

Decision: keep the assertion unchanged; the fix is the position of the bin key in the test input.

Status: accepted (task #3271).

## Problem

The test failed at base 99e43137f7 because its bin key landed in `[agent_env]`.

## Decision

Commit 77f41f83c1 formats the key before the text. The test is added to the regression set (it runs in milliseconds).
