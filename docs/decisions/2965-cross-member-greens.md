# 2965: a batch skips tests only one member's green proves

Summary: tests in the union pick that a member ran green and no other member reaches are not rerun by the batch.

A member's green on its own tree holds on the union tree when nothing else that differs is read by
the test. What differs is the other members' patches and the base drift since the member's green;
reach is judged by the coverage map, and anything it cannot place (unknown non-doc file, shared test
name, missing map, stale green tree) keeps the test in the pick. Protected path: landing.rs needs the
owner's approval.
