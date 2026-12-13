# 2277: one `timeout` key, kept where its comment explains it

The duplicate key made the whole definition unparseable. We keep the later line because its comment
(#2398) says why the limit is explicit. The value is unchanged. The exit script s2502 guards against a
repeat by running the two tests that parse the real definition.
