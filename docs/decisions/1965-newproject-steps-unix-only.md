# 1965: Unix-only it/ modules are gated at module level

Status: accepted (task 2164).

A daemon `it/` module that needs Unix APIs starts with `#![cfg(unix)]` and a one-line reason, rather
than gating each test function. On Windows the module compiles to nothing.
