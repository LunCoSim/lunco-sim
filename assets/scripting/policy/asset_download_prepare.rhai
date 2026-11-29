// Generic download transaction policy.
//
// Rust owns path authority, staging, transfer, integrity verification,
// extraction, atomic replacement, rollback, and bounded retention. This map
// contains only closed choices that the download owner validates and consumes.
// The application owns this decision for all admitted scopes. A Twin
// cannot substitute its own global transfer policy.
fn asset_download_prepare(facts) {
    let delays = [];
    let retry = facts.retry;
    let delay = retry.initial_delay_secs;
    let attempts = retry.max_attempts;
    let multiplier = retry.multiplier;
    let cap = retry.max_delay_secs;
    for attempt in 1..attempts {
        delays.push(delay);
        let next = delay * multiplier;
        delay = min(next, cap);
    }
    #{
        retry_delays_secs: delays,
        allow_network: true,
        cache: "use_existing",
        install_mode: "keep_existing",
        backup: "discard_after_commit",
        retain_max_count: 0,
    }
}
