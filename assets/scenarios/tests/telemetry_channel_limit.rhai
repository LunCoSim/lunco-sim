// One-shot production API driver assertions for the scoped telemetry channel
// limit. The driver owns a temporary Twin and sequences the scope edits.

fn verify_channel_limit(expected, source, system) {
    let setting = query("GetTelemetryChannelLimitSettings", #{});
    report_verdict([
        t_true(setting != () && setting.system == system,
            "the system scope reports the user setting"),
        t_true(setting.effective == expected && setting.source == source,
            "Twin, project and system scopes resolve through shared inheritance"),
        t_true(setting.runtime == expected && setting.runtime_source == source,
            "the telemetry producers apply the effective limit"),
        t_true(setting.project_error == (), "no project settings error is reported")
    ], "TELEMETRY CHANNEL LIMIT", "TELEMETRY_CHANNEL_LIMIT")
}

fn verify_rejected_values(expected, source) {
    let setting = query("GetTelemetryChannelLimitSettings", #{});
    report_verdict([
        t_true(setting.effective == expected && setting.source == source,
            "rejected channel limits leave the effective limit unchanged"),
        t_true(setting.runtime == expected, "rejected channel limits do not reach the producers")
    ], "REJECTED CHANNEL LIMITS", "REJECTED_CHANNEL_LIMITS")
}

fn verify_retained_twin(expected_id, expected, source) {
    let twin = query("ReadActiveTwinContract", #{});
    let readiness = query("GetReadiness", #{});
    let setting = query("GetTelemetryChannelLimitSettings", #{});
    report_verdict([
        t_true(twin.open && twin.twin_id == expected_id,
            "an invalid project channel limit rejects the open and retains the active Twin"),
        t_true(setting.effective == expected && setting.source == source,
            "the retained Twin keeps its channel limit"),
        t_true(readiness.ready && !readiness.faulted,
            "the rejected open does not hold or fault the session")
    ], "INVALID PROJECT CHANNEL LIMIT", "INVALID_PROJECT_CHANNEL_LIMIT")
}
