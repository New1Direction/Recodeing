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

# --- both engines, in the same words ----------------------------------------------------------------
#
# Used by the comparison of `recode` and `recode-solo` (ENGINES.md). The comparison above keeps its own rule.

# The model ended its work, or gave up on it.
MODEL = "model"
# A limit that is the same for both engines ended it. Graded like any other trial.
LIMIT = "limit"
# The engine failed at its own work. That is a quality of the engine, so it is graded as well.
ENGINE = "engine"
# Provider, network, account or settings. It says nothing about either engine and is never graded.
OUTSIDE = "outside"

STOPS = {
    "finished": MODEL,
    "refused": MODEL,
    "cancelled": MODEL,
    "step_limit": LIMIT,
    "spend_limit": LIMIT,
    "output_limit": LIMIT,
    "context_full": LIMIT,
    "time_limit": LIMIT,
    "stuck": ENGINE,
    "rejected_request": ENGINE,
    "engine_error": ENGINE,
    "engine_crash": ENGINE,
    "configuration": OUTSIDE,
    "provider": OUTSIDE,
    "network": OUTSIDE,
    "unknown_outcome": OUTSIDE,
    "billing": OUTSIDE,
}

_RECODE_STOPS = {
    "request_limit": "step_limit",
    "turn_limit": "step_limit",
    "max_steps": "step_limit",
    "max_turns": "step_limit",
    "spend_limit": "spend_limit",
    "max_tokens": "output_limit",
    "output_limit": "output_limit",
    "context_overflow": "context_full",
    "refusal": "refused",
    "cancelled": "cancelled",
    "identical_failures": "stuck",
    "invalid_request": "rejected_request",
    "rate_limited": "provider",
    "overloaded": "provider",
    "provider_error": "provider",
    "network_error": "network",
    "timeout": "network",
    "stream_error": "unknown_outcome",
    "outcome_unknown": "unknown_outcome",
    "meter_unavailable": "configuration",
    # Since the ceiling holds each request's worst case, a model without a price has a code of its own.
    "spend_unpriced": "configuration",
    "spend_meter_unavailable": "configuration",
}

_SOLO_STOPS = {
    "done": "finished",
    "submitted": "finished",
    "round_limit": "step_limit",
    "length": "output_limit",
    "context_overflow": "context_full",
    "refused": "refused",
    "cancelled": "cancelled",
    "stuck": "stuck",
    "unreachable": "network",
    "rate_limited": "provider",
    "unknown_outcome": "unknown_outcome",
}

# Words of a provider that will not serve an account until somebody pays.
_BILLING = ("credit balance", "billing", "insufficient_quota", "exceeded your current quota")
_SIGNAL = 128  # a shell reports a program that a signal ended as this and the signal's number
_INTERRUPTED = 130  # what solo ends with when it was cancelled
_PANIC = 101  # what a Rust program ends with when it panics


def _about_money(error: str) -> bool:
    return any(word in error.lower() for word in _BILLING)


def stop_of_recode(code: str | None, exit_code: int | None, error: str = "") -> str:
    """Why `recode` stopped, from the `error_code` of its last line and its exit code."""
    if code is None:
        if exit_code == 0:
            return "finished"
        if exit_code == CONFIGURATION_EXIT:
            return "configuration"
        crashed = exit_code is None or exit_code >= _SIGNAL or exit_code == _PANIC
        return "engine_crash" if crashed else "engine_error"
    if code == "invalid_request" and _about_money(error):
        return "billing"
    if code in CONFIGURATION_ERRORS or exit_code == CONFIGURATION_EXIT:
        return "configuration"
    return _RECODE_STOPS.get(code, "engine_error")


def stop_of_solo(status: str | None, exit_code: int | None, error: str = "") -> str:
    """Why `recode-solo` stopped, from the status and the error of its last turn and its exit code."""
    if exit_code == CONFIGURATION_EXIT:
        return "configuration"
    # A later turn can break after an earlier one was done, so a signal counts before the status.
    if exit_code is None or (exit_code >= _SIGNAL and exit_code != _INTERRUPTED):
        return "engine_crash"
    if status is None:
        return "configuration"
    if status == "done" and exit_code != 0:
        return "engine_error"
    if status in ("refused", "rate_limited") and _about_money(error):
        return "billing"
    if status == "refused" and error.startswith("HTTP "):
        wrong_account = error[5:8] in ("401", "402", "403", "404")
        return "configuration" if wrong_account else "rejected_request"
    if status == "over_budget":
        return _solo_budget_stop(error)
    return _SOLO_STOPS.get(status, "engine_error")


def _solo_budget_stop(error: str) -> str:
    """Solo has one status for every limit, and the text says which one it was."""
    if "no known price" in error:
        return "configuration"
    if "spend is unknown" in error:
        return "unknown_outcome"
    return "spend_limit" if "spend ceiling" in error else "step_limit"
