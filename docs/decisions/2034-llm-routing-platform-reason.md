# 2034: llm-routing is a recorded parity debt

Decision: keep swift and ios "todo" for `feature.llm-routing` and record why in platform_reason;
the Swift picker (task H) will close it. The checker is unchanged and no status was changed.

The lint-suite gap is closed: `suite.lint` now runs `conformance features`, as ci.yml does, so an
uneven row without a reason fails before landing instead of on develop.
