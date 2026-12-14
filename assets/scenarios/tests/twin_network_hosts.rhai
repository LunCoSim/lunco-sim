// `twin.toml` [network] hosts, as a windowed editor scene test.
//
// The Twin around this scene declares one fetch host, `fixture.invalid`, and
// one page host that is not a host name. `WatchJson` must accept the declared
// host and reject an undeclared host or a plain-http URL with an error naming
// the host; `OpenWebPage` must reject a host the Twin does not declare as a
// page host. Recent Events must list the declared hosts, and the malformed
// entry must be reported in `GetDiagnostics`.
const TEST_KIND = "editor";
const TIMEOUT_TICKS = 1800;

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "ReadRecentEvents"], required_inputs: [] }
}

fn notice() {
    for event in query("ReadRecentEvents", #{ source: "Twin network" }).events {
        if event.message.contains("Twin `Twin network hosts` may reach these hosts") { return event.message; }
    }
    ()
}

fn invalid_host() {
    for f in query("GetDiagnostics", #{scope: "runtime"}).diagnostics {
        if f.source == "twin-network" && f.code == "twin-network-host-invalid" && f.subject == "Bad Host" {
            return f;
        }
    }
    ()
}

fn on_start(me, ctx) {
    this.done = false;
    this.waited = 0;
}

fn on_tick(me, ctx) {
    if this.done { return; }
    this.waited += 1;
    if (notice() == () || invalid_host() == ()) && this.waited < TIMEOUT_TICKS { return; }
    let declared = cmd("WatchJson", #{ id: "declared", url: "https://fixture.invalid/data.json", every_s: 600 });
    let stopped = cmd("UnwatchJson", #{ id: "declared" });
    let undeclared = cmd("WatchJson", #{ id: "undeclared", url: "https://api.open-meteo.com/v1/forecast", every_s: 600 });
    let plain = cmd("WatchJson", #{ id: "plain", url: "http://fixture.invalid/data.json", every_s: 600 });
    let page = cmd("OpenWebPage", #{ url: "https://www.openstreetmap.org/" });
    report_verdict([
        t_true(declared.ok == true && stopped.ok == true,
            "a declared fetch host is reachable: " + declared),
        t_true(undeclared.ok == false && undeclared.error.contains("host `api.open-meteo.com` is not declared in [network] fetch_hosts"),
            "an undeclared fetch host is rejected with its name: " + undeclared),
        t_true(plain.ok == false && plain.error.contains("only https"),
            "a plain-http URL is rejected: " + plain),
        t_true(page.ok == false && page.error.contains("host `www.openstreetmap.org` is not declared in [network] page_hosts"),
            "an undeclared page host is rejected with its name: " + page),
        t_true(notice() != () && notice().contains("Fetch: fixture.invalid.") && notice().contains("Open pages: Bad Host."),
            "Recent Events lists the declared hosts: " + notice()),
        t_true(invalid_host() != (), "a malformed host entry is reported"),
    ], "TWIN NETWORK HOSTS", "TWIN_NETWORK_HOSTS");
    this.done = true;
}
