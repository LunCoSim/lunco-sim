// @timing presentation
// `twin.toml` [network] hosts, as a windowed editor scene test.
//
// The Twin around this scene declares one fetch host, `fixture.invalid`, and
// one page host that is not a host name. `WatchJson` must accept the declared
// host and reject an undeclared host or a plain-http URL with an error naming
// the host; `OpenWebPage` must reject a host the Twin does not declare as a
// page host. Recent Events must list the declared hosts, and the malformed
// entry must be reported in `GetDiagnostics`.
//
// Rhai `http_request` is not limited to those hosts. From this presentation
// program a GET with a query the script chose, a POST, a PUT with a text body,
// an undeclared host and plain http all start, and a result carries the
// transport error (`.invalid` names never resolve). Another scheme and a
// lower-case method are rejected with their names.
const TEST_KIND = "editor";
// Waits are counted in window frames, one per Recent Events answer: simulated
// time runs far ahead of the window and of the transport.
const NOTICE_ANSWERS = 200;
const MAX_ANSWERS = 600;
const DECLARED_GET = "https://fixture.invalid/search?bbox=1.0,2.0,3.0,4.0&datetime=2026-04-02";

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [],
       query_reads: ["GetDiagnostics", "ReadRecentEvents"], required_inputs: [] }
}

fn notice(events) {
    for event in events {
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

// Start one request and keep its outcome: `accepted <id>` or `rejected <error>`.
fn request(method, url, body) {
    try {
        let id = if method != () {
            http_request(method, url, body)
        } else if body == () {
            http_request(url)
        } else {
            http_request(url, body)
        };
        return "accepted " + id;
    } catch (error) {
        return "rejected " + error;
    }
}

fn on_start(me, ctx) {
    this.phase = "hosts";
    this.checks = [];
    this.answers = 0;
}

fn finish(failure) {
    if failure != "" { this.checks.push(t_true(false, failure)); }
    this.phase = "done";
    report_verdict(this.checks, "TWIN NETWORK HOSTS", "TWIN_NETWORK_HOSTS");
}

fn on_tick(me, ctx) {
    if this.phase == "done" { return; }
    let recent = this.window_query("recent", "ReadRecentEvents", #{ source: "Twin network" });
    if recent == () { return; }
    if recent.ok == false { this.finish("ReadRecentEvents failed: " + recent.to_string()); return; }
    this.answers += 1;
    if this.answers > MAX_ANSWERS {
        this.finish("timed out in phase " + this.phase);
        return;
    }
    if this.phase == "hosts" {
        let listed = notice(recent.events);
        if (listed == () || invalid_host() == ()) && this.answers < NOTICE_ANSWERS { return; }
        let declared = cmd("WatchJson", #{ id: "declared", url: "https://fixture.invalid/data.json", every_s: 600 });
        let stopped = cmd("UnwatchJson", #{ id: "declared" });
        let undeclared = cmd("WatchJson", #{ id: "undeclared", url: "https://api.open-meteo.com/v1/forecast", every_s: 600 });
        let plain = cmd("WatchJson", #{ id: "plain", url: "http://fixture.invalid/data.json", every_s: 600 });
        let page = cmd("OpenWebPage", #{ url: "https://www.openstreetmap.org/" });
        this.checks += [
            t_true(declared.ok == true && stopped.ok == true,
                "a declared fetch host is reachable: " + declared),
            t_true(undeclared.ok == false && undeclared.error.contains("host `api.open-meteo.com` is not declared in [network] fetch_hosts"),
                "an undeclared fetch host is rejected with its name: " + undeclared),
            t_true(plain.ok == false && plain.error.contains("only https"),
                "a plain-http URL is rejected: " + plain),
            t_true(page.ok == false && page.error.contains("host `www.openstreetmap.org` is not declared in [network] page_hosts"),
                "an undeclared page host is rejected with its name: " + page),
            t_true(listed != () && listed.contains("Fetch: fixture.invalid.") && listed.contains("Open pages: Bad Host."),
                "Recent Events lists the declared hosts: " + listed),
            t_true(invalid_host() != (), "a malformed host entry is reported"),
        ];
        let get = request((), DECLARED_GET, ());
        let post = request((), "https://fixture.invalid/search", #{ limit: 3 });
        let put = request("PUT", "https://fixture.invalid/notes/1", "irrigated");
        let undeclared = request((), "https://other.invalid/v1/forecast?latitude=1", ());
        let scheme = request((), "ftp://other.invalid/file", ());
        let method = request("get", "https://other.invalid/", ());
        this.checks += [
            t_true(get.starts_with("accepted "), "a GET with a script-chosen query starts: " + get),
            t_true(post.starts_with("accepted "), "a POST of a JSON value starts: " + post),
            t_true(put.starts_with("accepted "), "a PUT of a text body starts: " + put),
            t_true(undeclared.starts_with("accepted "), "http_request is not limited to [network] fetch_hosts: " + undeclared),
            t_true(scheme.contains("only http and https URLs are allowed, not `ftp://other.invalid/file`"),
                "another scheme is rejected with its URL: " + scheme),
            t_true(method.contains("`get` is not an HTTP method"),
                "a lower-case method is rejected with its name: " + method),
        ];
        // At most four requests run at once: wait for these before the next.
        this.pending = [get, post, put, undeclared]
            .filter(|outcome| outcome.starts_with("accepted "))
            .map(|outcome| parse_int(outcome.sub_string(9)));
        this.replies = [];
        this.phase = "results";
        return;
    }
    if this.phase == "results" {
        let waiting = [];
        for id in this.pending {
            let reply = http_result(id);
            if reply == () { waiting.push(id); } else { this.replies.push(reply); }
        }
        this.pending = waiting;
        if !this.pending.is_empty() { return; }
        this.checks.push(t_true(this.replies.len() == 4
                && this.replies.all(|reply| reply.ok == false && reply.error != ()),
            "each started request ends with its transport error: " + this.replies));
        let plain = request((), "http://other.invalid/search", ());
        this.checks.push(t_true(plain.starts_with("accepted "), "http_request may use plain http: " + plain));
        if !plain.starts_with("accepted ") { this.finish(""); return; }
        this.plain = parse_int(plain.sub_string(9));
        this.phase = "plain";
        return;
    }
    if this.phase == "plain" {
        let reply = http_result(this.plain);
        if reply == () { return; }
        this.checks.push(t_true(reply.ok == false && reply.error != (),
            "the plain-http request's transport error reaches the script: " + reply));
        this.finish("");
    }
}
