# 2339: Keep git answers by commit, not by clock

Status: accepted (owner approval needed for the suites.rs part).

Branch file lists and settlement's ancestry/diff answers depend only on commit names, which
never change meaning. Keying by commit replaces the 5 s timer, so repeated views and idle
settlement start no git. Refs are read from files to avoid a spawn per check. Settlement
verdicts are unchanged. Rejected for now: a background refresh map for views (larger change).
