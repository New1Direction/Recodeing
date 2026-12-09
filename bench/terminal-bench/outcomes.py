"""Which of Recodeing's error codes say something about the model, and which don't.

The codes are the `error_code` of the last `result` line of `recode --stream-json`
(spec/recode-line-v1.md). Shared by the Harbor adapter and compare.py; plain Python.

Everything not listed here is the model's own outcome and is graded like any other trial: running
out of requests or of the spend ceiling, a full context, a cut reply, a refusal, and a request the
provider rejected as invalid (which unplugged mode's context edits could cause, so it must count).
"""

CONFIGURATION_EXIT = 2

# Settings, credentials, arguments or the model's price are wrong: the run says nothing about the
# model. `spend_unknown` is a model with no price, stopped by the spend ceiling at once.
CONFIGURATION_ERRORS = frozenset(
    {
        "usage_error",
        "config_error",
        "invalid_settings",
        "no_home",
        "bad_model_ref",
        "no_credentials",
        "auth_failed",
        "unknown_model",
        "routing_error",
        "spend_unknown",
    }
)

# The provider or the connection failed, which is not the model's doing.
INFRASTRUCTURE_ERRORS = frozenset(
    {
        "rate_limited",
        "overloaded",
        "provider_error",
        "network_error",
        "timeout",
        "stream_error",
        "outcome_unknown",
        "meter_unavailable",
    }
)

NOT_THE_MODEL = CONFIGURATION_ERRORS | INFRASTRUCTURE_ERRORS
