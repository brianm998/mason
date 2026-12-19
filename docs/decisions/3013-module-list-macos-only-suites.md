# 3013: macOS-only suites in module_list

Decision: the module_list check lists the macOS-only suites by name and requires each to carry
`#![cfg(target_os = "macos")]`; off macOS they may list no tests. On macOS nothing is exempt.
