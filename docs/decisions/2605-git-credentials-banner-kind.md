# 2605: https credentials alerts are `git_credentials`, not `push_auth`

Decision: an https remote with no working credential gets banner kind `git_credentials`
(not `credentials`, which means LLM provider credentials). An SSH key cannot help it:
`ssh_command` is never used for an https remote, so `choose_in` refuses one. For a GitHub https
remote the daemon sets the banner's `action_label`, and the owner-only
`POST /projects/{name}/ssh-remote` writes the scp-form URL derived from the existing remote (never
one from the request). A registration reload always repeats the credential look, since the
repository's remote is not part of the registration.
