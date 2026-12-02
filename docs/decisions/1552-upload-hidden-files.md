# 1552: the run workflow uploads hidden files

Decision: the upload step sets `include-hidden-files: true`, and `workflow_problems` flags a workflow with an upload-artifact step that lacks it.

Why: v4.4+ drops dot-directories, so a `.build/` results file never reached MASON.
